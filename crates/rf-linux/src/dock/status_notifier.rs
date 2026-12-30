//! Linux notification area (#4875). Follow the desktop's existing watcher so
//! other panels keep their icons. Only the worker touches D-Bus or icon themes.
use crate::dbus::{self, Reader, SessionBus, Writer};
use super::{iconload, model::IconSource, tray_strip::ClickKind};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

mod menu;
mod watcher;
pub use menu::Entry;

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const PATH: &str = "/StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const FDO_ITEM: &str = "org.freedesktop.StatusNotifierItem";
const PROPS: &str = "org.freedesktop.DBus.Properties";
const DBUS: &str = "org.freedesktop.DBus";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

// A registration can outlive a process. Address actions to the unique owner
// that supplied the picture, never to a replacement under the same bus name.
#[derive(Clone, PartialEq, Eq)]
struct Address {
    owner: String,
    path: String,
    interface: &'static str,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub tip: String,
    pub picture: Option<Arc<Picture>>,
    address: Address,
    menu_only: bool,
    menu: Option<String>,
}

impl Item {
    pub fn same_registration(&self, other: &Item) -> bool {
        self.id == other.id && self.address == other.address
    }
}

fn registration(s: &str) -> Option<(&str, &str)> {
    let (name, path) = s.find('/').map_or((s, "/StatusNotifierItem"), |i| s.split_at(i));
    if name.len() > 255 || !name.contains('.') || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-:".contains(&b))
        || path.len() > 1024 || !object_path(path)
    {
        return None;
    }
    Some((name, path))
}

fn object_path(path: &str) -> bool {
    path == "/" || path.strip_prefix('/').is_some_and(|rest| rest.split('/').all(|part| {
        !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    }))
}

// SNI pixmaps are ARGB in network byte order. Pick the closest usable
// resolution at or above our icon size before converting any pixels.
fn pixmaps(r: &mut Reader<'_>) -> Option<Option<Picture>> {
    let mut best = None;
    let mut score = (true, u32::MAX);
    r.array(8, |r| {
        let (w, h, bytes) = (r.u32()?, r.u32()?, r.bytes()?);
        if (1..=512).contains(&w) && (1..=512).contains(&h) && (w * h * 4) as usize == bytes.len() {
            let side = w.max(h);
            let rank = (side < 32, side.abs_diff(32));
            if rank < score && bytes.chunks_exact(4).any(|p| p[0] != 0) {
                best = Some((w, h, bytes));
                score = rank;
            }
        }
        Some(())
    })?;
    Some(best.map(|(width, height, bytes)| {
        let mut rgba = bytes.to_vec();
        for pixel in rgba.chunks_exact_mut(4) { pixel.rotate_left(1); }
        Picture { width, height, rgba }
    }))
}

fn named(name: &str, root: &str) -> Option<Picture> {
    // A peer must not turn a theme lookup into a blocking read from a pipe.
    if name.is_empty() || name.len() > 256 || name.contains(['/', '\\', '\0']) || matches!(name, "." | "..") {
        return None;
    }
    let mut icon = iconload::indicator_icon(root, name, 32)
        .or_else(|| iconload::load_one(&[IconSource::Shell(name.to_owned())], 32).ok())?;
    for pixel in icon.data.chunks_exact_mut(4) { pixel.swap(0, 2); }
    Some(Picture { width: icon.width, height: icon.height, rgba: icon.data })
}

// Keep the program recognizable under its status emblem (#4875).
fn with_overlay(base: Picture, emblem: Picture) -> Picture {
    use image::{RgbaImage, imageops};
    let Picture { width, height, rgba } = base;
    let mut img = RgbaImage::from_raw(width, height, rgba).expect("validated tray pixels");
    let badge = RgbaImage::from_raw(emblem.width, emblem.height, emblem.rgba).expect("validated tray pixels");
    let side = (width.min(height) / 2).max(1);
    let badge = imageops::resize(&badge, side, side, imageops::FilterType::Triangle);
    imageops::overlay(&mut img, &badge, (width - side).into(), (height - side).into());
    Picture { width, height, rgba: img.into_raw() }
}

// SNI descriptions may include simple markup. Keep the text and line
// breaks in the shared plain-text tip, without following links or images.
fn tooltip(text: &str) -> String {
    let plain = || text.chars().take(256).collect();
    if text.len() > 4096 || !text.contains(['<', '&']) { return plain(); }
    let xml = format!("<tip>{}</tip>", text.replace("<br>", "<br/>").replace("&nbsp;", " "));
    let Ok(doc) = roxmltree::Document::parse(&xml) else { return plain() };
    let mut out = String::new();
    for node in doc.descendants() {
        if node.is_text() {
            out.push_str(node.text().unwrap_or_default());
        } else if node.has_tag_name("br") || node.has_tag_name("p") && !out.is_empty() {
            out.push('\n');
        }
    }
    out.trim().chars().take(256).collect()
}

fn decode(body: &[u8], le: bool, address: Address) -> Option<Item> {
    let (mut id, mut title, mut tip, mut status) = ("", "", String::new(), "");
    let (mut icon, mut alert, mut normal, mut attention) = ("", "", None, None);
    let (mut root, mut emblem, mut overlay) = ("", "", None);
    let (mut tip_name, mut tip_picture) = ("", None);
    let (mut menu_only, mut menu) = (false, None);
    Reader::new(body, le).properties(|key, ty, r| {
        match (key, ty) {
            ("Id", "s") => id = r.string()?,
            ("Title", "s") => title = r.string()?,
            ("Status", "s") => status = r.string()?,
            ("IconThemePath", "s") => root = r.string()?,
            ("OverlayIconName", "s") => emblem = r.string()?,
            ("OverlayIconPixmap", "a(iiay)") => overlay = pixmaps(r)?,
            ("IconName", "s") => icon = r.string()?,
            ("AttentionIconName", "s") => alert = r.string()?,
            ("IconPixmap", "a(iiay)") => normal = pixmaps(r)?,
            ("AttentionIconPixmap", "a(iiay)") => attention = pixmaps(r)?,
            ("ItemIsMenu", "b") => menu_only = r.u32()? != 0,
            ("Menu", "o") => {
                let path = r.string()?;
                if path != "/NO_DBUSMENU" && path.len() <= 1024 && object_path(path) {
                    menu = Some(path.to_owned());
                }
            }
            ("ToolTip", "(sa(iiay)ss)") => {
                r.pad(8)?;
                tip_name = r.string()?;
                tip_picture = pixmaps(r)?;
                let (head, detail) = (r.string()?, r.string()?);
                tip = [head, detail].into_iter().map(tooltip).filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join("\n");
            }
            _ => r.skip_property(ty)?,
        }
        Some(())
    })?;
    if status == "Passive" || id.is_empty() && title.is_empty() && icon.is_empty() && normal.is_none() {
        return None;
    }
    let id = if id.is_empty() { address.path.as_str() } else { id };
    let id = id.chars().take(256).collect::<String>();
    if tip.is_empty() {
        tip = if title.is_empty() { id.clone() } else { title.chars().take(256).collect() };
    }
    let picture = (status == "NeedsAttention").then(|| attention.or_else(|| named(alert, root))).flatten()
        .or(normal).or_else(|| named(icon, root))
        .or(tip_picture).or_else(|| named(tip_name, root))
        .or_else(|| named("application-x-executable", ""))
        .map(|base| match overlay.or_else(|| named(emblem, root)) {
            Some(badge) => Arc::new(with_overlay(base, badge)),
            None => Arc::new(base),
        });
    Some(Item { address, id, tip, picture, menu_only, menu })
}

// The same object may register by service name and by object path. Keep
// one slot per owner/path, even when Passive temporarily hides it (#4875).
struct Registered {
    owner: String,
    path: String,
    dirty: bool,
    item: Option<Item>,
}

fn registrations(names: &[String], mut resolve: impl FnMut(&str) -> Option<String>) -> Vec<Registered> {
    let mut list = Vec::new();
    for name in names {
        let Some((service, path)) = registration(name) else { continue };
        let Some(owner) = resolve(service) else { continue };
        if !list.iter().any(|s: &Registered| s.owner == owner && s.path == path) {
            list.push(Registered { owner, path: path.to_owned(), dirty: true, item: None });
        }
    }
    list
}

fn get_item(bus: &mut SessionBus, owner: &str, path: &str) -> Option<Item> {
    for interface in [ITEM, FDO_ITEM] {
        let mut w = Writer::new();
        w.string(interface);
        let serial = bus.send_call(owner, path, PROPS, "GetAll", Some("s"), &w.into_bytes()).ok()?;
        if let Ok(reply) = bus.wait_reply(serial)
            && reply.signature.as_deref() == Some("a{sv}") && reply.sender.as_deref() == Some(owner)
        {
            // Some freedesktop-only items return an empty property map
            // for the KDE interface instead of an UnknownInterface error.
            if Reader::new(&reply.body, reply.le).u32() == Some(0) { continue; }
            return decode(&reply.body, reply.le, Address { owner: owner.to_owned(), path: path.to_owned(), interface });
        }
    }
    None
}

fn registered(bus: &mut SessionBus, owner: &str, watcher: &str) -> Option<Vec<String>> {
    let mut w = Writer::new();
    w.string(watcher);
    w.string("RegisteredStatusNotifierItems");
    let serial = bus.send_call(owner, PATH, PROPS, "Get", Some("ss"), &w.into_bytes()).ok()?;
    let reply = bus.wait_reply(serial).ok()?;
    let mut r = Reader::new(&reply.body, reply.le);
    if r.signature()? != "as" { return None; }
    let mut names = Vec::new();
    r.array(4, |r| {
        let name = r.string()?;
        if names.len() < 128 && registration(name).is_some() && !names.iter().any(|n| n == name) {
            names.push(name.to_owned());
        }
        Some(())
    })?;
    Some(names)
}

fn action(kind: ClickKind, menu: bool) -> Option<&'static str> {
    match kind {
        ClickKind::Left | ClickKind::LeftDouble | ClickKind::KeySelect => Some(if menu { "ContextMenu" } else { "Activate" }),
        ClickKind::Right | ClickKind::KeyContext => Some("ContextMenu"),
        ClickKind::Middle => Some("SecondaryActivate"),
        _ => None,
    }
}

enum Command {
    Click(Address, &'static str, (i32, i32)),
    Scroll(Address, i32, bool),
    Refresh,
}

pub struct Host {
    wake: UnixStream,
    commands: crossbeam_channel::Sender<Command>,
}

impl Host {
    pub fn click(&self, item: &Item, kind: ClickKind, at: (i32, i32)) -> bool {
        let Some(member) = action(kind, item.menu_only) else { return true };
        self.send(Command::Click(item.address.clone(), member, at))
    }

    pub fn scroll(&self, item: &Item, delta: i32, horizontal: bool) -> bool {
        delta != 0 && self.send(Command::Scroll(item.address.clone(), delta, horizontal))
    }

    pub fn refresh(&self) {
        self.send(Command::Refresh);
    }

    fn send(&self, command: Command) -> bool {
        if self.commands.try_send(command).is_err() { return false; }
        (&self.wake).write_all(&[1]).is_ok()
    }
}

fn listen() -> io::Result<SessionBus> {
    let mut bus = SessionBus::connect()?;
    for rule in [
        "interface='org.kde.StatusNotifierWatcher'",
        "interface='org.freedesktop.StatusNotifierWatcher'",
        "interface='org.kde.StatusNotifierItem'",
        "interface='org.freedesktop.StatusNotifierItem'",
        "interface='com.canonical.dbusmenu',member='LayoutUpdated'",
        "interface='com.canonical.dbusmenu',member='ItemsPropertiesUpdated'",
        "interface='org.freedesktop.DBus.Properties',member='PropertiesChanged',arg0='org.kde.StatusNotifierItem'",
        "interface='org.freedesktop.DBus.Properties',member='PropertiesChanged',arg0='org.freedesktop.StatusNotifierItem'",
        "interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.kde.StatusNotifierWatcher'",
        "interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.freedesktop.StatusNotifierWatcher'",
    ] {
        let mut w = Writer::new();
        w.string(&format!("type='signal',{rule}"));
        let serial = bus.send_call(DBUS, "/org/freedesktop/DBus", DBUS, "AddMatch", Some("s"), &w.into_bytes())?;
        bus.wait_reply(serial)?;
    }
    Ok(bus)
}

fn watcher(bus: &mut SessionBus) -> Option<(&'static str, String)> {
    [WATCHER, watcher::FDO].into_iter()
        .find_map(|name| bus.name_owner(name).map(|owner| (name, owner)))
}

fn run(mut wake: UnixStream, commands: crossbeam_channel::Receiver<Command>, mut publish: impl FnMut(Vec<Item>), mut changed: impl FnMut(&Item)) -> io::Result<()> {
    // A second socket keeps signals arriving during a synchronous GetAll.
    let mut events = listen()?;
    let mut bus = SessionBus::connect()?;
    bus.stream.set_read_timeout(Some(Duration::from_millis(600)))?;
    let host = format!("org.kde.StatusNotifierHost-{}", std::process::id());
    let claimed = bus.request_name(&host, 4)? == 1;
    let mut _local = None;
    let mut current = None;
    let mut latest = Vec::new();
    let mut slots = Vec::new();
    let mut due = Instant::now();
    let mut rescan = due;
    loop {
        if Instant::now() >= rescan {
            let mut owner = watcher(&mut bus);
            if owner.is_none() && claimed {
                // Sway and GNOME may have no panel offering a watcher. Keep
                // it only for this tray's lifetime and never replace theirs.
                _local = watcher::start().ok().flatten();
                owner = watcher(&mut bus);
            }
            if owner != current && claimed && let Some((iface, name)) = &owner {
                let mut w = Writer::new();
                w.string(&host);
                let serial = bus.send_call(name, PATH, iface, "RegisterStatusNotifierHost", Some("s"), &w.into_bytes())?;
                let _ = bus.wait_reply(serial);
            }
            current = owner;
            let names = current.as_ref().and_then(|(iface, name)| registered(&mut bus, name, iface)).unwrap_or_default();
            slots = registrations(&names, |name| bus.name_owner(name));
            rescan = Instant::now() + Duration::from_secs(60);
        }
        if Instant::now() >= due {
            for slot in slots.iter_mut().filter(|s| s.dirty) {
                slot.item = get_item(&mut bus, &slot.owner, &slot.path);
                slot.dirty = false;
            }
            let next: Vec<_> = slots.iter().filter_map(|s| s.item.clone()).collect();
            if next != latest {
                latest = next;
                publish(latest.clone());
            }
            due = rescan;
        }
        let mut fds = [events.stream.as_raw_fd(), wake.as_raw_fd()].map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 });
        let timeout = due.saturating_duration_since(Instant::now()).as_millis() as i32 + 1;
        // SAFETY: both descriptors and the entire poll array live across this call.
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, timeout) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted { continue; }
            return Err(error);
        }
        if fds[1].revents != 0 {
            if wake.read(&mut [0; 32])? == 0 { break; }
            for command in commands.try_iter() {
                let mut w = Writer::new();
                let (a, member, sig) = match command {
                    Command::Click(a, member, (x, y)) => {
                        w.u32(x as u32);
                        w.u32(y as u32);
                        (a, member, "ii")
                    }
                    Command::Scroll(a, delta, horizontal) => {
                        w.u32(delta as u32);
                        w.string(if horizontal { "horizontal" } else { "vertical" });
                        (a, "Scroll", "is")
                    }
                    Command::Refresh => { due = Instant::now(); rescan = due; continue; }
                };
                if !latest.iter().any(|it| it.address == a) { continue; }
                let serial = bus.send_call(&a.owner, &a.path, a.interface, member, Some(sig), &w.into_bytes())?;
                let _ = bus.wait_reply(serial);
            }
        }
        if fds[0].revents != 0 {
            let message = dbus::read_message(&mut events.stream)?;
            if message.interface.as_deref() == Some(menu::MENU) {
                // A menu label or check mark changed, not every icon in
                // the tray. Only the open menu needs a fresh layout (#4875).
                for item in &latest {
                    if item.menu.is_some() && item.menu == message.path && message.sender.as_ref() == Some(&item.address.owner) {
                        changed(item);
                    }
                }
            } else if matches!(message.interface.as_deref(), Some(ITEM | FDO_ITEM | PROPS)) {
                // A changing tooltip must not start a GetAll for every
                // other program, including slow ones (#4875).
                if let Some(slot) = slots.iter_mut().find(|s|
                    Some(&s.owner) == message.sender.as_ref() && Some(&s.path) == message.path.as_ref())
                {
                    slot.dirty = true;
                    due = due.min(Instant::now() + Duration::from_millis(90));
                }
            } else {
                due = due.min(Instant::now() + Duration::from_millis(90));
                rescan = due;
            }
        }
    }
    Ok(())
}

/// Dropping the host closes the wake socket. No UI operation joins a thread.
pub fn subscribe(publish: impl FnMut(Vec<Item>) + Send + 'static, changed: impl FnMut(&Item) + Send + 'static) -> Option<Host> {
    let (wake, listener) = UnixStream::pair().ok()?;
    wake.set_nonblocking(true).ok()?;
    let (commands, rx) = crossbeam_channel::bounded(16);
    std::thread::Builder::new().name("dock-tray".into()).spawn(move || {
        let _ = run(listener, rx, publish, changed);
    }).ok()?;
    Some(Host { wake, commands })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(owner: &str) -> Address {
        Address { owner: owner.into(), path: "/Item".into(), interface: ITEM }
    }

    fn properties(status: &str) -> Vec<u8> {
        let mut w = Writer::new();
        w.array(8, |w| {
            for (key, value) in [("Id", "player"), ("Status", status)] {
                w.pad(8);
                w.string(key);
                w.signature("s");
                w.string(value);
            }
            w.pad(8);
            w.string("ToolTip");
            w.signature("(sa(iiay)ss)");
            w.pad(8);
            w.string("");
            w.array(8, |_| {});
            w.string("Player");
            w.string("Paused");
            w.pad(8);
            w.string("IconPixmap");
            w.signature("a(iiay)");
            w.array(8, |w| {
                for (side, n) in [(u32::MAX, 0), (3, 2), (1, 1), (32, 1024), (16, 256)] {
                    w.pad(8);
                    w.u32(side);
                    w.u32(side);
                    w.array(1, |w| for _ in 0..n {
                        for byte in [128, 20, 30, 42] { w.u8(byte); }
                    });
                }
            });
        });
        w.into_bytes()
    }

    #[test]
    fn tray_tips_keep_the_words_and_line_breaks_without_html() {
        assert_eq!(tooltip("<b>Track</b><br/>Rock &amp; Roll"), "Track\nRock & Roll");
        assert_eq!(tooltip("<p>A</p><p>2&nbsp;&lt; 3<br>4</p>"), "A\n2 < 3\n4");
        assert_eq!(tooltip("2 < 3 & 4 > 2"), "2 < 3 & 4 > 2");
        assert_eq!(tooltip(&"é".repeat(300)).chars().count(), 256);
    }

    #[test]
    fn two_names_for_one_tray_object_do_not_duplicate_its_icon() {
        let names = ["org.demo.Tray", ":1.5/StatusNotifierItem", ":1.5/Second", "org.demo.Gone"]
            .map(str::to_owned);
        let slots = registrations(&names, |name| (name != "org.demo.Gone").then(|| ":1.5".to_owned()));
        assert_eq!(slots.len(), 2);
        assert_eq!(slots[0].path, "/StatusNotifierItem");
        assert_eq!(slots[1].path, "/Second");
        assert!(slots.iter().all(|s| s.dirty));
    }

    #[test]
    fn registrations_accept_the_default_path_and_independent_items_on_one_connection() {
        assert_eq!(registration("org.test.Tray"), Some(("org.test.Tray", "/StatusNotifierItem")));
        assert_eq!(registration(":1.72/Item_12"), Some((":1.72", "/Item_12")));
        for s in ["", "/foo", "org.test//invalid", "a.b/../tmp", "bad name.d/Tray", "a.b/Item-1"] {
            assert!(registration(s).is_none());
        }
    }

    #[test]
    fn the_tray_uses_the_nearest_whole_argb_image_and_hides_passive_items() {
        let data = properties("Active");
        let item = decode(&data, true, address(":1.8")).unwrap();
        assert_eq!(item.tip, "Player\nPaused");
        let pic = item.picture.unwrap();
        assert_eq!((pic.width, pic.height), (32, 32));
        assert_eq!(&pic.rgba[..4], &[20, 30, 42, 128]);
        assert!(decode(&data[..data.len()-1], true, address(":1.8")).is_none());
        assert!(decode(&properties("Passive"), true, address(":1.8")).is_none());
    }

    #[test]
    fn a_transparent_alert_falls_back_to_the_icon_and_its_status_badge() {
        let mut w = Writer::new();
        w.array(8, |w| {
            w.string("Status");
            w.signature("s");
            w.string("NeedsAttention");
            for (key, argb) in [
                ("AttentionIconPixmap", [0, 2, 4, 5]),
                ("IconPixmap", [255, 210, 12, 10]),
                ("OverlayIconPixmap", [255, 30, 140, 180]),
            ] {
                w.pad(8);
                w.string(key);
                w.signature("a(iiay)");
                w.array(8, |w| {
                    w.u32(4);
                    w.u32(4);
                    w.array(1, |w| for _ in 0..16 { for byte in argb { w.u8(byte); } });
                });
            }
        });
        let pic = decode(&w.into_bytes(), true, address(":1.8")).unwrap().picture.unwrap();
        assert_eq!(&pic.rgba[..4], &[210, 12, 10, 255]);
        assert_eq!(&pic.rgba[32..36], &[210, 12, 10, 255]);
        assert_eq!(&pic.rgba[40..44], &[30, 140, 180, 255]);
    }

    #[test]
    fn a_restarted_program_keeps_its_place_but_not_its_pending_click() {
        let data = properties("Active");
        let a = decode(&data, true, address(":1.1")).unwrap();
        let b = decode(&data, true, address(":1.2")).unwrap();
        assert_eq!(a.id, b.id);
        assert!(!a.same_registration(&b));
        assert_eq!(action(ClickKind::Left, false), Some("Activate"));
        assert_eq!(action(ClickKind::Left, true), Some("ContextMenu"));
        assert_eq!(action(ClickKind::Middle, false), Some("SecondaryActivate"));
        assert_eq!(action(ClickKind::KeyContext, false), Some("ContextMenu"));
        assert_eq!(action(ClickKind::HoverIn, false), None);
    }
}
