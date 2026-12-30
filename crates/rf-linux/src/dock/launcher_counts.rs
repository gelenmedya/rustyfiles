//! Counts apps publish for their launcher icons (#4875). Listen on the
//! session bus only while requested. No tray or notification service is owned.
use crate::dbus::{self, Message, Reader, SessionBus, Writer};
use std::collections::HashMap;
use std::io;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};

const LAUNCHER: &str = "com.canonical.Unity.LauncherEntry";
const DBUS: &str = "org.freedesktop.DBus";
pub type Counts = HashMap<String, u8>;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct Count {
    number: u8,
    visible: bool,
}

// Updates can contain just one changed property. Keep each publisher's
// state separate so a departing instance cannot erase the next one's badge.
#[derive(Default)]
struct Entries(HashMap<(String, String), Count>);

impl Entries {
    fn update(&mut self, owner: &str, body: &[u8], le: bool) -> Option<bool> {
        let mut r = Reader::new(body, le);
        let id = r.string()?.strip_prefix("application://")?;
        let stem = id.strip_suffix(".desktop")?;
        if id.len() > 255 || !super::identity::icon_name(stem) { return None; }
        let key = (owner.to_owned(), id.to_lowercase());
        let previous = self.0.get(&key).copied();
        let mut next = previous.unwrap_or_default();
        r.properties(|name, ty, r| {
            match (name, ty) {
                ("count", "x") => next.number = r.i64()?.clamp(0, 100) as u8,
                ("count", "i") => next.number = (r.u32()? as i32).clamp(0, 100) as u8,
                ("count", "u") => next.number = r.u32()?.min(100) as u8,
                ("count-visible", "b") => next.visible = match r.u32()? { 0 => false, 1 => true, _ => return None },
                _ => r.skip_property(ty)?,
            }
            Some(())
        })?;
        if next == previous.unwrap_or_default() { return Some(false); }
        if next == Count::default() {
            self.0.remove(&key);
        } else if previous.is_some() || self.0.len() < 512 {
            self.0.insert(key, next);
        } else { return None; }
        Some(true)
    }

    fn signal(&mut self, m: &Message) -> Option<bool> {
        if m.msg_type != dbus::MSG_SIGNAL || m.body.len() > 64 * 1024 { return None; }
        let owner = m.sender.as_deref()?;
        match (m.interface.as_deref()?, m.member.as_deref()?, m.signature.as_deref()?) {
            (LAUNCHER, "Update", "sa{sv}") if owner.starts_with(':') => self.update(owner, &m.body, m.le),
            (DBUS, "NameOwnerChanged", "sss") if owner == DBUS => {
                let mut r = Reader::new(&m.body, m.le);
                let name = r.string()?;
                if !name.starts_with(':') || r.string()? != name || !r.string()?.is_empty() { return None; }
                let before = self.0.len();
                self.0.retain(|(sender, _), _| sender != name);
                Some(before != self.0.len())
            }
            _ => None,
        }
    }

    fn counts(&self) -> Counts {
        let mut out = Counts::new();
        for ((_, id), count) in &self.0 {
            if count.visible && count.number > 0 {
                let value = out.entry(id.clone()).or_default();
                *value = (*value).max(count.number);
            }
        }
        out
    }
}

pub struct Watch {
    stop: UnixStream,
    counts: Arc<Mutex<Counts>>,
}

impl Watch {
    pub fn counts(&self) -> Counts {
        self.counts.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // Wake a blocked read even when the last update was hours ago.
        let _ = self.stop.shutdown(Shutdown::Both);
    }
}

/// Open on a worker. Signals already queued during AddMatch belong to the
/// same subscription. Idle desktops need no wake-ups (#4875).
pub fn subscribe(mut changed: impl FnMut() + Send + 'static) -> io::Result<Watch> {
    let mut bus = SessionBus::connect()?;
    for rule in [
        "type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg2=''",
        "type='signal',interface='com.canonical.Unity.LauncherEntry',member='Update'",
    ] {
        let mut args = Writer::new();
        args.string(rule);
        let id = bus.send_call(DBUS, "/org/freedesktop/DBus", DBUS, "AddMatch", Some("s"), &args.into_bytes())?;
        bus.wait_reply(id)?;
    }
    bus.stream.set_read_timeout(None)?;
    let counts = Arc::new(Mutex::new(Counts::new()));
    let watch = Watch { stop: bus.stream.try_clone()?, counts: counts.clone() };
    std::thread::Builder::new().name("dock-counts".into()).spawn(move || {
        let mut entries = Entries::default();
        while let Some(m) = bus.pending.pop_front().or_else(|| dbus::read_message(&mut bus.stream).ok()) {
            if entries.signal(&m) != Some(true) { continue; }
            let next = entries.counts();
            let mut shown = counts.lock().unwrap_or_else(|p| p.into_inner());
            if next != *shown {
                *shown = next;
                drop(shown);
                changed();
            }
        }
    })?;
    Ok(watch)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(id: &str, number: Option<i64>, visible: Option<bool>) -> Vec<u8> {
        let mut w = Writer::new();
        w.string(id);
        w.array(8, |w| {
            if let Some(number) = number {
                w.pad(8); w.string("count"); w.signature("x"); w.i64(number);
            }
            w.pad(8); w.string("progress"); w.signature("d"); w.f64(0.5);
            if let Some(visible) = visible {
                w.pad(8); w.string("count-visible"); w.signature("b"); w.u32(visible.into());
            }
        });
        w.into_bytes()
    }

    #[test]
    fn counts_follow_partial_updates_and_the_lifetime_of_each_publisher() {
        let mut entries = Entries::default();
        let app = "application://org.example.Chat.desktop";
        let id = "org.example.chat.desktop";
        entries.update(":1.2", &update(app, Some(12), None), true);
        assert!(entries.counts().is_empty());
        entries.update(":1.2", &update(app, None, Some(true)), true);
        assert_eq!(entries.counts()[id], 12);
        entries.update(":1.3", &update(app, Some(999), Some(true)), true);
        assert_eq!(entries.counts()[id], 100);
        let mut body = Writer::new();
        for name in [":1.3", ":1.3", ""] { body.string(name); }
        let lost = Message {
            msg_type: dbus::MSG_SIGNAL, flags: 0, serial: 1, le: true, path: None, interface: Some(DBUS.into()),
            member: Some("NameOwnerChanged".into()), sender: Some(DBUS.into()), reply_serial: None, signature: Some("sss".into()),
            body: body.into_bytes(),
        };
        assert_eq!(entries.signal(&lost), Some(true));
        assert_eq!(entries.counts()[id], 12);
        entries.update(":1.2", &update(app, Some(-1), None), true);
        assert!(entries.counts().is_empty());
    }

    #[test]
    fn malformed_counts_and_paths_are_ignored_without_changing_visible_badges() {
        let mut entries = Entries::default();
        for id in ["file:///etc/chat.desktop", "application://../chat.desktop", "application://chat", "application://.desktop"] {
            assert_eq!(entries.update(":1.2", &update(id, Some(1), Some(true)), true), None);
        }
        let body = update("application://chat.desktop", Some(5), Some(true));
        for n in 0..body.len() {
            assert_eq!(entries.update(":1.2", &body[..n], true), None);
        }
        assert!(entries.0.is_empty());
    }
}
