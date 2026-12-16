//! Linux stub for the tray host model and view (rf-win::trayhost).

use std::fmt;
use std::sync::Arc;

use crate::tray_wire::notify::BalloonKind;
use crate::tray_wire::rect::RectPacking;
use crate::tray_wire::{IconKey, IconVersion, Point, Rect, WireGuid};

pub mod own_icons {
    use crate::tray_wire::WireGuid;

    /// The indicators of Windows that the dock may show as buttons of its own.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum SystemIcon {
        Volume,
        Network,
        Power,
    }

    /// Which of those buttons the dock shows right now.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct OwnButtons {
        pub volume: bool,
        pub network: bool,
        pub power: bool,
    }

    /// Windows Security's notification icon is put up by this program of Windows.
    pub const SECURITY_PROGRAM: &str = "SecurityHealthSystray.exe";

    impl OwnButtons {
        /// Whether the dock has a button for `icon`.
        pub fn shows(self, icon: SystemIcon) -> bool {
            match icon {
                SystemIcon::Volume => self.volume,
                SystemIcon::Network => self.network,
                SystemIcon::Power => self.power,
            }
        }
    }

    /// Whose icon it is, as far as the caller could find out.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Owner<'a> {
        /// The owner's program, by its full path.
        Path(&'a str),
        /// Only the file name could be had.
        Name(&'a str),
        /// Nothing is known.
        Unknown,
    }

    /// Whether the owner is Windows Security's tray program.
    pub fn is_security_program(owner: Owner<'_>, windows_dir: &str) -> bool {
        let named = |s: &str| s.replace('/', "\\").rsplit('\\').next().is_some_and(|f| f.trim().eq_ignore_ascii_case(SECURITY_PROGRAM));
        match owner {
            Owner::Path(p) => below_dir(p, windows_dir) && named(p),
            Owner::Name(n) => named(n),
            Owner::Unknown => false,
        }
    }

    /// The GUIDs Explorer's own parts use for the system indicators.
    pub fn system_guid(icon: SystemIcon) -> WireGuid {
        let last = match icon {
            SystemIcon::Volume => 0x73u32,
            SystemIcon::Network => 0x74,
            SystemIcon::Power => 0x75,
        };
        WireGuid::from_parts(0x7820_AE00 | last, 0x23E3, 0x4229, [0x82, 0xC1, 0xE4, 0x1C, 0xB6, 0x7D, 0x5B, 0x9C])
    }

    /// The indicator a GUID names, if it is one of the three.
    pub fn system_icon_of(guid: &WireGuid) -> Option<SystemIcon> {
        [SystemIcon::Volume, SystemIcon::Network, SystemIcon::Power].into_iter().find(|&i| system_guid(i) == *guid)
    }

    /// Whether `path` lies below `windows_dir` (`C:\Windows`).
    pub fn below_dir(path: &str, windows_dir: &str) -> bool {
        let norm = |s: &str| s.trim().replace('/', "\\").to_lowercase();
        let (p, d) = (norm(path), norm(windows_dir).trim_end_matches('\\').to_string());
        if d.is_empty() || p.split('\\').any(|part| part == "..") {
            return false;
        }
        p.strip_prefix(&d).is_some_and(|rest| rest.len() > 1 && rest.starts_with('\\'))
    }

    /// Whether the owner is part of Windows.
    pub fn is_windows_own(owner: Owner<'_>, windows_dir: &str) -> bool {
        match owner {
            Owner::Path(p) => below_dir(p, windows_dir),
            Owner::Name(n) => n.trim().eq_ignore_ascii_case("explorer.exe"),
            Owner::Unknown => false,
        }
    }

    /// The indicator `guid` duplicates, if it is a Windows-owned indicator whose button the dock shows.
    pub fn duplicate_of(owner: Owner<'_>, guid: Option<&WireGuid>, windows_dir: &str, buttons: OwnButtons) -> Option<SystemIcon> {
        let icon = system_icon_of(guid?)?;
        (buttons.shows(icon) && is_windows_own(owner, windows_dir)).then_some(icon)
    }

    /// Whether the owner's path is worth looking up for an icon with this GUID.
    pub fn needs_owner_check(guid: Option<&WireGuid>) -> bool {
        guid.is_some_and(|g| system_icon_of(g).is_some())
    }
}

pub const MAX_ICONS: usize = 256;
pub const MAX_ICON_PX: u32 = 64;
pub const MAX_TIP_CHARS: usize = 256;

/// An icon's number in this model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IconId(pub u64);

/// An icon's picture: `width` x `height` pixels, BGRA with straight alpha.
#[derive(Clone, PartialEq, Eq)]
pub struct IconBitmap {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl IconBitmap {
    /// `None` when the size is zero, beyond [`MAX_ICON_PX`], or does not match the data.
    pub fn new(width: u32, height: u32, bgra: Vec<u8>) -> Option<IconBitmap> {
        let ok = (1..=MAX_ICON_PX).contains(&width) && (1..=MAX_ICON_PX).contains(&height) && bgra.len() == (width * height * 4) as usize;
        ok.then_some(IconBitmap { width, height, bgra })
    }
}

impl fmt::Debug for IconBitmap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "IconBitmap({}x{})", self.width, self.height)
    }
}

/// What changed on an icon, as a bit set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changes(pub u8);

impl Changes {
    pub const IMAGE: u8 = 1;
    pub const TIP: u8 = 2;
    pub const STATE: u8 = 4;
    pub const VERSION: u8 = 8;
    pub const CALLBACK: u8 = 16;
    pub const OWNER: u8 = 32;

    pub fn has(self, bit: u8) -> bool {
        self.0 & bit != 0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// A balloon (`NIF_INFO`) as the sender asked for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Balloon {
    pub seq: u64,
    pub title: String,
    pub text: String,
    pub kind: BalloonKind,
    pub info_flags: u32,
    pub no_sound: bool,
    pub large_icon: bool,
    pub respect_quiet_time: bool,
    pub realtime: bool,
    pub user_icon: Option<Arc<IconBitmap>>,
    pub at_ms: u64,
}

/// One icon of the notification area.
#[derive(Clone, Debug)]
pub struct TrayIcon {
    pub id: IconId,
    pub key: IconKey,
    pub hwnd: u32,
    pub uid: u32,
    pub callback: Option<u32>,
    pub version: IconVersion,
    pub version_known: bool,
    pub tip: String,
    pub state: u32,
    pub image: Option<Arc<IconBitmap>>,
    pub owner_pid: u32,
    pub owner_exe: String,
    pub added_seq: u64,
    pub generation: u64,
    pub image_generation: u64,
    pub balloon: Option<Balloon>,
}

impl TrayIcon {
    pub fn hidden(&self) -> bool {
        self.state & 1 != 0
    }

    pub fn shared_icon(&self) -> bool {
        self.state & 2 != 0
    }

    pub fn hwnd_handle(&self) -> isize {
        crate::tray_wire::sign_extend_handle(self.hwnd)
    }

    pub fn stable_key(&self) -> StableKey {
        match self.key {
            IconKey::Guid(g) => StableKey::Guid(g),
            IconKey::Wnd { uid, .. } => StableKey::ExeUid { exe: self.owner_exe.to_ascii_lowercase(), uid },
        }
    }
}

/// How an icon is told apart in the user's own order file.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum StableKey {
    Guid(WireGuid),
    ExeUid { exe: String, uid: u32 },
}

/// Something the interface may want to hear about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayEvent {
    Added(IconId),
    Changed(IconId, Changes),
    Removed(IconId),
    Balloon(IconId),
}

/// A snapshot for the interface: cheap to clone (pictures are shared).
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub generation: u64,
    pub icons: Vec<TrayIcon>,
}

/// An icon's owner as a caller saw it: `(window handle, process id)`.
pub type OwnerRef = (isize, u32);

/// A click, hover or key on one of our pictures of an icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClickRequest {
    pub id: IconId,
    pub event: crate::tray_wire::click::HostEvent,
    pub cursor: Point,
    pub icon_top_left: Point,
    pub opts: crate::tray_wire::click::ClickOptions,
}

/// What a click did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClickOutcome {
    /// This many messages were sent.
    Sent(usize),
    /// No such icon (it was deleted meanwhile).
    UnknownIcon,
    /// The icon never gave a callback message: there is nothing to send.
    NoCallback,
    /// The owner is gone: the icon was dropped and nothing was sent.
    OwnerGone,
    /// The icon is there, but its owner is not the one the caller expected.
    OwnerChanged,
    /// A message could not be sent; `sent` went out before it.
    Failed { sent: usize },
}

/// Counts of what the host has seen and done.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub messages: u64,
    pub notify: u64,
    pub appbar: u64,
    pub service: u64,
    pub rect_queries: u64,
    pub rect_answered: u64,
    pub unknown_kind: u64,
    pub unparsed: u64,
    pub adds: u64,
    pub re_adds: u64,
    pub modifies: u64,
    pub modify_unknown: u64,
    pub adopted: u64,
    pub adopted_version_guessed: u64,
    pub first_add_refused: u64,
    pub deletes: u64,
    pub delete_unknown: u64,
    pub set_versions: u64,
    pub version_refused: u64,
    pub set_focus: u64,
    pub icons_full: u64,
    pub pixel_failures: u64,
    pub balloons: u64,
    pub dead_dropped: u64,
    pub forwarded: u64,
    pub forward_timed_out: u64,
    pub forward_target_gone: u64,
    pub no_target: u64,
    pub other_messages_passed_on: u64,
    pub handler_panics: u64,
    pub clicks_sent: u64,
    pub clicks_dropped: u64,
    pub explorer_refused: u64,
    pub local_registered: u64,
    pub local_sent_by_others: u64,
    pub raised: u64,
    pub appbar_own: u64,
    pub appbar_new_refused: u64,
}

impl Counts {
    /// One line for the log.
    pub fn summary(&self) -> String {
        let parts: Vec<String> = [
            ("messages", self.messages),
            ("notify", self.notify),
            ("appbar", self.appbar),
            ("service", self.service),
            ("rect_queries", self.rect_queries),
            ("rect_answered", self.rect_answered),
            ("unknown_kind", self.unknown_kind),
            ("unparsed", self.unparsed),
            ("adds", self.adds),
            ("re_adds", self.re_adds),
            ("modifies", self.modifies),
            ("modify_unknown", self.modify_unknown),
            ("adopted", self.adopted),
            ("adopted_version_guessed", self.adopted_version_guessed),
            ("first_add_refused", self.first_add_refused),
            ("deletes", self.deletes),
            ("delete_unknown", self.delete_unknown),
            ("set_versions", self.set_versions),
            ("version_refused", self.version_refused),
            ("set_focus", self.set_focus),
            ("icons_full", self.icons_full),
            ("pixel_failures", self.pixel_failures),
            ("balloons", self.balloons),
            ("dead_dropped", self.dead_dropped),
            ("forwarded", self.forwarded),
            ("forward_timed_out", self.forward_timed_out),
            ("forward_target_gone", self.forward_target_gone),
            ("no_target", self.no_target),
            ("other_messages_passed_on", self.other_messages_passed_on),
            ("handler_panics", self.handler_panics),
            ("clicks_sent", self.clicks_sent),
            ("clicks_dropped", self.clicks_dropped),
            ("explorer_refused", self.explorer_refused),
            ("local_registered", self.local_registered),
            ("local_sent_by_others", self.local_sent_by_others),
            ("raised", self.raised),
            ("appbar_own", self.appbar_own),
            ("appbar_new_refused", self.appbar_new_refused),
        ]
        .into_iter()
        .filter(|&(_, v)| v != 0)
        .map(|(name, v)| format!("{name} {v}"))
        .collect();
        if parts.is_empty() { "nothing yet".to_string() } else { parts.join(", ") }
    }
}

/// A host thread that stopped ticking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StallEvent {
    /// The beat has not moved for this many seconds (reported once per stall).
    Stalled { secs: u64 },
    /// The beat moves again after a reported stall that lasted this many seconds.
    Recovered { secs: u64 },
}

/// Notices a host thread that has stopped ticking.
pub struct StallWatch {
    limit_secs: u64,
    last_beat: Option<u64>,
    last_change_at: u64,
    reported: bool,
}

impl StallWatch {
    pub fn new(limit_secs: u64) -> StallWatch {
        StallWatch { limit_secs, last_beat: None, last_change_at: 0, reported: false }
    }

    /// `beat` is the counter now, `now_secs` any clock that only goes forward.
    pub fn observe(&mut self, beat: u64, now_secs: u64) -> Option<StallEvent> {
        if self.last_beat != Some(beat) {
            let still = now_secs.saturating_sub(self.last_change_at);
            self.last_beat = Some(beat);
            self.last_change_at = now_secs;
            return if std::mem::take(&mut self.reported) { Some(StallEvent::Recovered { secs: still }) } else { None };
        }
        let still = now_secs.saturating_sub(self.last_change_at);
        if still >= self.limit_secs && !self.reported {
            self.reported = true;
            return Some(StallEvent::Stalled { secs: still });
        }
        None
    }
}

/// A cheap, cloneable view of the tray host's model.
#[derive(Clone)]
pub struct TrayView {
    log_only: bool,
}

impl TrayView {
    /// LOG-ONLY mode: the host keeps counts only; there is no model to read and nothing to click.
    pub fn log_only(&self) -> bool {
        self.log_only
    }

    /// The model's generation.
    pub fn generation(&self) -> u64 {
        0
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot::default()
    }

    /// The snapshot if the model changed since `last`, else `None`.
    pub fn snapshot_if_changed(&self, _last: u64) -> Option<Snapshot> {
        None
    }

    /// How many times the host thread has ticked (every 250 ms).
    pub fn heartbeat(&self) -> u64 {
        0
    }

    pub fn counts(&self) -> Counts {
        Counts::default()
    }

    /// Icons in the model (in log-only mode: icons seen).
    pub fn icon_count(&self) -> usize {
        0
    }

    /// Tells the host where each icon is on the screen now.
    pub fn set_icon_rects(&self, _rects: &[(IconId, Rect)]) {}

    pub fn set_fallback_rect(&self, _rect: Option<Rect>) {}

    /// A click, hover or key on one of our pictures.
    pub fn click(&self, _req: &ClickRequest) -> ClickOutcome {
        ClickOutcome::UnknownIcon
    }

    /// [`TrayView::click`] on a picture drawn when the icon had owner `expect`.
    pub fn click_expecting(&self, _req: &ClickRequest, _expect: OwnerRef) -> ClickOutcome {
        ClickOutcome::UnknownIcon
    }

    /// Drops the icons whose owner windows are gone.
    pub fn sweep(&self) -> usize {
        0
    }
}

/// The tray host's configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayHostConfig {
    /// Log-only: the window exists and everything is passed on, but pictures are not read.
    pub log_only: bool,
    /// How `Shell_NotifyIconGetRect` is answered.
    pub rect_packing: Option<RectPacking>,
    /// Ask programs to add their icons again when the host starts.
    pub broadcast_on_start: bool,
    /// Make the window visible instead of hidden.
    pub visible: bool,
}

impl Default for TrayHostConfig {
    fn default() -> Self {
        TrayHostConfig { log_only: false, rect_packing: None, broadcast_on_start: true, visible: false }
    }
}

/// The tray host as the shell host process uses it.
pub struct TrayHost {
    view: TrayView,
    events: crossbeam_channel::Receiver<TrayEvent>,
    _tx: crossbeam_channel::Sender<TrayEvent>,
}

impl TrayHost {
    /// Creates the window of class `Shell_TrayWnd` and starts passing messages on.
    pub fn start(cfg: TrayHostConfig) -> Result<TrayHost, String> {
        let (tx, rx) = crossbeam_channel::unbounded::<TrayEvent>();
        Ok(TrayHost { view: TrayView { log_only: cfg.log_only }, events: rx, _tx: tx })
    }

    pub fn view(&self) -> TrayView {
        self.view.clone()
    }

    /// The event hints.
    pub fn events(&self) -> &crossbeam_channel::Receiver<TrayEvent> {
        &self.events
    }

    /// Destroys the window FIRST, then asks programs to add their icons again. Safe to call twice.
    pub fn stop(&mut self) {}
}

impl Drop for TrayHost {
    fn drop(&mut self) {
        self.stop();
    }
}
