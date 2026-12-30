//! The island windows on Linux: X11 window properties (dock type, skip taskbar, placement, visibility and
//! struts) through a separate `x11rb` connection, plus the pure layer-shell placement helpers the Wayland window options use.
//! The app gives Wayland surfaces negative keys for local bookkeeping. Only positive XIDs reach X11.

use std::collections::HashMap;
use std::sync::Mutex;

use anyhow::Context as _;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, EventMask, PropMode, StackMode};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::layout::{DockEdge, Rect};

/// The band a monitor asks a window manager to keep free at its edges, device px from each screen edge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Struts {
    pub left: u32,
    pub right: u32,
    pub top: u32,
    pub bottom: u32,
}

/// The height of the bottom band a dock at `band_top` reserves on `monitor` (`0` when the band starts at or below the bottom).
pub fn bottom_strut_height(monitor: Rect, band_top: i32) -> u32 {
    (monitor.bottom - band_top).max(0) as u32
}

/// The bits of `gpui::layer_shell::Anchor` for a dock edge: the edge the dock stands on and the edge that places it along that
/// edge (top/left for the bottom dock; top/right for the right dock). Kept as bits so rf-linux does not depend on the UI crate.
pub fn layer_shell_anchor(edge: DockEdge) -> u32 {
    const TOP: u32 = 1;
    const BOTTOM: u32 = 2;
    const LEFT: u32 = 4;
    const RIGHT: u32 = 8;
    match edge {
        DockEdge::Bottom => BOTTOM | LEFT,
        DockEdge::Right => RIGHT | TOP,
        DockEdge::Top => TOP | LEFT,
        DockEdge::Left => LEFT | TOP,
    }
}

/// Margins in Wayland's CSS order (top, right, bottom, left) between the monitor's edges and `glass` on `edge`.
pub fn layer_shell_margins(glass: Rect, monitor: Rect, edge: DockEdge) -> (i32, i32, i32, i32) {
    match edge {
        DockEdge::Bottom => (0, 0, monitor.bottom - glass.bottom, glass.left - monitor.left),
        DockEdge::Right => (glass.top - monitor.top, monitor.right - glass.right, 0, 0),
        DockEdge::Top => (glass.top - monitor.top, 0, 0, glass.left - monitor.left),
        DockEdge::Left => (glass.top - monitor.top, 0, 0, glass.left - monitor.left),
    }
}

/// Extended style bits Windows adds to an island window; no meaning on Linux, kept for API parity.
pub const ISLAND_EX_ADD: u32 = 0;

pub fn island_ex_style(ex: u32) -> u32 {
    ex
}

pub fn island_reply(_msg: u32) -> Option<isize> {
    None
}

fn remembered_rects() -> std::sync::MutexGuard<'static, HashMap<isize, Rect>> {
    static RECTS: std::sync::OnceLock<Mutex<HashMap<isize, Rect>>> = std::sync::OnceLock::new();
    RECTS.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap_or_else(|p| p.into_inner())
}

pub fn remember(hwnd: isize, client: Rect) {
    remembered_rects().insert(hwnd, client);
}

pub fn forget(hwnd: isize) {
    remembered_rects().remove(&hwnd);
}

pub fn remembered(hwnd: isize) -> Option<Rect> {
    remembered_rects().get(&hwnd).copied()
}

pub fn frameless_reply(_msg: u32, _frameless: bool) -> Option<isize> {
    None
}

fn x11_window(hwnd: isize) -> Option<u32> {
    (hwnd > 0 && hwnd <= u32::MAX as isize).then_some(hwnd as u32)
}

/// Runs `f` on the dock's shared X11 connection (opened lazily on first use).
fn with_x11<T>(f: impl FnOnce(&RustConnection) -> anyhow::Result<T>) -> anyhow::Result<T> {
    f(super::x11::conn()?)
}

fn atom(_conn: &RustConnection, name: &[u8]) -> anyhow::Result<u32> {
    let name = std::str::from_utf8(name).context("X11 atom name")?;
    super::x11::atom(name)
}

/// EWMH struts extend from the root screen edge, including any unused gap
/// under a shorter monitor. An interior edge cannot be reserved through another
/// display without taking that display's work area away (#4875).
fn strut_for(root: Rect, m: Rect, work: Rect, others: &[Rect], edge: DockEdge, thickness: i32) -> [u32; 12] {
    let mut values = [0u32; 12];
    if thickness <= 0 || work.width() <= 0 || work.height() <= 0 {
        return values;
    }
    // The existing desktop panel may already occupy this edge. Our dock
    // starts at the work area's edge and reserves the next strip inside it.
    let (index, depth, start, end) = match edge {
        DockEdge::Left => (0, work.left - root.left + thickness.min(work.width()), m.top, m.bottom),
        DockEdge::Right => (1, root.right - work.right + thickness.min(work.width()), m.top, m.bottom),
        DockEdge::Top => (2, work.top - root.top + thickness.min(work.height()), m.left, m.right),
        DockEdge::Bottom => (3, root.bottom - work.bottom + thickness.min(work.height()), m.left, m.right),
    };
    for &r in others {
        if r == m { continue }
        let overlaps_y = r.bottom > m.top && r.top < m.bottom;
        let overlaps_x = r.right > m.left && r.left < m.right;
        let blocked = match edge {
            DockEdge::Left => overlaps_y && r.left < m.left,
            DockEdge::Right => overlaps_y && r.right > m.right,
            DockEdge::Top => overlaps_x && r.top < m.top,
            DockEdge::Bottom => overlaps_x && r.bottom > m.bottom,
        };
        if blocked { return values }
    }
    values[index] = depth.max(0) as u32;
    values[4 + 2 * index] = start.max(0) as u32;
    values[5 + 2 * index] = (end - 1).max(0) as u32;
    values
}

/// The middle island owns its entire monitor's reservation, even when only a
/// side island moves. Clearing a reservation must also work without moving a window.
pub fn reserve_x11(windows: &[(isize, Option<String>)], bands: &[(String, i32)]) -> anyhow::Result<()> {
    let Some(root) = super::system::x11_bounds() else { return Ok(()) };
    let displays = super::system::cached_displays();
    let rects: Vec<_> = displays.iter().map(|d| d.info.rect).collect();
    let (want, edge) = super::system::reserved();
    with_x11(|conn| {
        let partial_atom = atom(conn, b"_NET_WM_STRUT_PARTIAL")?;
        let strut_atom = atom(conn, b"_NET_WM_STRUT")?;
        for (hwnd, name) in windows {
            let Some(win) = x11_window(*hwnd) else { continue };
            let display = displays.iter().find(|d| name.as_ref().map_or(d.primary, |n| *n == d.name));
            let thickness = match name {
                None => want,
                Some(name) => bands.iter().find(|(n, _)| n == name).map(|(_, t)| *t),
            };
            let partial = display.map_or([0; 12], |d| strut_for(root, d.info.rect, d.info.work, &rects, edge, thickness.unwrap_or(0)));
            conn.change_property32(PropMode::REPLACE, win, partial_atom, AtomEnum::CARDINAL, &partial).context("X11 _NET_WM_STRUT_PARTIAL")?;
            conn.change_property32(PropMode::REPLACE, win, strut_atom, AtomEnum::CARDINAL, &partial[..4]).context("X11 _NET_WM_STRUT")?;
        }
        conn.flush().context("X11 strut flush")
    })
}

pub fn make_island(hwnd: isize) -> anyhow::Result<()> {
    let Some(win) = x11_window(hwnd) else { return Ok(()) };
    with_x11(|conn| {
        // GPUI maps the X11 window before we can set its dock type. Openbox has already added
        // a title bar at that point, pushing the bottom of the island off screen (#4875).
        let hints = atom(conn, b"_MOTIF_WM_HINTS")?;
        conn.change_property32(PropMode::REPLACE, win, hints, hints, &[1 << 1, 0, 0, 0, 0]).context("X11 no decorations")?;
        let wm_type = atom(conn, b"_NET_WM_WINDOW_TYPE")?;
        let dock = atom(conn, b"_NET_WM_WINDOW_TYPE_DOCK")?;
        conn.change_property32(PropMode::REPLACE, win, wm_type, AtomEnum::ATOM, &[dock]).context("X11 _NET_WM_WINDOW_TYPE")?;
        let state = atom(conn, b"_NET_WM_STATE")?;
        // The dock type already places us above normal windows. An explicit
        // ABOVE would put the dock over full-screen clients under Mutter.
        let states = [atom(conn, b"_NET_WM_STATE_SKIP_TASKBAR")?, atom(conn, b"_NET_WM_STATE_SKIP_PAGER")?];
        conn.change_property32(PropMode::REPLACE, win, state, AtomEnum::ATOM, &states).context("X11 _NET_WM_STATE")?;
        let net_name = atom(conn, b"_NET_WM_NAME")?;
        let utf8 = atom(conn, b"UTF8_STRING")?;
        conn.change_property8(PropMode::REPLACE, win, net_name, utf8, b"rustyfiles dock").context("X11 _NET_WM_NAME")?;
        conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_NAME, AtomEnum::STRING, b"rustyfiles dock").context("X11 WM_NAME")?;
        conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_CLASS, AtomEnum::STRING, b"rustyfiles\0RustyFiles\0").context("X11 WM_CLASS")?;
        let desktop = atom(conn, b"_NET_WM_DESKTOP")?;
        conn.change_property32(PropMode::REPLACE, win, desktop, AtomEnum::CARDINAL, &[0xFFFF_FFFF]).context("X11 _NET_WM_DESKTOP")?;
        // After mapping, the window manager owns these properties. Ask it to apply the same
        // state on all workspaces, including the reserved band.
        let root = conn.setup().roots.first().context("X11 screen 0")?.root;
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let request = |property, data: [u32; 5]| {
            conn.send_event(false, root, mask, ClientMessageEvent::new(32, win, property, data))
        };
        request(desktop, [u32::MAX, 1, 0, 0, 0])?;
        request(state, [1, states[0], states[1], 1, 0])?;
        conn.flush().context("X11 flush")?;
        Ok(())
    })
}

pub fn make_popup(hwnd: isize) -> anyhow::Result<()> {
    let _ = hwnd;
    Ok(())
}

pub fn make_click_through(hwnd: isize) -> anyhow::Result<()> {
    let _ = hwnd;
    Ok(())
}

pub fn place(hwnd: isize, r: Rect) -> bool {
    remember(hwnd, r);
    let Some(win) = x11_window(hwnd) else { return false };
    let result = with_x11(|conn| {
        let aux = ConfigureWindowAux {
            x: Some(r.left),
            y: Some(r.top),
            width: Some(r.width().max(1) as u32),
            height: Some(r.height().max(1) as u32),
            ..Default::default()
        };
        conn.configure_window(win, &aux).context("X11 ConfigureWindow")?;
        conn.flush().context("X11 flush")?;
        Ok(())
    });
    match result {
        Ok(()) => true,
        Err(e) => {
            log::debug!("dock: cannot place X11 window {hwnd:#x}: {e:#}");
            false
        }
    }
}

pub fn raise(hwnd: isize) {
    let Some(win) = x11_window(hwnd) else { return };
    let _ = with_x11(|conn| {
        let aux = ConfigureWindowAux { stack_mode: Some(StackMode::ABOVE), ..Default::default() };
        conn.configure_window(win, &aux).context("X11 ConfigureWindow raise")?;
        conn.flush().context("X11 flush")?;
        Ok(())
    });
}

pub fn is_above(above: isize, below: isize) -> bool {
    let (Some(a), Some(b)) = (x11_window(above), x11_window(below)) else { return false };
    if a == b {
        return false;
    }
    with_x11(|conn| {
        let root = conn.setup().roots.first().context("X11 screen 0")?.root;
        let tree = conn.query_tree(root).context("X11 QueryTree")?.reply().context("X11 QueryTree reply")?;
        let pos = |w: u32| tree.children.iter().position(|&c| c == w);
        Ok(match (pos(a), pos(b)) {
            (Some(pa), Some(pb)) => pa > pb,
            _ => false,
        })
    })
    .unwrap_or(false)
}

pub fn set_visible(hwnd: isize, visible: bool) {
    let Some(win) = x11_window(hwnd) else { return };
    let result = with_x11(|conn| {
        if visible {
            // Openbox drops the all-desktops hint on withdrawal. Keep both
            // the islands and their struts on every workspace after auto-hide.
            let desktop = atom(conn, b"_NET_WM_DESKTOP")?;
            conn.change_property32(PropMode::REPLACE, win, desktop, AtomEnum::CARDINAL, &[u32::MAX])?;
            conn.map_window(win).context("X11 MapWindow")?;
            super::x11::send_root_message(win, desktop, [u32::MAX, 1, 0, 0, 0])?;
        } else {
            conn.unmap_window(win).context("X11 UnmapWindow")?;
        }
        conn.flush().context("X11 flush")?;
        Ok(())
    });
    if let Err(e) = result {
        log::debug!("dock: cannot {} X11 window {hwnd:#x}: {e:#}", if visible { "show" } else { "hide" });
    }
}

pub fn rect(hwnd: isize) -> Option<Rect> {
    remembered(hwnd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dock::layout::DockEdge;

    #[test]
    fn the_band_height_follows_the_monitors_bottom_edge() {
        let monitor = Rect::new(0, 0, 1920, 1080);
        let glass = Rect::new(500, 1000, 900, 1060);
        assert_eq!(bottom_strut_height(monitor, glass.top), 80);
        assert_eq!(bottom_strut_height(monitor, 1080), 0);
        assert_eq!(bottom_strut_height(monitor, 1200), 0);
        assert_eq!(bottom_strut_height(monitor, 900), 180);
    }

    #[test]
    fn a_dock_beside_an_existing_panel_keeps_the_space_for_both() {
        let root = Rect::new(0, 0, 1920, 1200);
        let work = Rect::new(0, 30, 1920, 1137);
        assert_eq!(strut_for(root, root, work, &[root], DockEdge::Bottom, 68)[3], 131);
        assert_eq!(strut_for(root, root, work, &[root], DockEdge::Top, 68)[2], 98);
        assert_eq!(strut_for(root, root, work, &[root], DockEdge::Right, 68)[1], 68);
        assert_eq!(strut_for(root, root, work, &[root], DockEdge::Bottom, 0), [0; 12]);
    }

    #[test]
    fn struts_span_their_own_monitor_in_root_coordinates() {
        let root = Rect::new(0, 0, 2304, 1024);
        let a = Rect::new(0, 0, 1280, 1024);
        let b = Rect::new(1280, 0, 2304, 768);
        let displays = [a, b];
        assert_eq!(strut_for(root, a, a, &displays, DockEdge::Bottom, 68), [0, 0, 0, 68, 0, 0, 0, 0, 0, 0, 0, 1279]);
        assert_eq!(strut_for(root, b, b, &displays, DockEdge::Bottom, 50), [0, 0, 0, 306, 0, 0, 0, 0, 0, 0, 1280, 2303]);
        assert_eq!(strut_for(root, b, b, &displays, DockEdge::Right, 50), [0, 50, 0, 0, 0, 0, 0, 767, 0, 0, 0, 0]);
        assert_eq!(strut_for(root, a, a, &displays, DockEdge::Right, 50), [0; 12]);
        assert_eq!(strut_for(root, b, b, &displays, DockEdge::Left, 50), [0; 12]);
        assert_eq!(strut_for(root, b, b, &displays, DockEdge::Bottom, 0), [0; 12]);
        let lower = Rect::new(0, 768, 1024, 1024);
        assert_eq!(strut_for(root, lower, lower, &[b, lower], DockEdge::Top, 30)[2], 798);
        assert_eq!(strut_for(root, lower, lower, &[a, lower], DockEdge::Top, 30), [0; 12]);
    }

    #[test]
    fn layer_shell_margins_are_css_order_around_the_monitor() {
        let monitor = Rect::new(0, 0, 1920, 1080);
        let glass = Rect::new(500, 1000, 900, 1060);
        assert_eq!(layer_shell_margins(glass, monitor, DockEdge::Bottom), (0, 0, 20, 500));
        let right = Rect::new(1700, 100, 1900, 800);
        assert_eq!(layer_shell_margins(right, monitor, DockEdge::Right), (100, 20, 0, 0));
    }

    #[test]
    fn the_layer_shell_anchor_names_the_docks_edge_and_its_along_edge() {
        // gpui::layer_shell::Anchor bits: TOP 1, BOTTOM 2, LEFT 4, RIGHT 8
        assert_eq!(layer_shell_anchor(DockEdge::Bottom), 2 | 4);
        assert_eq!(layer_shell_anchor(DockEdge::Right), 8 | 1);
    }

    #[test]
    fn the_remembered_rectangle_is_per_window() {
        remember(1, Rect::new(0, 0, 10, 10));
        remember(2, Rect::new(10, 10, 20, 20));
        assert_eq!(remembered(1), Some(Rect::new(0, 0, 10, 10)));
        assert_eq!(remembered(2), Some(Rect::new(10, 10, 20, 20)));
        assert_eq!(remembered(3), None);
    }
}
