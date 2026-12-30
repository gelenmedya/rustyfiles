//! A session watcher for desktops without a panel (#4875). A separate connection
//! keeps registration responsive even when a client is slow to supply its icon.
use super::{DBUS, PATH, PROPS, WATCHER, registration};
use crate::dbus::{self, Message, Reader, SessionBus, Writer};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;

pub(super) const FDO: &str = "org.freedesktop.StatusNotifierWatcher";
const NAMES: [&str; 2] = [WATCHER, FDO];
const ITEMS: &str = "RegisteredStatusNotifierItems";
const HOST: &str = "IsStatusNotifierHostRegistered";
const VERSION: &str = "ProtocolVersion";

#[derive(Clone, Debug, PartialEq, Eq)]
struct Client {
    name: String,
    owner: String,
}

impl Client {
    fn service(&self) -> &str {
        self.name.split_once('/').map_or(self.name.as_str(), |p| p.0)
    }

    fn gone(&self, name: &str, old: &str) -> bool {
        self.owner == old && (self.service() == name || self.owner == name)
    }
}

#[derive(Default)]
struct Registry {
    items: Vec<Client>,
    hosts: Vec<Client>,
}

fn owner(bus: &mut SessionBus, name: &str, sender: &str) -> Option<String> {
    let owner = bus.name_owner(name)?;
    // Qt applications may export each item on its own session connection.
    if owner != sender && bus.connection_pid(&owner)? != bus.connection_pid(sender)? { return None; }
    Some(owner)
}

fn client(service: &str, sender: &str, item: bool, owner: impl FnOnce(&str) -> Option<String>) -> Option<Client> {
    // KDE also accepts an object path on the calling connection. Never let
    // an unrelated connection register someone else's object.
    let name = if item && service.starts_with('/') { format!("{sender}{service}") } else { service.to_owned() };
    let (bus, path) = registration(&name)?;
    if !item && name.contains('/') { return None; }
    let owner = if sender == bus { sender.to_owned() } else { owner(bus)? };
    Some(Client { name: if item { format!("{bus}{path}") } else { name }, owner })
}

impl Registry {
    fn add(&mut self, c: Client, item: bool) -> bool {
        let list = if item { &mut self.items } else { &mut self.hosts };
        if list.len() >= 128 || list.contains(&c) { return false; }
        list.push(c);
        true
    }

    fn property(&self, w: &mut Writer, prop: &str) -> bool {
        match prop {
            ITEMS => {
                w.signature("as");
                w.array(4, |w| { for c in &self.items { w.string(&c.name); } });
            }
            HOST => { w.signature("b"); w.u32(u32::from(!self.hosts.is_empty())); }
            VERSION => { w.signature("i"); w.u32(0); }
            _ => return false,
        }
        true
    }

    fn properties(&self, w: &mut Writer, props: &[&str]) {
        w.array(8, |w| {
            for p in props {
                w.pad(8);
                w.string(p);
                self.property(w, p);
            }
        });
    }

    fn changed(&self, bus: &mut SessionBus, event: &str, name: Option<&str>) -> io::Result<()> {
        let mut value = Writer::new();
        if let Some(s) = name { value.string(s); }
        let body = value.into_bytes();
        for iface in NAMES {
            bus.send_signal(PATH, iface, event, if name.is_some() { "s" } else { "" }, &body)?;
            let mut changed = Writer::new();
            changed.string(iface);
            self.properties(&mut changed, &[if name.is_some() { ITEMS } else { HOST }]);
            changed.array(4, |_| {});
            bus.send_signal(PATH, PROPS, "PropertiesChanged", "sa{sv}as", &changed.into_bytes())?;
        }
        Ok(())
    }

    fn lost(&mut self, bus: &mut SessionBus, name: &str, old: &str) -> io::Result<()> {
        let mut removed = Vec::new();
        self.items.retain(|c| {
            if !c.gone(name, old) { return true; }
            removed.push(c.name.clone());
            false
        });
        for item in removed { self.changed(bus, "StatusNotifierItemUnregistered", Some(&item))?; }
        let had_host = !self.hosts.is_empty();
        self.hosts.retain(|c| !c.gone(name, old));
        if had_host && self.hosts.is_empty() {
            self.changed(bus, "StatusNotifierHostUnregistered", None)?;
        }
        Ok(())
    }

    fn call(&mut self, bus: &mut SessionBus, lookup: &mut SessionBus, m: &Message) -> io::Result<()> {
        let Some(sender) = m.sender.as_deref().filter(|s| s.starts_with(':')) else { return Ok(()) };
        let mut args = Reader::new(&m.body, m.le);
        let mut w = Writer::new();
        let reply = m.flags & dbus::FLAG_NO_REPLY_EXPECTED == 0;
        let method = m.member.as_deref().unwrap_or_default();
        let interface = m.interface.as_deref().unwrap_or_default();
        let mut change = None;
        let signature = match (m.path.as_deref(), interface, method, m.signature.as_deref().unwrap_or_default()) {
            (Some(PATH), PROPS, "Get", "ss") if args.string().is_some_and(|i| NAMES.contains(&i))
                && args.string().is_some_and(|p| self.property(&mut w, p)) => Some("v"),
            (Some(PATH), PROPS, "GetAll", "s") if args.string().is_some_and(|i| i.is_empty() || NAMES.contains(&i)) => {
                self.properties(&mut w, &[ITEMS, HOST, VERSION]);
                Some("a{sv}")
            }
            (Some(PATH), WATCHER | FDO, "RegisterStatusNotifierItem" | "RegisterStatusNotifierHost", "s") => {
                let item = method == "RegisterStatusNotifierItem";
                if let Some(c) = args.string().and_then(|s| client(s, sender, item, |n| owner(lookup, n, sender))) {
                    let name = item.then(|| c.name.clone());
                    if self.add(c, item) {
                        change = Some((if item { "StatusNotifierItemRegistered" } else { "StatusNotifierHostRegistered" }, name));
                    }
                    None
                } else {
                    return if reply { bus.send_error(m.serial, Some(sender), "org.freedesktop.DBus.Error.InvalidArgs", "Invalid tray registration") } else { Ok(()) };
                }
            }
            (Some(PATH), "org.freedesktop.DBus.Introspectable", "Introspect", "") => {
                let mut xml = "<node>".to_owned();
                for name in NAMES {
                    xml.push_str(&format!(r#"<interface name="{name}">
<method name="RegisterStatusNotifierItem"><arg type="s" direction="in"/></method>
<method name="RegisterStatusNotifierHost"><arg type="s" direction="in"/></method>
<property name="{ITEMS}" type="as" access="read"/>
<property name="{HOST}" type="b" access="read"/>
<property name="{VERSION}" type="i" access="read"/>
<signal name="StatusNotifierItemRegistered"><arg type="s"/></signal>
<signal name="StatusNotifierItemUnregistered"><arg type="s"/></signal>
<signal name="StatusNotifierHostRegistered"/><signal name="StatusNotifierHostUnregistered"/>
</interface>"#));
                }
                xml.push_str("</node>");
                w.string(&xml);
                Some("s")
            }
            _ => return if reply { bus.send_error(m.serial, Some(sender), "org.freedesktop.DBus.Error.UnknownMethod", "No such watcher method or property") } else { Ok(()) },
        };
        if reply { bus.send_reply(m.serial, Some(sender), signature, &w.into_bytes())?; }
        if let Some((event, name)) = change { self.changed(bus, event, name.as_deref())?; }
        Ok(())
    }
}

// Closing the control socket drops both names. An application that starts
// a desktop panel later can replace us, and we never queue behind a panel.
pub(super) fn start() -> io::Result<Option<UnixStream>> {
    let mut bus = SessionBus::connect()?;
    let mut rule = Writer::new();
    rule.string("type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged'");
    let serial = bus.send_call(DBUS, "/org/freedesktop/DBus", DBUS, "AddMatch", Some("s"), &rule.into_bytes())?;
    bus.wait_reply(serial)?;
    let lookup = SessionBus::connect()?;
    for name in NAMES {
        if bus.request_name(name, 1 | 4)? != 1 { return Ok(None); } // ALLOW_REPLACEMENT | DO_NOT_QUEUE
    }
    let (control, end) = UnixStream::pair()?;
    std::thread::Builder::new().name("dock-tray-watcher".into()).spawn(move || {
        if let Err(e) = serve(bus, lookup, end) { log::debug!("tray watcher stopped: {e}"); }
    })?;
    Ok(Some(control))
}

fn serve(mut bus: SessionBus, mut lookup: SessionBus, end: UnixStream) -> io::Result<()> {
    let mut registry = Registry::default();
    loop {
        let m = if let Some(call) = bus.pending.pop_front() {
            call
        } else {
            let mut fds = [bus.stream.as_raw_fd(), end.as_raw_fd()].map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 });
            // SAFETY: both sockets and descriptors live until poll returns.
            if unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } < 0 {
                let e = io::Error::last_os_error();
                if e.kind() == io::ErrorKind::Interrupted { continue; }
                return Err(e);
            }
            if fds[1].revents != 0 { return Ok(()); }
            dbus::read_message(&mut bus.stream)?
        };
        if m.msg_type == dbus::MSG_METHOD_CALL {
            registry.call(&mut bus, &mut lookup, &m)?;
        } else if m.sender.as_deref() == Some(DBUS) && m.member.as_deref() == Some("NameOwnerChanged") {
            let mut r = Reader::new(&m.body, m.le);
            if let (Some(name), Some(old)) = (r.string(), r.string()) && !old.is_empty() {
                if NAMES.contains(&name) && old == bus.unique_name { return Ok(()); }
                registry.lost(&mut bus, name, old)?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_owner_can_register_an_item_and_a_lost_owner_cannot_remove_its_replacement() {
        let c = client("/Tray", ":1.31", true, |_| None).unwrap();
        assert_eq!(c.name, ":1.31/Tray");
        assert!(client("/Bad Path", ":1.31", true, |_| None).is_none());
        assert!(client("org.example.App", ":1.31", true, |_| None).is_none());
        assert!(client("/Host", ":1.31", false, |_| None).is_none());
        let c = client("org.example.App", ":1.31", true, |_| Some(":1.32".into())).unwrap();
        assert_eq!(c.name, "org.example.App/StatusNotifierItem");
        assert!(c.gone("org.example.App", ":1.32"));
        assert!(!c.gone("org.example.App", ":1.31"));
        assert!(c.gone(":1.32", ":1.32"));
    }

    #[test]
    fn duplicate_registration_is_silent_and_properties_use_the_watcher_types() {
        let mut registry = Registry::default();
        let c = client("/Item", ":1.2", true, |_| None).unwrap();
        assert!(registry.add(c.clone(), true));
        assert!(!registry.add(c, true));
        let mut w = Writer::new();
        registry.properties(&mut w, &[ITEMS, HOST, VERSION]);
        let bytes = w.into_bytes();
        let mut count = 0;
        Reader::new(&bytes, true).properties(|key, ty, r| {
            match (key, ty) {
                (ITEMS, "as") => assert_eq!(r.string_array()?, [":1.2/Item"]),
                (HOST, "b") | (VERSION, "i") => assert_eq!(r.u32()?, 0),
                _ => panic!("unexpected property"),
            }
            count += 1;
            Some(())
        }).unwrap();
        assert_eq!(count, 3);
    }
}
