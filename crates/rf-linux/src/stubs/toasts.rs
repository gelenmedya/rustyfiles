//! Linux stub for the notification-list module (rf-win::toasts).

use std::fmt;
use std::time::{Duration, Instant};

/// How often the open panel reads the list again.
pub const POLL_EVERY: Duration = Duration::from_secs(2);

/// The page of Windows' settings where the user allows notification access.
pub const PRIVACY_PAGE: &str = "ms-settings:privacy-notifications";

/// The longest title and body kept (characters).
pub const MAX_TITLE: usize = 160;
pub const MAX_BODY: usize = 600;

/// One notification as the panel draws it.
#[derive(Clone, PartialEq, Eq)]
pub struct Toast {
    pub id: u32,
    pub app_id: String,
    pub app: String,
    pub title: String,
    pub body: String,
    pub created: i64,
}

impl fmt::Debug for Toast {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Toast #{} (title {} chars, body {} chars)", self.id, self.title.chars().count(), self.body.chars().count())
    }
}

/// What Windows reports about the user's choice for notification access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawAccess {
    Allowed,
    Denied,
    Unspecified,
    Failed,
}

/// What the panel does about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Granted,
    Denied,
    NotAsked,
    Unavailable,
}

/// The decision.
pub fn access_of(raw: RawAccess) -> Access {
    match raw {
        RawAccess::Allowed => Access::Granted,
        RawAccess::Denied => Access::Denied,
        RawAccess::Unspecified => Access::NotAsked,
        RawAccess::Failed => Access::Unavailable,
    }
}

impl Access {
    pub fn may_read(self) -> bool {
        self == Access::Granted
    }
}

/// Whether the bell wears its dot: access is there and the list is not empty.
pub fn dot_visible(access: Access, count: usize) -> bool {
    access.may_read() && count > 0
}

/// A made-up state for trying the panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fake {
    Many,
    Arriving,
    Empty,
    Denied,
    NotAsked,
}

pub fn parse_fake(v: &str) -> Option<Fake> {
    match v.trim().to_ascii_lowercase().as_str() {
        "many" => Some(Fake::Many),
        "arriving" => Some(Fake::Arriving),
        "empty" => Some(Fake::Empty),
        "denied" => Some(Fake::Denied),
        "notasked" => Some(Fake::NotAsked),
        _ => None,
    }
}

pub fn fake_from_env() -> Option<Fake> {
    std::env::var("RUSTYFILES_TOASTS_FAKE").ok().and_then(|v| parse_fake(&v))
}

/// The variable that turns the x and "clear all" OFF in the real mode.
pub const REMOVE_ENV: &str = "RUSTYFILES_TOASTS_REMOVE";

/// Whether removing is offered at all.
pub fn removal_enabled(fake: Option<Fake>, env: Option<&str>) -> bool {
    match fake {
        Some(Fake::Many | Fake::Arriving) => true,
        Some(_) => false,
        None => !env.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no" | "off")),
    }
}

/// The invented list.
pub fn fake_toasts(_now: i64) -> Vec<Toast> {
    Vec::new()
}

/// What a poll found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub access: Access,
    pub toasts: Vec<Toast>,
    pub remove_refused: bool,
}

impl Snapshot {
    pub fn empty(access: Access) -> Snapshot {
        Snapshot { access, toasts: Vec::new(), remove_refused: false }
    }

    pub fn removal_offered(&self) -> bool {
        self.access.may_read() && !self.toasts.is_empty() && !self.remove_refused
    }
}

/// The notifications of one program, newest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub app_id: String,
    pub app: String,
    pub items: Vec<usize>,
}

fn group_key(t: &Toast) -> String {
    if t.app_id.trim().is_empty() { t.app.trim().to_lowercase() } else { t.app_id.trim().to_lowercase() }
}

fn newest_first(a: &Toast, b: &Toast) -> std::cmp::Ordering {
    b.created.cmp(&a.created).then(b.id.cmp(&a.id))
}

/// Groups by program: inside a group the newest first, and the group of the newest notification first.
pub fn group(toasts: &[Toast]) -> Vec<Group> {
    let mut order: Vec<usize> = (0..toasts.len()).collect();
    order.sort_by(|&a, &b| newest_first(&toasts[a], &toasts[b]));
    let mut groups: Vec<(String, Group)> = Vec::new();
    for i in order {
        let key = group_key(&toasts[i]);
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, g)) => g.items.push(i),
            None => groups.push((key, Group { app_id: toasts[i].app_id.clone(), app: toasts[i].app.clone(), items: vec![i] })),
        }
    }
    groups.into_iter().map(|(_, g)| g).collect()
}

/// The ids in the order they are drawn (group after group).
pub fn draw_order(toasts: &[Toast], groups: &[Group]) -> Vec<u32> {
    groups.iter().flat_map(|g| g.items.iter().map(|&i| toasts[i].id)).collect()
}

/// A text cut to what the panel shows.
pub fn clamp_text(text: &str, max_lines: usize, max_chars: usize) -> String {
    let mut out = String::new();
    let mut cut = false;
    for (lines, line) in text.split(['\n', '\r']).map(str::trim).filter(|l| !l.is_empty()).enumerate() {
        if lines == max_lines {
            cut = true;
            break;
        }
        if lines > 0 {
            out.push('\n');
        }
        let room = max_chars.saturating_sub(out.chars().count());
        let n = line.chars().count();
        if n > room {
            out.extend(line.chars().take(room.saturating_sub(1)));
            cut = true;
            break;
        }
        out.push_str(line);
    }
    if cut {
        let trimmed = out.trim_end().trim_end_matches('…').len();
        out.truncate(trimmed);
        if !out.is_empty() {
            out.push('…');
        }
    }
    out
}

/// The body as the panel shows it: three lines.
pub fn body_lines(body: &str) -> String {
    clamp_text(body, 3, 240)
}

/// How long ago, as the panel says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ago {
    Now,
    Minutes(u32),
    Hours(u32),
    Yesterday,
    Date,
}

/// `age_secs` is now minus the notification's time.
pub fn ago(age_secs: i64, today: i64, then: i64) -> Ago {
    if age_secs < 60 {
        Ago::Now
    } else if age_secs < 3_600 {
        Ago::Minutes((age_secs / 60) as u32)
    } else if age_secs < 86_400 {
        Ago::Hours((age_secs / 3_600) as u32)
    } else if today - then == 1 {
        Ago::Yesterday
    } else {
        Ago::Date
    }
}

/// The age of a notification, or `None` when Windows gave it no time (`created` is 0).
pub fn age_of(created: i64, now: i64, today: i64, then: impl FnOnce() -> i64) -> Option<Ago> {
    (created > 0).then(|| ago(now - created, today, then()))
}

/// One turn of the reader, after Windows was asked.
pub fn take_turn<'a>(read: Option<Snapshot>, removal: &mut RemoveWatch, refused: bool, removal_on: bool, last: &'a mut Option<Snapshot>) -> Option<&'a Snapshot> {
    let mut snap = read?;
    removal.polled(&snap.toasts.iter().map(|t| t.id).collect::<Vec<_>>());
    snap.remove_refused = refused || !removal_on || !removal.offer();
    if last.as_ref() == Some(&snap) {
        return None;
    }
    *last = Some(snap);
    last.as_ref()
}

/// What differs between two polls.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Diff {
    pub added: Vec<u32>,
    pub removed: Vec<u32>,
    pub changed: Vec<u32>,
}

impl Diff {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }
}

/// Compares two lists by id.
pub fn diff(old: &[Toast], new: &[Toast]) -> Diff {
    let mut d = Diff::default();
    for n in new {
        match old.iter().find(|o| o.id == n.id) {
            None => d.added.push(n.id),
            Some(o) if o != n => d.changed.push(n.id),
            Some(_) => {}
        }
    }
    d.removed = old.iter().filter(|o| !new.iter().any(|n| n.id == o.id)).map(|o| o.id).collect();
    d
}

/// Where the keyboard cursor is after the list changed.
pub fn keep_cursor(old_order: &[u32], cursor: Option<u32>, new_order: &[u32]) -> Option<u32> {
    let c = cursor?;
    if new_order.contains(&c) {
        return Some(c);
    }
    let at = old_order.iter().position(|&i| i == c)?;
    old_order[at + 1..].iter().chain(old_order[..at].iter().rev()).copied().find(|i| new_order.contains(i)).or_else(|| new_order.first().copied())
}

/// Notices a remove call that does nothing.
#[derive(Clone, Debug, Default)]
pub struct RemoveWatch {
    asked: Vec<(u32, u8)>,
    works: bool,
    ignored: bool,
}

impl RemoveWatch {
    pub const LOOKS: u8 = 2;

    pub fn asked(&mut self, _ids: impl IntoIterator<Item = u32>) {}

    pub fn polled(&mut self, _listed: &[u32]) {}

    pub fn offer(&self) -> bool {
        !self.ignored
    }

    pub fn pending(&self) -> bool {
        !self.asked.is_empty()
    }
}

/// The shortest time between two reads for the dot.
pub const HINT_MIN_GAP: Duration = Duration::from_secs(3);
pub const HINT_SETTLE: Duration = Duration::from_millis(800);
pub const HINT_BURST_CAP: Duration = Duration::from_secs(3);
pub const HINT_MAX_GAP: Duration = Duration::from_secs(60);
pub const HINT_ECHO_BASE: Duration = Duration::from_secs(2);
pub const HINT_ECHO_MAX: Duration = Duration::from_secs(30);
pub const HINT_LOOP_STOP: u32 = 6;

/// What [`HintTimer::read_done`] noticed about the folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HintNotice {
    None,
    SelfWriteEchoIgnored,
    SlowedDown,
    Stopped,
}

/// How the open notification panel's reader waits between readings when no user action arrived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelWait {
    Poll(Duration),
    Until(Option<Instant>),
}

/// Decides how the open panel's reader waits between readings.
pub fn panel_wait(_fake: bool, _removal_pending: bool, _access: Option<Access>, _hinted: bool, _self_writes: bool, due: Option<Instant>, poll: Duration) -> PanelWait {
    PanelWait::Until(due.or(Some(Instant::now() + poll)))
}

/// When the read of a burst of changes is made.
pub fn read_at(_last_read: Option<Instant>, first_hint: Instant, new_hint: Instant) -> Instant {
    new_hint
}

/// What the dot's worker has been told and when it should read.
#[derive(Clone, Copy, Debug, Default)]
pub struct HintTimer;

impl HintTimer {
    pub fn hint(&mut self, _now: Instant) {}

    pub fn panel_told(&mut self, _now: Instant, _has_items: bool) {}

    pub fn set_paused(&mut self, _paused: bool, _now: Instant) {}

    pub fn due(&self, _last_read: Option<Instant>) -> Option<Instant> {
        None
    }

    pub fn gap(&self) -> Duration {
        HINT_MIN_GAP
    }

    pub fn echo_window(&self) -> Duration {
        HINT_ECHO_BASE
    }

    pub fn self_writes(&self) -> bool {
        false
    }

    pub fn read_done(&mut self, _changed: bool, _finished: Instant, _wrote_self: bool) -> HintNotice {
        HintNotice::None
    }
}

/// 1601-01-01 to 1970-01-01, seconds.
const EPOCH_GAP_SECS: i64 = 11_644_473_600;

/// Seconds since 1970 from a Windows tick count (100 ns since 1601).
pub fn unix_from_ticks(ticks: i64) -> i64 {
    ticks.div_euclid(10_000_000) - EPOCH_GAP_SECS
}

/// Now, seconds since 1970 (UTC).
pub fn now_unix() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// The local date and time of a moment.
pub fn local_clock(_unix: i64) -> Option<crate::dock::clock::ClockTime> {
    None
}

/// The local calendar day of a moment, as a day count (for [`ago`]). 0 when the moment cannot be converted.
pub fn local_day(_unix: i64) -> i64 {
    0
}

/// The bell's dot while the panel is closed.
pub mod hint {
    use std::path::PathBuf;

    use super::Access;

    /// What the dot knows.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct DotCount {
        pub access: Access,
        pub count: usize,
    }

    /// The folder Windows keeps the notification database in.
    pub fn notifications_dir() -> Option<PathBuf> {
        None
    }

    /// The dot's worker. Dropping it ends the thread and the folder watch.
    pub struct Dot {
        _private: (),
    }

    impl Dot {
        /// Whether the folder is being watched.
        pub fn hinted(&self) -> bool {
            false
        }

        /// The panel opened (true) or went away (false).
        pub fn pause(&self, _paused: bool) {}

        /// The panel reported what it saw.
        pub fn set(&self, _c: DotCount) {}
    }

    /// Starts the worker.
    pub fn start(_callback: impl Fn(DotCount) + Send + 'static) -> Dot {
        Dot { _private: () }
    }
}

/// The open panel's reader for the notification list.
pub mod listener {
    use std::time::Duration;

    use super::{Access, Snapshot};

    /// The open panel's reader. Dropping it ends the thread and the folder watch.
    pub struct Watch {
        _private: (),
    }

    impl Watch {
        /// The user clicked the small x of one notification.
        pub fn remove(&self, _id: u32) {}

        /// The user clicked "clear all".
        pub fn clear(&self) {}

        /// Read now, without waiting for the next turn.
        pub fn refresh(&self) {}
    }

    /// Starts reading. `callback` runs on the reader's thread.
    pub fn watch(_poll: Duration, _callback: impl Fn(&Snapshot) + Send + 'static) -> Watch {
        Watch { _private: () }
    }

    /// The number of notifications in the list, read once on the calling thread.
    pub fn count_now() -> Option<(Access, usize)> {
        Some((Access::Unavailable, 0))
    }
}

/// Muting the notification banners ("Do not disturb").
pub mod mute {
    use std::sync::atomic::{AtomicBool, Ordering};

    static ENABLED: AtomicBool = AtomicBool::new(true);

    /// Whether the banners show ("Do not disturb" off).
    pub fn banners_enabled() -> bool {
        ENABLED.load(Ordering::Relaxed)
    }

    /// Turns the banners on (`true`) or off (`false`). Returns whether they are as asked afterwards.
    pub fn set_banners_enabled(on: bool) -> bool {
        ENABLED.store(on, Ordering::Relaxed);
        banners_enabled() == on
    }
}
