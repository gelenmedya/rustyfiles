//! Where a Linux dock panel opens and how it animates.

use super::layout::{DockEdge, Rect, edge_axes, edge_axes_back, px};

/// The gap between an island's visible glass and the panel above it, logical px.
pub const GAP: f32 = 8.0;

/// Opening and closing take this long (eased).
pub const ANIM_MS: u32 = 120;
/// The panel rises this far (logical px) while it opens and sinks the same while it closes.
pub const RISE_PX: f32 = 6.0;

pub const FOREGROUND_GRACE_MS: u64 = 1_200;

/// Which edge of its island a panel lines up with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// A panel's name. Only one panel is open at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PanelId(pub &'static str);

impl PanelId {
    pub const START: PanelId = PanelId("start");
    pub const CONTROL_CENTRE: PanelId = PanelId("control-centre");
}

/// The rectangle of a panel above an island's visible glass.
pub fn place(glass: Rect, size: (f32, f32), scale: f32, side: Side, work: Rect) -> Rect {
    let w = px(size.0, scale).clamp(1, work.width().max(1));
    let bottom = (glass.top - px(GAP, scale)).min(work.bottom);
    let h = px(size.1, scale).clamp(1, (bottom - work.top).max(1));
    let top = (bottom - h).max(work.top);
    let wanted = match side {
        Side::Left => glass.left,
        Side::Right => glass.right - w,
    };
    let left = wanted.clamp(work.left, (work.right - w).max(work.left));
    Rect::from_xywh(left, top, w, h)
}

/// In edge coordinates the dock is always at the bottom. Measuring above a top
/// dock or to the left of a left dock left only one pixel for the menu (#4875).
pub fn place_on_edge(glass: Rect, size: (f32, f32), scale: f32, side: Side, work: Rect, edge: DockEdge) -> Rect {
    let size = if edge.is_vertical() { (size.1, size.0) } else { size };
    let panel = place(edge_axes(glass, edge), size, scale, side, edge_axes(work, edge));
    edge_axes_back(panel, edge)
}

pub fn centred_in(rect: Rect, work: Rect) -> Rect {
    let w = rect.width();
    let left = (work.left + (work.width() - w) / 2).clamp(work.left, (work.right - w).max(work.left));
    Rect::from_xywh(left, rect.top, w, rect.height())
}

pub fn clear_of_islands(panel: Rect, others: &[Rect], scale: f32, work: Rect, edge: DockEdge) -> Rect {
    let gap = px(GAP, scale);
    let panel = edge_axes(panel, edge);
    let work = edge_axes(work, edge);
    let bottom = others
        .iter()
        .map(|&r| edge_axes(r, edge))
        .filter(|o| o.width() > 0 && o.height() > 0 && o.left < panel.right && o.right > panel.left)
        .map(|o| o.top - gap)
        .fold(panel.bottom, i32::min)
        .max(work.top + 1);
    let top = (bottom - panel.height()).max(work.top);
    edge_axes_back(Rect::new(panel.left, top, panel.right, bottom), edge)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle {
    Open,
    Close,
    Switch,
}

pub fn toggle(open: Option<PanelId>, asked: PanelId) -> Toggle {
    match open {
        None => Toggle::Open,
        Some(o) if o == asked => Toggle::Close,
        Some(_) => Toggle::Switch,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseCause {
    Escape,
    ClickOutside,
    ForegroundLost,
    FullScreen,
    Button,
    Chosen,
    LayoutChanged,
    WindowClose,
}

impl CloseCause {
    pub fn restores_foreground(self) -> bool {
        matches!(self, CloseCause::Escape | CloseCause::Button | CloseCause::WindowClose)
    }
}

pub fn lost_foreground(panel: isize, foreground: isize, been_front: bool, since_open_ms: u64) -> bool {
    // Native Wayland popups are not foreign toplevels. The compositor dismisses them itself.
    if panel < 0 || foreground == 0 || foreground == panel {
        return false;
    }
    been_front || since_open_ms >= FOREGROUND_GRACE_MS
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub opacity: f32,
    pub drop_px: f32,
    pub done: bool,
}

pub fn frame(elapsed_ms: u32, opening: bool, animate: bool) -> Frame {
    if !animate || elapsed_ms >= ANIM_MS {
        return Frame { opacity: if opening { 1.0 } else { 0.0 }, drop_px: if opening { 0.0 } else { RISE_PX }, done: true };
    }
    let e = super::spring::curve(elapsed_ms as f32 / ANIM_MS as f32);
    if opening {
        Frame { opacity: e, drop_px: RISE_PX * (1.0 - e), done: false }
    } else {
        Frame { opacity: 1.0 - e, drop_px: RISE_PX * e, done: false }
    }
}

// The Wayland pointer stays grabbed by the surface where the press began
// until release. Keep those events on the dispatch thread. Asking X11 for
// a button held over a Wayland layer cancels every drag after 80 ms (#4875).
#[derive(Clone, Copy)]
struct Pointer {
    surface: u64,
    at: (i32, i32),
    down: bool,
}

thread_local! {
    static POINTER: std::cell::Cell<Option<Pointer>> = const { std::cell::Cell::new(None) };
}

pub fn island_pointer(surface: u64, origin: (i32, i32), relative: (i32, i32), down: bool) {
    let at = (origin.0.saturating_add(relative.0), origin.1.saturating_add(relative.1));
    POINTER.set(Some(Pointer { surface, at, down }));
}

pub fn left_island(surface: u64) -> bool {
    let left = POINTER.get().is_some_and(|p| p.surface == surface);
    if left { POINTER.set(None); }
    left
}

/// Whether a mouse button is held now.
pub fn any_button_down() -> bool {
    if let Some(p) = POINTER.get() { return p.down; }
    let Ok(conn) = super::x11::conn() else { return false };
    let Ok(root) = super::x11::root_window() else { return false };
    let Some(reply) = x11rb::protocol::xproto::query_pointer(conn, root).ok().and_then(|c| c.reply().ok()) else { return false };
    reply.mask.bits() & 0x1F00 != 0
}

/// In the dock's screen coordinates. Wayland reports only events sent to the dock.
pub fn cursor() -> Option<(i32, i32)> {
    if let Some(p) = POINTER.get() { return Some(p.at); }
    let conn = super::x11::conn().ok()?;
    let root = super::x11::root_window().ok()?;
    let reply = x11rb::protocol::xproto::query_pointer(conn, root).ok()?.reply().ok()?;
    Some((i32::from(reply.root_x), i32::from(reply.root_y)))
}

/// Whether `hwnd` is an X11 window that still exists. Wayland surface keys are never XIDs.
pub fn exists(hwnd: isize) -> bool {
    use x11rb::protocol::xproto::ConnectionExt as _;
    let Some(win) = x11_window(hwnd) else { return false };
    let Ok(conn) = super::x11::conn() else { return false };
    conn.get_window_attributes(win).ok().and_then(|c| c.reply().ok()).is_some()
}
pub fn menu_like_styles(style: u32, ex_style: u32) -> bool {
    const WS_POPUP: u32 = 0x8000_0000;
    const WS_CAPTION: u32 = 0x00C0_0000;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_APPWINDOW: u32 = 0x0004_0000;
    style & WS_CAPTION != WS_CAPTION && (style & WS_POPUP != 0 || ex_style & WS_EX_TOOLWINDOW != 0) && ex_style & WS_EX_APPWINDOW == 0
}
pub fn is_menu_like(_hwnd: isize) -> bool { false }
pub fn is_left_click_menu(_hwnd: isize) -> bool { false }
pub fn in_menu_mode(_hwnd: isize) -> bool { false }
pub fn is_minimized(_panel: isize) -> bool { false }
pub fn outside_click(was_down: bool, down: bool, cursor: (i32, i32), panel: Rect, keep: Rect) -> bool {
    down && !was_down && !panel.contains(cursor.0, cursor.1) && !keep.contains(cursor.0, cursor.1)
}
pub fn restore_to(previous: isize, foreground_now: isize, panel: isize, previous_exists: bool) -> Option<isize> {
    if previous == 0 || previous == panel || !previous_exists {
        return None;
    }
    (foreground_now == panel || foreground_now == 0).then_some(previous)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrontIs { Other, PanelSlot, Island }
pub const PREVIOUS_HINT_MS: u64 = 2_000;
pub fn previous_on_open(front: isize, whose: FrontIs, hint: Option<(isize, u64)>) -> Option<isize> {
    if let Some((window, age_ms)) = hint
        && age_ms <= PREVIOUS_HINT_MS
    {
        return Some(window);
    }
    match whose {
        FrontIs::Other => Some(front),
        FrontIs::PanelSlot => None,
        FrontIs::Island => Some(0),
    }
}
pub fn insets_from(_window: Rect, _client_origin: (i32, i32), _client_size: (i32, i32)) -> [i32; 4] { [0; 4] }
pub fn outer_for_client(client: Rect, _insets: [i32; 4]) -> Rect { client }
pub fn frame_insets(_hwnd: isize) -> [i32; 4] { [0; 4] }
pub fn client_origin_in_window(_hwnd: isize) -> (i32, i32) { (0, 0) }
pub fn client_origin(hwnd: isize) -> Option<(i32, i32)> {
    super::island::rect(hwnd).map(|r| (r.left, r.top))
}

fn x11_window(hwnd: isize) -> Option<u32> {
    (hwnd > 0 && hwnd <= u32::MAX as isize).then_some(hwnd as u32)
}

/// Moves and sizes an X11 panel window, optionally mapping it and raising it above the islands; flushes without waiting.
fn place_x11(hwnd: isize, r: Rect, map: bool, raise: bool) -> bool {
    let Some(win) = x11_window(hwnd) else { return false };
    let result = (|| -> anyhow::Result<()> {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::{ConfigureWindowAux, ConnectionExt as _, StackMode};
        let conn = super::x11::conn()?;
        let aux = ConfigureWindowAux {
            x: Some(r.left),
            y: Some(r.top),
            width: Some(r.width().max(1) as u32),
            height: Some(r.height().max(1) as u32),
            stack_mode: raise.then_some(StackMode::ABOVE),
            ..Default::default()
        };
        conn.configure_window(win, &aux)?;
        if map {
            conn.map_window(win)?;
        }
        conn.flush()?;
        Ok(())
    })();
    match result {
        Ok(()) => true,
        Err(e) => {
            log::debug!("dock: cannot place panel X11 window {hwnd:#x}: {e:#}");
            false
        }
    }
}

/// Shows an X11 panel window at `r` above the dock. On Wayland the surface has no X11 window here (false).
pub fn show_at(hwnd: isize, r: Rect) -> bool {
    super::island::remember(hwnd, r);
    place_x11(hwnd, r, true, true)
}

/// Moves and sizes an existing panel without revealing or raising it.
pub fn reposition(hwnd: isize, r: Rect) -> bool {
    super::island::remember(hwnd, r);
    place_x11(hwnd, r, false, false)
}

pub fn prepare_panel_window(_hwnd: isize) {}

/// GPUI pop-ups bypass the X11 window manager. The panel needs keyboard focus for Start
/// search and Escape, but merely showing a preview must leave the active app alone (#4875).
pub(crate) fn focus_popup(hwnd: isize) {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt as _, InputFocus};
    let Some(win) = x11_window(hwnd) else { return };
    let Ok(conn) = super::x11::conn() else { return };
    if let Err(e) = conn.set_input_focus(InputFocus::POINTER_ROOT, win, x11rb::CURRENT_TIME).and_then(|_| conn.flush()) {
        log::debug!("dock: cannot focus popup {hwnd:#x}: {e}");
    }
}

/// Gives the foreground back to the window that had it before the panel opened.
pub fn give_back(hwnd: isize) {
    if exists(hwnd) {
        crate::tasklist::activate_window(hwnd);
    }
}

/// Hides an X11 panel window. On Wayland the surface has no X11 window here (no-op).
pub fn hide(hwnd: isize) {
    let Some(win) = x11_window(hwnd) else { return };
    let result = (|| -> anyhow::Result<()> {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::ConnectionExt as _;
        let conn = super::x11::conn()?;
        conn.unmap_window(win)?;
        conn.flush()?;
        Ok(())
    })();
    if let Err(e) = result {
        log::debug!("dock: cannot hide panel X11 window {hwnd:#x}: {e:#}");
    }
}
pub const MENU_FRONT_GRACE_MS: u64 = 700;
pub fn menu_orphaned(outside: bool, front_is_ours: bool, open_ms: u64) -> bool {
    !front_is_ours && (outside || open_ms >= MENU_FRONT_GRACE_MS)
}
pub const MENU_WAIT_MS: u64 = 1_500;

/// What one look at the panel's hold for a program's own menu decides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldStep {
    /// The program has not taken the foreground yet: the panel stays.
    Waiting,
    /// The program's menu has the foreground (this window): the panel stays.
    Held(isize),
    /// The menu was up and is gone: the panel closes with it.
    MenuDone,
    /// The hold is over: the panel's usual rules apply again.
    Over,
}

/// The panel's hold for a program's own menu, one look at a time (pure).
pub fn menu_hold(panel: isize, foreground: isize, held: isize, waited_ms: u64, seen_menu: bool, in_menu: bool, moved_to_menu: bool) -> HoldStep {
    if held == 0 {
        if foreground == 0 || foreground == panel {
            return if waited_ms < MENU_WAIT_MS { HoldStep::Waiting } else { HoldStep::Over };
        }
        return HoldStep::Held(foreground);
    }
    if foreground == 0 {
        return HoldStep::Held(held);
    }
    if foreground != held {
        return if moved_to_menu && foreground != panel { HoldStep::Held(foreground) } else { HoldStep::Over };
    }
    if seen_menu && !in_menu { HoldStep::MenuDone } else { HoldStep::Held(held) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grab_follows_the_pointer_past_the_island_and_ends_on_release() {
        island_pointer(1, (-900, 850), (30, 10), true);
        assert!(any_button_down());
        assert_eq!(cursor(), Some((-870, 860)));
        island_pointer(1, (-900, 850), (-50, -35), false);
        assert_eq!(cursor(), Some((-950, 815)));
        assert!(!any_button_down());
        island_pointer(2, (0, 0), (8, 9), true);
        left_island(1);
        assert_eq!(cursor(), Some((8, 9)));
        left_island(2);
        assert!(POINTER.get().is_none());
    }

    #[test]
    fn start_opens_below_the_top_dock_and_clears_the_taller_app_strip() {
        let work = Rect::new(-1200, 30, 0, 930);
        let glass = Rect::new(-1160, 40, -960, 90);
        let middle = Rect::new(-880, 40, -320, 126);
        let start = place_on_edge(glass, (320.0, 240.0), 1.25, Side::Left, work, DockEdge::Top);
        assert_eq!(start, Rect::new(-1160, 100, -760, 400));
        assert_eq!(clear_of_islands(start, &[middle], 1.25, work, DockEdge::Top), Rect::new(-1160, 136, -760, 436));
    }

    #[test]
    fn controls_open_to_the_right_of_the_left_dock_and_line_up_with_the_clock() {
        let work = Rect::new(-1200, 30, 0, 930);
        let glass = Rect::new(-1190, 690, -1140, 910);
        let middle = Rect::new(-1190, 310, -1110, 670);
        let panel = place_on_edge(glass, (320.0, 240.0), 1.25, Side::Right, work, DockEdge::Left);
        assert_eq!(panel, Rect::new(-1130, 610, -730, 910));
        assert_eq!(clear_of_islands(panel, &[middle], 1.25, work, DockEdge::Left), Rect::new(-1100, 610, -700, 910));
    }

    #[test]
    fn oversized_panels_stay_on_their_monitor_at_every_edge() {
        let work = Rect::new(1600, -20, 2400, 580);
        for (edge, glass, expected) in [
            (DockEdge::Bottom, Rect::new(1620, 530, 1840, 580), Rect::new(1600, -20, 2400, 522)),
            (DockEdge::Top, Rect::new(1620, -20, 1840, 30), Rect::new(1600, 38, 2400, 580)),
            (DockEdge::Right, Rect::new(2350, 0, 2400, 220), Rect::new(1600, -20, 2342, 580)),
            (DockEdge::Left, Rect::new(1600, 0, 1650, 220), Rect::new(1658, -20, 2400, 580)),
        ] {
            let panel = place_on_edge(glass, (900.0, 700.0), 1.0, Side::Left, work, edge);
            assert_eq!(panel, expected, "{edge:?}");
            assert_eq!(clear_of_islands(panel, &[], 1.0, work, edge), expected);
        }
    }
}
