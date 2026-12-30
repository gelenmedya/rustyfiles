//! Media controls for the Linux dock (#4875). The selected player can
//! supply a cached picture. Never fetch a remote cover or open a track URL.
use super::{ArtState, MediaSession, MediaSnapshot, PreviewMedia, Timeline, Transport, artwork};
use crate::dbus::{Reader, SessionBus, Writer};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PREFIX: &str = "org.mpris.MediaPlayer2.";
const ROOT: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PROPS: &str = "org.freedesktop.DBus.Properties";

#[derive(Default)]
struct Info {
    playing: Option<bool>,
    title: String,
    artist: String,
    track: String,
    cover: String,
    length: i64,
    position: Option<i64>,
    control: bool,
    previous: bool,
    next: bool,
    pause: bool,
    play: bool,
    seek: bool,
}

fn flag(r: &mut Reader<'_>) -> Option<bool> {
    match r.u32()? {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

fn info(body: &[u8], le: bool) -> Option<Info> {
    let mut out = Info::default();
    Reader::new(body, le).properties(|key, ty, r| {
        match (key, ty) {
            ("PlaybackStatus", "s") => out.playing = match r.string()? {
                "Playing" => Some(true),
                "Paused" => Some(false),
                _ => None,
            },
            ("Position", "x") => out.position = Some(r.i64()?),
            ("CanControl", "b") => out.control = flag(r)?,
            ("CanGoPrevious", "b") => out.previous = flag(r)?,
            ("CanGoNext", "b") => out.next = flag(r)?,
            ("CanPause", "b") => out.pause = flag(r)?,
            ("CanPlay", "b") => out.play = flag(r)?,
            ("CanSeek", "b") => out.seek = flag(r)?,
            ("Metadata", "a{sv}") => r.properties(|k, t, r| {
                match (k, t) {
                    ("xesam:title", "s") => out.title = r.string()?.to_owned(),
                    ("xesam:artist", "as") => out.artist = r.string_array()?.join(", "),
                    ("xesam:artist", "s") => out.artist = r.string()?.to_owned(),
                    ("mpris:length", "x" | "t") => out.length = r.i64()?,
                    ("mpris:trackid", "o") => out.track = r.string()?.to_owned(),
                    ("mpris:artUrl", "s") => {
                        let uri = r.string()?;
                        if uri.starts_with("file://") && uri.len() <= 12_288 {
                            out.cover = uri.to_owned();
                        }
                    }
                    _ => r.skip_property(t)?,
                }
                Some(())
            })?,
            _ => r.skip_property(ty)?,
        }
        Some(())
    })?;
    out.playing.map(|_| out)
}

impl Info {
    fn timeline(&self) -> Option<Timeline> {
        // MPRIS uses microseconds. GPUI advances a playing timeline between replies.
        let duration_ms = u64::try_from(self.length).ok()? / 1000;
        let position_ms = self.position?.max(0) as u64 / 1000;
        (duration_ms != 0).then(|| Timeline { duration_ms, position_ms: position_ms.min(duration_ms), at: Instant::now() })
    }

    fn session(&self, app: String) -> MediaSession {
        let playing = self.playing == Some(true);
        MediaSession {
            app, title: self.title.clone(), artist: self.artist.clone(), playing,
            can_previous: self.control && self.previous,
            can_next: self.control && self.next,
            can_toggle: self.control && if playing { self.pause } else { self.play },
            can_seek: self.control && self.seek && self.track.starts_with('/')
                && self.track != "/org/mpris/MediaPlayer2/TrackList/NoTrack" && self.timeline().is_some(),
            artwork: None,
        }
    }
}

struct Source {
    name: String,
    owner: String,
    info: Info,
}

fn players(bus: &mut SessionBus) -> Option<Vec<String>> {
    let id = bus.send_call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "ListNames", None, &[]).ok()?;
    let reply = bus.wait_reply(id).ok()?;
    let mut names = Reader::new(&reply.body, reply.le).string_array()?;
    names.retain(|s| s.starts_with(PREFIX));
    names.sort();
    Some(names)
}

fn player_info(bus: &mut SessionBus, owner: &str) -> Option<Info> {
    let mut args = Writer::new();
    args.string(PLAYER);
    let id = bus.send_call(owner, PATH, PROPS, "GetAll", Some("s"), &args.into_bytes()).ok()?;
    let reply = bus.wait_reply(id).ok()?;
    if reply.signature.as_deref() != Some("a{sv}") || reply.body.len() > 1024 * 1024 { return None; }
    info(&reply.body, reply.le)
}

fn sources(bus: &mut SessionBus) -> Option<Vec<Source>> {
    let names = players(bus)?;
    let mut players = Vec::new();
    for name in names.into_iter().take(16) {
        let Some(owner) = bus.name_owner(&name) else { continue };
        if players.iter().any(|s: &Source| s.owner == owner) { continue; }
        if let Some(info) = player_info(bus, &owner) {
            players.push(Source { name, owner, info });
        }
    }
    Some(players)
}

fn root_string(bus: &mut SessionBus, owner: &str, property: &str) -> Option<String> {
    let mut args = Writer::new();
    args.string(ROOT);
    args.string(property);
    let id = bus.send_call(owner, PATH, PROPS, "Get", Some("ss"), &args.into_bytes()).ok()?;
    let reply = bus.wait_reply(id).ok()?;
    let mut r = Reader::new(&reply.body, reply.le);
    (r.signature()? == "s").then_some(())?;
    let name = r.string()?.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

// A Wayland compositor may omit the PID, and the player can live in another
// process. In either case require one exact desktop ID, never a partial name
// or the player last used in the control centre (#4875).
fn preview_owner<'a>(
    owners: &'a [(String, Option<u32>)], pid: u32, key: &str, mut desktop: impl FnMut(&str) -> Option<String>,
) -> Option<&'a str> {
    let mut same_process = owners.iter().filter(|(_, other)| pid != 0 && *other == Some(pid));
    if let Some((owner, _)) = same_process.next() {
        return same_process.next().is_none().then_some(owner);
    }
    let id = key.strip_suffix(".desktop").unwrap_or(key);
    if id.is_empty() || id.contains('/') { return None; }
    let mut same_app = owners.iter().filter(|(owner, _)| desktop(owner).is_some_and(|entry| {
        id.eq_ignore_ascii_case(entry.strip_suffix(".desktop").unwrap_or(&entry))
    }));
    let (owner, _) = same_app.next()?;
    same_app.next().is_none().then_some(owner)
}

impl Target {
    fn preview(&self) -> Option<PreviewMedia> {
        let s = &self.session;
        let mut actions = Vec::new();
        if s.can_previous { actions.push(Transport::Previous); }
        if s.can_toggle { actions.push(Transport::PlayPause); }
        if s.can_next { actions.push(Transport::Next); }
        (!actions.is_empty()).then(|| PreviewMedia { source: self.owner.clone(), playing: s.playing, actions })
    }
}

/// Called on a worker only for a single window. Recheck the unique owner,
/// capabilities and play state at the click, in case the player restarted.
pub fn preview_media(win: crate::dock::winops::WinRef, key: &str, action: Option<(&PreviewMedia, Transport)>) -> Option<PreviewMedia> {
    if !win.is_still() { return None; }
    let mut bus = connect()?;
    let names = players(&mut bus)?;
    if names.len() > 16 { return None; }
    let mut owners = Vec::new();
    for name in names {
        let Some(owner) = bus.name_owner(&name) else { continue };
        if owners.iter().any(|(id, _)| *id == owner) { continue; }
        let pid = (win.pid != 0).then(|| bus.connection_pid(&owner)).flatten();
        owners.push((owner, pid));
    }
    let owner = preview_owner(&owners, win.pid, key, |o| root_string(&mut bus, o, "DesktopEntry"))?;
    let session = player_info(&mut bus, owner)?.session(String::new());
    let target = Target { owner: owner.to_owned(), track: String::new(), session };
    let state = target.preview()?;
    if !win.is_still() { return None; }
    if let Some((expected, command)) = action {
        if expected != &state || !state.actions.contains(&command) { return None; }
        target.send(&mut bus, Command::Button(command));
    }
    Some(state)
}

fn select(list: &[Source], kept: &str, advance: bool) -> Option<usize> {
    if let Some(i) = list.iter().position(|s| s.owner == kept) {
        return Some((i + usize::from(advance)) % list.len());
    }
    (!list.is_empty()).then(|| list.iter().position(|s| s.info.playing == Some(true)).unwrap_or(0))
}

#[derive(Clone)]
struct Target {
    owner: String,
    track: String,
    session: MediaSession,
}

enum Command {
    NextSource,
    Button(Transport),
    Seek(u64),
}

impl Target {
    fn send(&self, bus: &mut SessionBus, cmd: Command) {
        let s = &self.session;
        let mut args = Writer::new();
        let (method, sig) = match cmd {
            Command::Button(Transport::Next) if s.can_next => ("Next", None),
            Command::Button(Transport::Previous) if s.can_previous => ("Previous", None),
            Command::Button(Transport::PlayPause) if s.can_toggle => (if s.playing { "Pause" } else { "Play" }, None),
            Command::Seek(ms) if s.can_seek => {
                args.string(&self.track);
                let Some(us) = i64::try_from(ms).ok().and_then(|ms| ms.checked_mul(1000)) else { return };
                args.i64(us);
                ("SetPosition", Some("ox"))
            }
            _ => return,
        };
        if let Ok(id) = bus.send_call(&self.owner, PATH, PLAYER, method, sig, &args.into_bytes()) {
            let _ = bus.wait_reply(id);
        }
    }
}

fn snapshot(bus: &mut SessionBus, prev: Option<&Target>, advance: bool, art: &mut ArtState) -> (MediaSnapshot, Option<Target>) {
    let Some(list) = sources(bus) else { return (MediaSnapshot::default(), None) };
    let kept = prev.map_or("", |t| t.owner.as_str());
    let Some(source) = select(&list, kept, advance) else {
        art.clear();
        return (MediaSnapshot { available: true, ..Default::default() }, None);
    };
    let player = &list[source];
    let app = prev.filter(|t| t.owner == player.owner).map(|t| t.session.app.clone())
        .or_else(|| root_string(bus, &player.owner, "Identity"))
        .unwrap_or_else(|| player.name[PREFIX.len()..].split('.').next().unwrap_or_default().to_owned());
    let mut session = player.info.session(app);
    let info = &player.info;
    if info.cover.is_empty() {
        art.clear();
    } else {
        // Players can reuse the same file for successive tracks (#4875).
        let track = format!("{}\0{}\0{}", info.track, info.title, info.artist);
        let key = (player.owner.clone(), track, info.cover.clone());
        if art.needs_decode(&key) {
            art.offer(key, artwork::load(&info.cover));
        }
        session.artwork = art.picture();
    }
    let target = Target { owner: player.owner.clone(), track: player.info.track.clone(), session: session.clone() };
    let snap = MediaSnapshot {
        available: true, session: Some(session), timeline: player.info.timeline(),
        sources: list.len(), source, aumid: player.name.clone(),
    };
    (snap, Some(target))
}

pub struct Media {
    commands: crossbeam_channel::Sender<(Target, Command)>,
    shown: Arc<Mutex<Option<Target>>>,
}

impl Media {
    fn send(&self, cmd: Command) {
        // Bind the button to the actual bus owner and track shown at the
        // time of the click, never a new player with the same program name.
        if let Ok(shown) = self.shown.lock() && let Some(target) = shown.as_ref() {
            let _ = self.commands.try_send((target.clone(), cmd));
        }
    }

    pub fn transport(&self, t: Transport) { self.send(Command::Button(t)); }
    pub fn seek(&self, ms: u64) { self.send(Command::Seek(ms)); }
    pub fn next_source(&self) { self.send(Command::NextSource); }
}

fn connect() -> Option<SessionBus> {
    let bus = SessionBus::connect().ok()?;
    bus.stream.set_read_timeout(Some(Duration::from_millis(500))).ok()?;
    Some(bus)
}

pub fn subscribe(callback: impl Fn(&MediaSnapshot) + Send + Sync + 'static) -> Media {
    let (commands, requests) = crossbeam_channel::bounded::<(Target, Command)>(16);
    let shown = Arc::new(Mutex::new(None));
    let shared = shown.clone();
    let _ = std::thread::Builder::new().name("rf-mpris".into()).spawn(move || {
        let Some(mut bus) = connect() else { callback(&MediaSnapshot::default()); return };
        let (mut prev, mut advance) = (None, false);
        let mut art = ArtState::new();
        let mut last = None;
        loop {
            let (mut snap, target) = snapshot(&mut bus, prev.as_ref(), advance, &mut art);
            if let Ok(mut shown) = shared.lock() { *shown = target.clone(); }
            prev = target;
            // No need to repaint a paused track on every poll.
            if snap.session.as_ref().is_some_and(|s| !s.playing)
                && let Some(old) = last.as_ref().and_then(|s: &MediaSnapshot| s.timeline)
                && let Some(time) = &mut snap.timeline
            {
                time.at = old.at;
            }
            if last.as_ref() != Some(&snap) {
                callback(&snap);
                last = Some(snap);
            }
            advance = false;
            match requests.recv_timeout(Duration::from_secs(if prev.is_some() { 1 } else { 2 })) {
                Ok((_, Command::NextSource)) => advance = true,
                Ok((target, cmd)) => target.send(&mut bus, cmd),
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }
        }
    });
    Media { commands, shown }
}

pub fn read_once() -> MediaSnapshot {
    connect().map(|mut bus| snapshot(&mut bus, None, false, &mut ArtState::new()).0).unwrap_or_default()
}

pub fn open_player(name: &str) {
    if !name.starts_with(PREFIX) { return; }
    let Some(mut bus) = connect() else { return };
    let Some(owner) = bus.name_owner(name) else { return };
    let _ = bus.send_call(&owner, PATH, ROOT, "Raise", None, &[]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(w: &mut Writer, key: &str, ty: &str) {
        w.pad(8);
        w.string(key);
        w.signature(ty);
    }

    fn example(control: bool) -> Vec<u8> {
        let mut w = Writer::new();
        w.array(8, |w| {
            field(w, "PlaybackStatus", "s");
            w.string("Playing");
            field(w, "Metadata", "a{sv}");
            w.array(8, |w| {
                field(w, "mpris:trackid", "o");
                w.string("/track/7");
                field(w, "mpris:artUrl", "s");
                w.string("file:///tmp/cover%20art.png");
                field(w, "xesam:genre", "as");
                w.array(4, |a| a.string("Unknown"));
                field(w, "xesam:title", "s");
                w.string("Project");
                field(w, "xesam:artist", "as");
                w.array(4, |a| { a.string("First"); a.string("Second"); });
                field(w, "mpris:length", "x");
                w.i64(96_500_000);
            });
            field(w, "Volume", "d");
            w.f64(0.42);
            field(w, "Position", "x");
            w.i64(10_250_000);
            for (k, on) in [("CanControl", control), ("CanPause", true), ("CanSeek", true), ("CanGoNext", false)] {
                field(w, k, "b");
                w.u32(u32::from(on));
            }
        });
        w.into_bytes()
    }

    #[test]
    fn mpris_metadata_and_times_use_the_players_units_and_actions() {
        let bytes = example(true);
        let state = info(&bytes, true).unwrap();
        assert_eq!(state.cover, "file:///tmp/cover%20art.png");
        let s = state.session("Test".into());
        assert_eq!((s.title.as_str(), s.artist.as_str()), ("Project", "First, Second"));
        assert!(s.playing && s.can_toggle && s.can_seek && !s.can_next);
        let t = state.timeline().unwrap();
        assert_eq!((t.position_ms, t.duration_ms), (10_250, 96_500));
        let blocked = info(&example(false), true).unwrap().session("Test".into());
        assert!(!blocked.can_toggle && !blocked.can_seek);
        for len in 0..bytes.len() {
            assert!(info(&bytes[..len], true).is_none());
        }
    }

    #[test]
    fn previews_require_one_process_or_one_exact_desktop_entry() {
        let owners = [(":1.2".into(), Some(50)), (":1.5".into(), Some(60))];
        let entry = |o: &str| Some(if o == ":1.2" { "Player" } else { "PlayerBeta" }.to_owned());
        assert_eq!(preview_owner(&owners, 60, "player.desktop", |_| unreachable!()), Some(":1.5"));
        assert_eq!(preview_owner(&owners, 0, "player.desktop", entry), Some(":1.2"));
        assert_eq!(preview_owner(&owners, 12, "playerbeta", entry), Some(":1.5"));
        assert_eq!(preview_owner(&owners, 0, "play", entry), None);
        assert_eq!(preview_owner(&owners, 0, "player", |_| Some("Player".into())), None);
        let twins = [(":1.2".into(), Some(50)), (":1.5".into(), Some(50))];
        assert_eq!(preview_owner(&twins, 50, "player", entry), None);
    }

    #[test]
    fn previews_offer_only_available_actions_and_notice_player_replacement() {
        let mut info = Info { control: true, playing: Some(true), play: true, ..Default::default() };
        let show = |owner: &str, info: &Info| Target {
            owner: owner.into(), track: String::new(), session: info.session(String::new()),
        }.preview();
        assert!(show(":1.2", &info).is_none());
        info.playing = Some(false);
        let paused = show(":1.2", &info).unwrap();
        assert_eq!(paused.actions, [Transport::PlayPause]);
        assert_ne!(paused, show(":1.3", &info).unwrap());
        info.previous = true;
        info.next = true;
        assert_eq!(show(":1.2", &info).unwrap().actions, [Transport::Previous, Transport::PlayPause, Transport::Next]);
        info.control = false;
        assert!(show(":1.2", &info).is_none());
    }

    #[test]
    fn playing_comes_first_and_the_user_can_choose_a_paused_player() {
        let make = |name: &str, playing| Source {
            name: name.into(), owner: name.into(), info: Info { playing: Some(playing), ..Default::default() },
        };
        let pair = [make(":1.2", false), make(":1.4", true)];
        assert_eq!(select(&pair, "", false), Some(1));
        assert_eq!(select(&pair, ":1.4", true), Some(0));
        assert_eq!(select(&pair, ":1.2", false), Some(0));
        assert_eq!(select(&pair, ":1.6", false), Some(1));
        assert_eq!(select(&[], "", true), None);
    }
}
