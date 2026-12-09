//! Where each window's dock icon is: one table for the shell hook and the genie effect.
//!
//! The table was `shellhook::MIN_TARGETS`; the genie helper answered its own icon question from the same place, and the native
//! minimize flight (`HSHELL_GETMINRECT`) still needs it even when the genie is off. Keeping it here means one owner:
//!
//! * the middle island publishes, per monitor, the icon rectangle of every window it shows, the middle island's own window,
//!   and the dock edge (`set_targets`, `set_island`);
//! * the shell hook asks for the rectangle to answer `HSHELL_GETMINRECT` (`rect`);
//! * the genie effect asks for the rectangle, its centre, the island to stack under and the dock edge (`target`).
//!
//! The pure choice between the islands that show a window is [`min_target_entry`], with the move from a C# port kept out of it.

use std::sync::Mutex;

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint, MonitorFromWindow};

use super::layout::{DockEdge, Rect};

/// One window's place in the dock, as the genie effect needs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    /// The icon's slot at rest (screen px).
    pub slot: Rect,
    /// The slot's centre (screen px).
    pub center: (i32, i32),
    /// The middle island window of that dock (0: unknown).
    pub island: isize,
    /// The dock edge, which gives the flight its direction.
    pub edge: DockEdge,
}

/// The windows' icon rectangles, per island (the monitor's dock).
static TARGETS: Mutex<Vec<(u32, Vec<(isize, Rect)>)>> = Mutex::new(Vec::new());
/// The middle island window of each dock, by its island id (the monitor code the caller uses).
static ISLANDS: Mutex<Vec<(u32, isize)>> = Mutex::new(Vec::new());
/// The dock's edge: one position for all monitors.
static EDGE: Mutex<DockEdge> = Mutex::new(DockEdge::Bottom);

/// The island `island` says where its windows' icons are now (an empty list: it has none, or it is gone).
pub fn set_targets(island: u32, edge: DockEdge, targets: Vec<(isize, Rect)>) {
    let mut all = TARGETS.lock().unwrap_or_else(|p| p.into_inner());
    all.retain(|(i, _)| *i != island);
    if !targets.is_empty() {
        all.push((island, targets));
    }
    *EDGE.lock().unwrap_or_else(|p| p.into_inner()) = edge;
}

/// The middle island window of the dock on `mon` (0: that dock is gone).
pub fn set_island(mon: u32, hwnd: isize) {
    let mut all = ISLANDS.lock().unwrap_or_else(|p| p.into_inner());
    all.retain(|(m, _)| *m != mon);
    if hwnd != 0 {
        all.push((mon, hwnd));
    }
}

/// The icon a window minimizes to: of the islands that show it, the one for which `on_windows_monitor` holds (the island on the
/// monitor the window is on), else the first. The island id goes with it. `None`: no island shows this window.
pub fn min_target_entry(all: &[(u32, Vec<(isize, Rect)>)], hwnd: isize, on_windows_monitor: &dyn Fn(&Rect) -> bool) -> Option<(u32, Rect)> {
    let mut found = all.iter().flat_map(|(island, list)| list.iter().find(|(h, _)| *h == hwnd).map(|(_, r)| (*island, *r)));
    let first = found.next()?;
    if on_windows_monitor(&first.1) {
        return Some(first);
    }
    Some(found.find(|(_, r)| on_windows_monitor(r)).unwrap_or(first))
}

/// The icon a window minimizes to on the monitor the window is on. `None`: no island shows this window.
pub fn rect(hwnd: isize) -> Option<Rect> {
    if hwnd == 0 {
        return None;
    }
    let mon = unsafe { MonitorFromWindow(HWND(hwnd as *mut _), MONITOR_DEFAULTTONEAREST) };
    let same = |r: &Rect| {
        let at = unsafe { MonitorFromPoint(POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 }, MONITOR_DEFAULTTONEAREST) };
        at == mon
    };
    let all = TARGETS.lock().unwrap_or_else(|p| p.into_inner());
    min_target_entry(&all, hwnd, &same).map(|(_, slot)| slot)
}

/// Everything the genie effect needs for a window: its icon, the island, and the dock edge. `None`: no island shows it.
pub fn target(hwnd: isize) -> Option<Target> {
    let slot = rect(hwnd)?;
    let mon = unsafe { MonitorFromWindow(HWND(hwnd as *mut _), MONITOR_DEFAULTTONEAREST) };
    let same = |r: &Rect| {
        let at = unsafe { MonitorFromPoint(POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 }, MONITOR_DEFAULTTONEAREST) };
        at == mon
    };
    let island_key = {
        let all = TARGETS.lock().unwrap_or_else(|p| p.into_inner());
        min_target_entry(&all, hwnd, &same).map(|(key, _)| key)?
    };
    let island = ISLANDS.lock().unwrap_or_else(|p| p.into_inner()).iter().find(|(m, _)| *m == island_key).map_or(0, |(_, h)| *h);
    Some(Target {
        slot,
        center: ((slot.left + slot.right) / 2, (slot.top + slot.bottom) / 2),
        island,
        edge: *EDGE.lock().unwrap_or_else(|p| p.into_inner()),
    })
}

/// The centre of the icon `hwnd` minimizes to, for a caller that wants only the point.
pub fn target_point(hwnd: isize) -> Option<(i32, i32)> {
    target(hwnd).map(|t| t.center)
}

/// The dock is ending, or the table is to be rebuilt: forget every island and every icon.
pub fn clear() {
    TARGETS.lock().unwrap_or_else(|p| p.into_inner()).clear();
    ISLANDS.lock().unwrap_or_else(|p| p.into_inner()).clear();
}

#[cfg(test)]
mod tests {
    use super::{Rect, min_target_entry};

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect::new(left, top, right, bottom)
    }

    #[test]
    fn a_window_minimizes_to_its_icon_on_its_own_monitor() {
        let home = rect(900, 1366, 960, 1448);
        let second = rect(2900, 1868, 2960, 1950);
        let all = vec![(0u32, vec![(11isize, home), (12, rect(960, 1366, 1020, 1448))]), (1u32, vec![(11isize, second)])];
        let on_second = |r: &Rect| r.left >= 2560;
        let on_home = |r: &Rect| r.left < 2560;
        assert_eq!(min_target_entry(&all, 11, &on_home), Some((0, home)));
        assert_eq!(min_target_entry(&all, 11, &on_second), Some((1, second)));
        // shown by one island only: that one, wherever the window is
        assert_eq!(min_target_entry(&all, 12, &on_second), Some((0, rect(960, 1366, 1020, 1448))));
        // a window no island shows is not ours to place
        assert_eq!(min_target_entry(&all, 99, &on_home), None);
        assert_eq!(min_target_entry(&[], 11, &on_home), None);
    }
}
