//! GPUI supplies Wayland outputs. For X11 and XWayland, track the RandR
//! monitors that share a single GPUI screen and their physical coordinates.

use std::sync::{Arc, Mutex, Weak};

use super::layout::{DockEdge, Rect, placement_area_on_edge};
use crate::shellhost::ShellMode;

/// The island's pure placement helpers are also reachable through `system` for callers that look at the screen layer here.
pub use super::island::{Struts, bottom_strut_height, layer_shell_anchor, layer_shell_margins};

/// The primary monitor as the dock sees it, device px.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonitorInfo {
    pub handle: isize,
    pub rect: Rect,
    pub work: Rect,
    pub dpi: u32,
}

impl MonitorInfo {
    pub fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }
}

static DISPLAYS: Mutex<Vec<super::monitors::Display>> = Mutex::new(Vec::new());
static WAYLAND_LAYOUT: Mutex<Vec<(String, Rect)>> = Mutex::new(Vec::new());

// The same coordinate space as KWin's frameGeometry or Sway's tree, including outputs
// with a different scale from their neighbour (#4875).
pub(crate) fn set_wayland_layout(layout: Vec<(String, Rect)>) {
    let mut last = WAYLAND_LAYOUT.lock().unwrap_or_else(|p| p.into_inner());
    if *last == layout { return; }
    *last = layout;
    drop(last);
    notify(SystemEvent::LayoutChanged);
}

pub fn wayland_bounds(name: &str) -> Option<Rect> {
    WAYLAND_LAYOUT.lock().unwrap_or_else(|p| p.into_inner()).iter().find(|(n, _)| n == name).map(|(_, r)| *r)
}

pub(crate) fn has_wayland_layout() -> bool {
    !WAYLAND_LAYOUT.lock().unwrap_or_else(|p| p.into_inner()).is_empty()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Screen {
    root: Rect,
    work: Rect,
    monitors: Vec<super::monitors::Display>,
}

static X11_SCREEN: Mutex<Option<Screen>> = Mutex::new(None);
static INITIAL_SCREEN: std::sync::OnceLock<Screen> = std::sync::OnceLock::new();

/// Read RandR and the desktop's work area before opening any dock windows or
/// starting the UI. Our own strut must not shrink the next placement a second time.
pub fn prepare_x11() {
    if let Some(screen) = x11_screen() {
        super::x11_shape::prepare();
        let _ = INITIAL_SCREEN.set(screen.clone());
        *X11_SCREEN.lock().unwrap_or_else(|p| p.into_inner()) = Some(screen);
        // Intern these before the UI thread sends the first reservation.
        for name in ["_NET_WM_STRUT", "_NET_WM_STRUT_PARTIAL"] {
            let _ = super::x11::atom(name);
        }
    }
}

// GPUI gives the X screen in logical pixels. X11 ConfigureWindow, pointer
// positions and struts all use physical pixels, including under XWayland.
fn screen_dpi(screen: Rect, logical: Rect) -> u32 {
    if logical.width() <= 0 || screen.width() <= 0 {
        return 96;
    }
    (96. * screen.width() as f32 / logical.width() as f32).round().max(1.) as u32
}

// Some compositors report (0, 0) for every wl_output. The layer surfaces
// are positioned relative to their own output, but the shared dock layout
// needs disjoint spaces for hits, coverage and fullscreen checks (#4875).
fn separate_outputs(list: &mut [super::monitors::Display]) {
    let mut end = list.iter().map(|m| m.info.rect.right).max().unwrap_or(0);
    for i in 1..list.len() {
        let (prev, tail) = list.split_at_mut(i);
        let m = &mut tail[0];
        let r = m.info.rect;
        if !m.name.starts_with("wayland-") || !prev.iter().any(|p| (p.info.rect.left, p.info.rect.top) == (r.left, r.top)) {
            continue;
        }
        let dx = end - r.left;
        m.info.rect.left += dx;
        m.info.rect.right += dx;
        m.info.work.left += dx;
        m.info.work.right += dx;
        end = m.info.rect.right;
    }
}

pub fn set_displays(mut list: Vec<super::monitors::Display>) {
    if let Some(initial) = INITIAL_SCREEN.get()
        && let Some(screen) = X11_SCREEN.lock().unwrap_or_else(|p| p.into_inner()).as_ref()
        && let Some(display) = list.iter().find(|d| d.primary).or_else(|| list.first())
    {
        // GPUI's X11 display bounds are from the connection setup. A newly
        // connected monitor widens the root, not the scale of the GPUI windows.
        let dpi = screen_dpi(initial.root, display.info.rect);
        list = screen.monitors.clone();
        for d in &mut list {
            d.info.dpi = dpi;
        }
    }
    super::monitors::order(&mut list);
    separate_outputs(&mut list);
    *DISPLAYS.lock().unwrap_or_else(|p| p.into_inner()) = list;
}

pub(crate) fn x11_bounds() -> Option<Rect> {
    X11_SCREEN.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|s| s.root)
}

pub(crate) fn cached_displays() -> Vec<super::monitors::Display> {
    DISPLAYS.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

/// Read the X screen and active RandR monitors. Fall back to the root window
/// where the X server cannot enumerate individual outputs.
fn x11_screen() -> Option<Screen> {
    use x11rb::connection::Connection;
    if crate::tasklist::wayland_session() || std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
        return None;
    }
    let (conn, screen_num) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots.get(screen_num)?.root;
    read_screen(&conn, root, None)
}

fn resize_work(root: Rect, work: Rect, now: Rect) -> Rect {
    let resized = Rect::new(work.left, work.top, now.right - (root.right - work.right), now.bottom - (root.bottom - work.bottom));
    if resized.width() > 0 && resized.height() > 0 { resized } else { now }
}

fn read_screen(conn: &x11rb::rust_connection::RustConnection, root: u32, initial: Option<&Screen>) -> Option<Screen> {
    use super::monitors::Display;
    use x11rb::protocol::randr::ConnectionExt as _;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};
    let work_hint = || -> Option<Rect> {
        let atom = x11rb::protocol::xproto::intern_atom(conn, true, b"_NET_WORKAREA").ok()?.reply().ok()?.atom;
        let reply = x11rb::protocol::xproto::get_property(conn, false, root, atom, AtomEnum::CARDINAL, 0, 4).ok()?.reply().ok()?;
        let mut values = reply.value32()?;
        let (x, y, w, h) = (values.next()? as i32, values.next()? as i32, values.next()? as i32, values.next()? as i32);
        (w > 0 && h > 0).then(|| Rect::from_xywh(x, y, w, h))
    };
    let geom = conn.get_geometry(root).ok()?.reply().ok()?;
    let screen = Rect::new(0, 0, geom.width as i32, geom.height as i32);
    if screen.width() <= 0 || screen.height() <= 0 {
        return None;
    }
    // The current work area includes our own struts. Carry over only the
    // desktop insets observed before the first dock opened (#4875).
    let work = match initial {
        Some(old) => resize_work(old.root, old.work, screen),
        None => work_hint().unwrap_or(screen),
    };
    let work_for = |rect: Rect| -> Rect {
        let (left, top) = (work.left.max(rect.left), work.top.max(rect.top));
        let (right, bottom) = (work.right.min(rect.right), work.bottom.min(rect.bottom));
        if right > left && bottom > top { Rect::new(left, top, right, bottom) } else { rect }
    };
    let mut monitors = Vec::new();
    if let Ok(cookie) = conn.randr_get_monitors(root, true) && let Ok(reply) = cookie.reply() {
        for m in reply.monitors.into_iter().filter(|m| m.width > 0 && m.height > 0) {
            let rect = Rect::from_xywh(m.x as i32, m.y as i32, m.width as i32, m.height as i32);
            let info = MonitorInfo { handle: m.name as isize, rect, work: work_for(rect), dpi: 96 };
            monitors.push(Display { name: format!("x11-{}", m.name), info, primary: m.primary });
        }
    }
    if monitors.is_empty() {
        let info = MonitorInfo { handle: root as isize, rect: screen, work: work_for(screen), dpi: 96 };
        monitors.push(Display { name: format!("x11-{root}"), info, primary: true });
    } else if !monitors.iter().any(|d| d.primary) {
        monitors[0].primary = true;
    }
    Some(Screen { root: screen, work, monitors })
}

/// The primary monitor now, from the display list the app reported, or from X11 when nothing was reported yet.
pub fn primary_monitor() -> Option<MonitorInfo> {
    let displays = DISPLAYS.lock().unwrap_or_else(|p| p.into_inner()).clone();
    if let Some(d) = displays.iter().find(|d| d.primary) {
        return Some(d.info);
    }
    if !displays.is_empty() { return None }
    x11_screen()?.monitors.into_iter().find(|d| d.primary).map(|d| d.info)
}

/// What changed on the system, for the dock to react to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemEvent {
    /// XWayland can miss the last leave when the pointer moves to a native surface.
    PointerLeft,
    /// GNOME's background doesn't own a window that can take X11 focus.
    DesktopPressed,
    LayoutChanged,
    ThemeChanged,
    Fullscreen(bool),
    FullscreenHint,
    TimeChanged,
    ShellChanged(ShellMode),
    DisplayWake,
    /// A window moved to another monitor or desktop.
    WindowChangedMonitor,
}

/// The primary dock's requested band. X11 struts are sent with the secondary
/// monitors' bands, while Wayland applies exclusive zones to layer surfaces.
#[derive(Clone, Copy, Debug)]
struct Reservation {
    want: Option<i32>,
    edge: DockEdge,
}

impl Default for Reservation {
    fn default() -> Self {
        Reservation { want: None, edge: DockEdge::Bottom }
    }
}

static RESERVATION: Mutex<Reservation> = Mutex::new(Reservation { want: None, edge: DockEdge::Bottom });

/// The band the islands should ask the window system to keep free: its thickness in device px and its edge.
pub(crate) fn reserved() -> (Option<i32>, DockEdge) {
    let r = *RESERVATION.lock().unwrap_or_else(|p| p.into_inner());
    (r.want, r.edge)
}

type Listener = dyn Fn(SystemEvent) + Send + Sync;
static EVENTS: Mutex<Option<Weak<Listener>>> = Mutex::new(None);

pub(crate) fn notify(event: SystemEvent) {
    let send = EVENTS.lock().unwrap_or_else(|p| p.into_inner()).as_ref().and_then(Weak::upgrade);
    if let Some(send) = send { send(event) }
}

/// Physical output changes send RandR events. Logical monitors created with
/// SetMonitor can change silently, so also check them on a slower interval.
fn watch_x11(listener: Weak<Listener>, initial: &'static Screen) {
    use std::time::{Duration, Instant};
    use x11rb::connection::Connection;
    use x11rb::protocol::randr::{ConnectionExt as _, NotifyMask};

    let Ok((conn, screen_num)) = x11rb::connect(None) else { return };
    let Some(root) = conn.setup().roots.get(screen_num).map(|s| s.root) else { return };
    let mask = NotifyMask::SCREEN_CHANGE | NotifyMask::CRTC_CHANGE | NotifyMask::OUTPUT_CHANGE | NotifyMask::RESOURCE_CHANGE;
    let _ = conn.randr_select_input(root, mask);
    let mut next = Instant::now();
    while listener.strong_count() > 0 {
        let mut changed = false;
        loop {
            match conn.poll_for_event() {
                Ok(Some(_)) => changed = true,
                Ok(None) => break,
                Err(_) => return,
            }
        }
        if changed || Instant::now() >= next {
            let Some(screen) = read_screen(&conn, root, Some(initial)) else { return };
            let Some(send) = listener.upgrade() else { return };
            let mut cached = X11_SCREEN.lock().unwrap_or_else(|p| p.into_inner());
            if cached.as_ref() != Some(&screen) {
                *cached = Some(screen);
                drop(cached);
                send(SystemEvent::LayoutChanged);
            }
            next = Instant::now() + Duration::from_secs(4);
        }
        std::thread::park_timeout(Duration::from_millis(400));
    }
}

/// Keep the app's event channel alive only while it has a dock.
pub struct DockSystem {
    _listener: Arc<Listener>,
}

impl DockSystem {
    pub fn start(on_event: impl Fn(SystemEvent) + Send + Sync + 'static) -> anyhow::Result<DockSystem> {
        let listener: Arc<Listener> = Arc::new(on_event);
        *EVENTS.lock().unwrap_or_else(|p| p.into_inner()) = Some(Arc::downgrade(&listener));
        if let Some(initial) = INITIAL_SCREEN.get() {
            let weak = Arc::downgrade(&listener);
            if let Err(e) = std::thread::Builder::new().name("rf-dock-randr".into()).spawn(move || watch_x11(weak, initial)) {
                log::warn!("dock: cannot watch RandR monitors: {e}");
            }
        }
        Ok(DockSystem { _listener: listener })
    }

    /// Keeps `thickness_px` free above the bottom edge (X11 struts; Wayland exclusive zones come with the compositor work).
    pub fn reserve(&self, thickness_px: i32) {
        self.reserve_on(Some(thickness_px), DockEdge::Bottom);
    }

    /// Keeps the selected edge free, or records that no band is wanted.
    pub fn reserve_on(&self, thickness_px: Option<i32>, edge: DockEdge) {
        let mut shared = RESERVATION.lock().unwrap_or_else(|p| p.into_inner());
        shared.want = thickness_px.map(|t| t.max(1));
        shared.edge = edge;
    }

    /// Gives the band back.
    pub fn release(&self) {
        RESERVATION.lock().unwrap_or_else(|p| p.into_inner()).want = None;
    }

    /// The band the system granted: none until the window system confirms one.
    pub fn band(&self) -> Option<Rect> {
        None
    }

    /// The primary monitor's work area as the islands are placed in.
    pub fn placement_area(&self) -> Option<(MonitorInfo, Rect)> {
        let m = primary_monitor()?;
        let edge = RESERVATION.lock().unwrap_or_else(|p| p.into_inner()).edge;
        Some((m, placement_area_on_edge(m.work, None, m.rect, edge)))
    }

    pub fn fullscreen(&self) -> bool {
        super::fullscreen::on_primary()
    }
}

pub fn set_own_band(_band: Option<Rect>) {}
pub fn watch_all_monitors(_on: bool) {}
pub fn check_fullscreen_now() {
    notify(SystemEvent::Fullscreen(super::fullscreen::on_primary()));
}
pub fn take_edge(_band: Rect) {}
pub fn give_back_edge() {}
pub fn appbar_held() -> bool {
    false
}
pub fn set_other_bands(_bands: Vec<(String, i32)>) {}

/// Kept for parity with the Windows `system` module; no-op on Linux.
pub(super) fn aware_thread() {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dock::layout::Rect;

    #[test]
    fn x11_dpi_uses_the_whole_logical_screen_even_with_multiple_monitors() {
        let rect = |w, h| Rect::new(0, 0, w, h);
        assert_eq!(screen_dpi(rect(1500, 900), rect(819, 491)), 176);
        assert_eq!(screen_dpi(rect(3840, 1080), rect(2560, 720)), 144);
        assert_eq!(screen_dpi(rect(1920, 1080), rect(1920, 1080)), 96);
        assert_eq!(screen_dpi(rect(1920, 1080), rect(0, 0)), 96);
    }

    fn reported() -> Vec<(String, Rect, Rect, bool)> {
        vec![
            ("HDMI-2".into(), Rect::new(1920, 0, 3840, 1080), Rect::new(1920, 0, 3840, 1040), false),
            ("eDP-1".into(), Rect::new(0, 0, 1920, 1080), Rect::new(0, 0, 1920, 1040), true),
        ]
    }

    #[test]
    fn identical_wayland_origins_leave_each_layer_its_own_work_area() {
        let display = |handle| super::super::monitors::Display {
            name: format!("wayland-{handle}"), primary: handle == 1,
            info: MonitorInfo { handle, dpi: 96, rect: Rect::new(0, 0, 1600, 900), work: Rect::new(10, 0, 1600, 860) },
        };
        let mut list = [display(1), display(2), display(3)];
        separate_outputs(&mut list);
        assert_eq!(list[0].info.rect, Rect::new(0, 0, 1600, 900));
        assert_eq!(list[1].info.work, Rect::new(1610, 0, 3200, 860));
        assert_eq!(list[2].info.rect, Rect::new(3200, 0, 4800, 900));
    }

    #[test]
    fn changing_the_root_preserves_the_desktop_insets_only() {
        let root = Rect::new(0, 0, 1600, 900);
        let work = Rect::new(0, 32, 1600, 876);
        let larger = Rect::new(0, 0, 3520, 1080);
        assert_eq!(resize_work(root, work, larger), Rect::new(0, 32, 3520, 1056));
        assert_eq!(resize_work(root, root, larger), larger);
        let small = Rect::new(0, 0, 100, 50);
        assert_eq!(resize_work(root, work, small), small);
    }

    #[test]
    fn the_primary_monitor_and_placement_area_come_from_the_reported_displays() {
        super::super::monitors::set_displays(reported());
        let m = primary_monitor().expect("the reported primary monitor");
        assert_eq!(m.rect, Rect::new(0, 0, 1920, 1080));
        assert_eq!(m.work, Rect::new(0, 0, 1920, 1040));
        assert_eq!(m.scale(), 1.0);
        let system = DockSystem::start(|_| {}).unwrap();
        let (area_monitor, area) = system.placement_area().expect("the primary monitor's area");
        assert_eq!(area_monitor, m);
        assert_eq!(area, m.work, "the whole work area is used as it is");
        assert_eq!(system.band(), None);
        assert!(!system.fullscreen());
    }

    #[test]
    fn the_stage_one_system_surface_is_safe_and_never_reports_a_band() {
        let system = DockSystem::start(|_| {}).unwrap();
        system.reserve(80);
        system.reserve_on(Some(80), DockEdge::Bottom);
        system.reserve_on(None, DockEdge::Bottom);
        system.release();
        assert_eq!(system.band(), None);
        watch_all_monitors(true);
        watch_all_monitors(false);
        check_fullscreen_now();
        set_own_band(None);
        take_edge(Rect::new(0, 1000, 1920, 1080));
        give_back_edge();
        set_other_bands(vec![("HDMI-2".into(), 80)]);
        set_other_bands(Vec::new());
        assert!(!appbar_held());
    }
}
