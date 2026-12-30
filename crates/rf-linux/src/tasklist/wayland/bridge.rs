//! Plasma's session-only KWin script and an optional GNOME Shell extension (#4875).
//! The compositor sends snapshots to this process and waits for the next action.
//! Never accept a window list from a different owner of a well-known bus name.
use super::{WaylandCommand, WaylandWindow};
use crate::dbus::{FLAG_NO_REPLY_EXPECTED, MSG_METHOD_CALL, Message, Reader, SessionBus, Writer, read_message};
use anyhow::{Context, Result, ensure};
use crossbeam_channel::{Receiver, Sender};
use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::{Arc, Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

// No notification text or count leaves the shell. Only send toggle requests
// while its extension is listening, never queue them for the next session.
static DATE_MENU: AtomicBool = AtomicBool::new(false);

pub(super) fn has_date_menu() -> bool {
    DATE_MENU.load(Ordering::Relaxed)
}

const KWIN: &str = "org.kde.KWin";
const SCRIPTING: &str = "org.kde.kwin.Scripting";
const PATH: &str = "/com/rustyfiles/Dock";
const IFACE: &str = "com.rustyfiles.Dock";

type Windows = Arc<Mutex<HashMap<u32, WaylandWindow>>>;

#[derive(serde::Deserialize)]
struct Row {
    id: u32,
    title: String,
    app: String,
    active: bool,
    minimized: bool,
    #[serde(flatten)]
    placement: super::Placement,
}

fn outputs(json: &str) -> Result<Vec<(String, crate::dock::Rect)>> {
    let screens: Vec<(String, [i32; 4])> = serde_json::from_str(json)?;
    screens.into_iter().map(|(name, frame)| {
        ensure!(!name.is_empty(), "unnamed screen");
        Ok((super::display_name(&name), super::frame_rect(frame).context("invalid screen dimensions")?))
    }).collect()
}

fn windows(json: &str) -> Result<HashMap<u32, WaylandWindow>> {
    let rows: Vec<Row> = serde_json::from_str(json)?;
    let mut out = HashMap::with_capacity(rows.len());
    for row in rows {
        ensure!(row.id != 0 && row.id < super::super::NATIVE as u32 && !out.contains_key(&row.id), "invalid window id");
        out.insert(row.id, WaylandWindow {
            id: row.id as isize,
            title: row.title,
            app_id: (!row.app.is_empty()).then_some(row.app),
            minimized: row.minimized,
            activated: row.active,
            placement: row.placement,
        });
    }
    Ok(out)
}

fn action(command: Option<WaylandCommand>) -> (String, u32) {
    let (name, id) = match command {
        Some(WaylandCommand::Activate(id) | WaylandCommand::Minimize(id, false)) => ("activate", id),
        Some(WaylandCommand::Minimize(id, true)) => ("minimize", id),
        Some(WaylandCommand::Close(id)) => ("close", id),
        Some(WaylandCommand::Place(id, Some((x, y)))) => return (format!("move:{x}:{y}"), id),
        Some(WaylandCommand::Place(id, None)) => ("fit", id),
        Some(WaylandCommand::Notifications) => ("notifications", 0),
        None => ("", 0),
    };
    (name.into(), id)
}

/// The script names this connection's unique D-Bus name. It cannot send window data
/// to another process that happens to start after the Dock exits.
fn script(service: &str, plugin: &str) -> Result<String> {
    ensure!(service.starts_with(':') && service.len() > 1, "expected a unique D-Bus name");
    Ok(format!("const service = {};\nconst plugin = {};\nconst objectPath = '{PATH}';\nconst iface = '{IFACE}';\n{}",
        serde_json::to_string(service)?, serde_json::to_string(plugin)?, include_str!("kwin.js")))
}

// Plasma 6.3 can reuse the id of a still-running plugin after a lower id
// was unloaded. Never send run() to a script that predates our request.
fn in_use(xml: &str, id: u32) -> bool {
    xml.contains(&format!(r#"name="Script{id}""#)) || xml.contains(&format!("name='Script{id}'"))
}

fn load(bus: &mut SessionBus, name: &str) -> Result<String> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").context("no session directory")?;
    let path = std::path::PathBuf::from(runtime).join(format!("{name}.js"));
    ensure!(path.is_absolute(), "expected an absolute runtime path");
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
    let result = (|| {
        file.write_all(script(&bus.unique_name, name)?.as_bytes())?;
        drop(file);
        let serial = bus.send_call(KWIN, "/Scripting", "org.freedesktop.DBus.Introspectable", "Introspect", None, &[])?;
        let before = bus.wait_reply(serial)?;
        let scripts = Reader::new(&before.body, before.le).string().context("missing KWin scripting interface")?;
        let mut args = Writer::new();
        args.string(path.to_str().context("invalid session directory")?);
        args.string(name);
        let serial = bus.send_call(KWIN, "/Scripting", SCRIPTING, "loadScript", Some("ss"), &args.into_bytes())?;
        let reply = bus.wait_reply(serial)?;
        let owner = reply.sender.context("missing KWin sender")?;
        let id = Reader::new(&reply.body, reply.le).u32().context("missing KWin script id")?;
        ensure!(id <= i32::MAX as u32, "KWin declined the dock script");
        if in_use(scripts, id) {
            unload(bus, &owner, name);
            anyhow::bail!("KWin returned an occupied script id");
        }
        let path = format!("/Scripting/Script{id}");
        if let Err(e) = bus.send_call(&owner, &path, "org.kde.kwin.Script", "run", None, &[])
            .and_then(|serial| bus.wait_reply(serial))
        {
            unload(bus, &owner, name);
            return Err(e.into());
        }
        Ok(owner)
    })();
    // run() has read the file. Only the script in this session lives until the dock exits.
    let _ = std::fs::remove_file(path);
    result
}

// The optional extension watches this name. Only the unique owner of
// org.gnome.Shell can send updates, and no script is loaded into GNOME.
fn watch_gnome(bus: &mut SessionBus) -> Result<String> {
    let mut args = Writer::new();
    args.string("org.gnome.Shell");
    let serial = bus.send_call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
        "GetNameOwner", Some("s"), &args.into_bytes())?;
    let owner = bus.wait_reply(serial)?;
    let name = Reader::new(&owner.body, owner.le).string().context("no GNOME Shell owner")?;
    ensure!(name.starts_with(':'), "expected a unique GNOME Shell name");
    ensure!(bus.request_name("com.rustyfiles.LinuxDock", 4)? == 1, "dock name already taken");
    Ok(name.to_owned())
}

fn reply(bus: &mut SessionBus, owner: &str, serial: u32, (word, id): (&str, u32)) -> Result<()> {
    let mut args = Writer::new();
    args.string(word);
    args.u32(id);
    bus.send_reply(serial, Some(owner), Some("su"), &args.into_bytes())?;
    Ok(())
}

fn serve(bus: &mut SessionBus, owner: &str, shared: &Windows, commands: &Receiver<WaylandCommand>, stop: Receiver<()>, gnome: bool) -> Result<()> {
    // Read independently so incoming window changes and clicks both wake this worker.
    // With the desktop idle the only traffic is a keepalive every few seconds.
    let mut stream = bus.stream.try_clone()?;
    stream.set_read_timeout(None)?;
    let (tx, messages) = crossbeam_channel::bounded::<Message>(16);
    for message in bus.pending.drain(..) {
        tx.try_send(message).map_err(|_| anyhow::anyhow!("too many pending D-Bus requests"))?;
    }
    std::thread::Builder::new().name("rf-dock-events".into()).spawn(move || {
        while let Ok(message) = read_message(&mut stream) {
            if tx.send(message).is_err() { break }
        }
    })?;
    let tick = crossbeam_channel::tick(Duration::from_secs(4));
    let never = crossbeam_channel::never();
    let mut next = None;
    let mut seen = (!gnome).then(Instant::now);
    loop {
        let ready = if next.is_some() { commands } else { &never };
        crossbeam_channel::select! {
            recv(stop) -> _ => {
                if let Some(serial) = next.take() {
                    reply(bus, owner, serial, ("stop", 0))?;
                }
                return Ok(());
            }
            recv(messages) -> message => {
                let m = message?;
                if m.msg_type != MSG_METHOD_CALL || m.sender.as_deref() != Some(owner)
                    || m.path.as_deref() != Some(PATH) || m.interface.as_deref() != Some(IFACE)
                {
                    continue;
                }
                match m.member.as_deref() {
                    Some("Outputs") if !gnome => {
                        if let Some(json) = Reader::new(&m.body, m.le).string()
                            && let Ok(layout) = outputs(json)
                        {
                            crate::dock::system::set_wayland_layout(layout);
                        }
                        if m.flags & FLAG_NO_REPLY_EXPECTED == 0 {
                            bus.send_reply(m.serial, Some(owner), None, &[])?;
                        }
                    }
                    Some("Windows") => {
                        let json = Reader::new(&m.body, m.le).string().context("missing window list")?;
                        let updated = windows(json)?;
                        *shared.lock().unwrap_or_else(|p| p.into_inner()) = updated;
                        if m.flags & FLAG_NO_REPLY_EXPECTED == 0 {
                            bus.send_reply(m.serial, Some(owner), None, &[])?;
                        }
                    }
                    Some("Next") if next.is_none() => {
                        next = Some(m.serial);
                        if gnome { DATE_MENU.store(true, Ordering::Relaxed) }
                        seen = Some(Instant::now());
                    }
                    Some(event @ ("PointerLeft" | "DesktopPressed")) if gnome => {
                        use crate::dock::SystemEvent;
                        crate::dock::system::notify(if event == "PointerLeft" { SystemEvent::PointerLeft } else { SystemEvent::DesktopPressed });
                        if m.flags & FLAG_NO_REPLY_EXPECTED == 0 {
                            bus.send_reply(m.serial, Some(owner), None, &[])?;
                        }
                    }
                    Some("Detached") if gnome => {
                        DATE_MENU.store(false, Ordering::Relaxed);
                        shared.lock().unwrap_or_else(|p| p.into_inner()).clear();
                        seen = None;
                        next = None;
                        if m.flags & FLAG_NO_REPLY_EXPECTED == 0 {
                            bus.send_reply(m.serial, Some(owner), None, &[])?;
                        }
                    }
                    _ => {}
                }
            }
            recv(ready) -> command => {
                if let Some(serial) = next.take() {
                    let (word, id) = action(Some(command?));
                    reply(bus, owner, serial, (&word, id))?;
                }
            }
            recv(tick) -> _ => {
                if seen.is_some_and(|t| t.elapsed() >= Duration::from_secs(15)) {
                    ensure!(gnome, "KWin script stopped");
                    DATE_MENU.store(false, Ordering::Relaxed);
                    shared.lock().unwrap_or_else(|p| p.into_inner()).clear();
                    seen = None;
                    next = None;
                }
                if let Some(serial) = next.take() {
                    reply(bus, owner, serial, ("", 0))?;
                }
            }
        }
    }
}

// A normal quit should release the script before a new dock can start. Keep
// the script's own watchdog for crashes and disconnected sessions.
static STOP: OnceLock<(Sender<()>, Receiver<()>)> = OnceLock::new();

pub(crate) fn stop() {
    if let Some((stop, done)) = STOP.get() && stop.try_send(()).is_ok() {
        let _ = done.recv_timeout(Duration::from_millis(100));
    }
}

pub(super) fn run(shared: Windows, commands: Receiver<WaylandCommand>, gnome: bool) -> Result<()> {
    let mut bus = SessionBus::connect()?;
    let name = format!("rustyfiles-dock-{}", std::process::id());
    let owner = if gnome { watch_gnome(&mut bus)? } else { load(&mut bus, &name)? };
    let (request, stop) = crossbeam_channel::bounded(1);
    let (finish, done) = crossbeam_channel::bounded(1);
    let _ = STOP.set((request, done));
    let result = serve(&mut bus, &owner, &shared, &commands, stop, gnome);
    shared.lock().unwrap_or_else(|p| p.into_inner()).clear();
    DATE_MENU.store(false, Ordering::Relaxed);
    if !gnome { unload(&mut bus, &owner, &name) }
    let _ = bus.stream.shutdown(std::net::Shutdown::Both);
    let _ = finish.try_send(());
    result
}

fn unload(bus: &mut SessionBus, owner: &str, name: &str) {
    let mut args = Writer::new();
    args.string(name);
    let _ = bus.send_call(owner, "/Scripting", SCRIPTING, "unloadScript", Some("s"), &args.into_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kwin_script_id_must_be_new_and_match_in_full() {
        let xml = r#"<node><node name="Script10"/><node name='Script2'/></node>"#;
        assert!(in_use(xml, 10));
        assert!(in_use(xml, 2));
        assert!(!in_use(xml, 1));
        assert!(!in_use(xml, 0));
    }

    #[test]
    fn kwin_positions_a_fractionally_scaled_output_in_logical_pixels() {
        let screens = outputs(r#"[["X11-0",[0,0,1200,800]],["X11-1",[1200,0,960,640]]]"#).unwrap();
        assert_eq!(screens[1].0, super::super::display_name("X11-1"));
        assert_eq!(screens[1].1, crate::dock::Rect::new(1200, 0, 2160, 640));
        assert!(outputs(r#"[["screen",[2147483647,0,1200,900]]]"#).is_err());
        assert!(outputs(r#"[["screen",[0,0,0,900]]]"#).is_err());
    }

    #[test]
    fn current_desktop_and_placement_are_optional_in_the_window_bridge() {
        let list = windows(r#"[{"id":1,"title":"Demo","app":"test","active":false,"minimized":false,
            "frame":[-900,40,800,600],"maximized":true,"elsewhere":true,"attention":true}]"#).unwrap();
        let info = &list[&1].placement;
        assert!(info.maximized && info.elsewhere && info.attention);
        assert_eq!(info.rect(None), Some(crate::dock::Rect::new(-900, 40, -100, 640)));
        let bad = super::super::Placement { frame: Some([i32::MAX, 0, 800, 600]), ..Default::default() };
        assert_eq!(bad.rect(None), None);
    }

    #[test]
    fn kwin_snapshots_preserve_titles_and_window_identity() {
        let tasks = windows(r#"[{"id":16,"title":"A \"file\" | /tmp/å","app":"org.kde.kate","active":true,"minimized":false},
            {"id":2,"title":"second","app":"","active":false,"minimized":true}]"#).unwrap();
        assert_eq!(tasks[&16].title, "A \"file\" | /tmp/å");
        assert_eq!(tasks[&16].app_id.as_deref(), Some("org.kde.kate"));
        assert!(tasks[&16].activated && tasks[&2].minimized);
        assert_eq!(tasks[&2].app_id, None);
        assert!(windows("[]").unwrap().is_empty());
        assert!(windows("garbage").is_err());
        let row = |id| format!(r#"{{"id":{id},"title":"x","app":"x","active":false,"minimized":false}}"#);
        assert!(windows(&format!("[{}]", row(0))).is_err());
        assert!(windows(&format!("[{}]", row(1 << 30))).is_err());
        assert!(windows(&format!("[{},{}]", row(7), row(7))).is_err());
    }

    #[test]
    fn only_the_dock_connection_receives_updates_and_actions_use_numeric_ids() {
        assert!(script("org.example.Name", "dock").is_err());
        assert!(script(":1.4", "dock").unwrap().contains("const service = \":1.4\";"));
        assert_eq!(action(None), ("".into(), 0));
        assert_eq!(action(Some(WaylandCommand::Notifications)), ("notifications".into(), 0));
        assert_eq!(action(Some(WaylandCommand::Activate(5))), ("activate".into(), 5));
        assert_eq!(action(Some(WaylandCommand::Minimize(5, true))), ("minimize".into(), 5));
        assert_eq!(action(Some(WaylandCommand::Close(12))), ("close".into(), 12));
        assert_eq!(action(Some(WaylandCommand::Place(12, Some((-900, 80))))), ("move:-900:80".into(), 12));
        assert_eq!(action(Some(WaylandCommand::Place(7, None))), ("fit".into(), 7));
    }
}
