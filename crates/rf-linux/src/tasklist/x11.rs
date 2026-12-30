//! X11 (EWMH) window listing for the Linux task list. Reads the properties the window manager publishes; when there is no
//! window manager (bare Xvfb), falls back to the root window's children, input focus and map state.

use std::collections::HashMap;

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, EventMask, InputFocus, MapState, StackMode};

use super::{process_exe_path, Task};
use std::sync::atomic::{AtomicBool, Ordering};

static CAN_PLACE: AtomicBool = AtomicBool::new(false);

pub(super) fn can_place() -> bool { CAN_PLACE.load(Ordering::Relaxed) }

/// The result of one task-list read: tasks (top of the stack first), their `WM_CLASS` and the window in front.
pub(super) struct Snap {
    pub tasks: Vec<Task>,
    pub classes: HashMap<isize, (String, String)>,
    pub foreground: isize,
}

/// What the task filter needs from one X11 window (pure input, so the filtering and ordering are tested without a server).
#[derive(Clone, Debug, Default)]
pub(super) struct WindowFacts {
    pub id: isize,
    pub title: String,
    pub pid: u32,
    pub exe: Option<std::path::PathBuf>,
    pub app_id: Option<String>,
    pub wm_class: Option<(String, String)>,
    pub minimized: bool,
    pub skip_taskbar: bool,
    pub window_types: Vec<String>,
    pub desktop: Option<u32>,
    pub override_redirect: bool,
}

const IGNORED_TYPES: [&str; 12] = [
    "DOCK", "DESKTOP", "TOOLBAR", "MENU", "UTILITY", "SPLASH", "NOTIFICATION", "DROPDOWN_MENU", "POPUP_MENU", "TOOLTIP", "COMBO", "DND",
];

fn ignored_type(name: &str) -> bool {
    let short = name.strip_prefix("_NET_WM_WINDOW_TYPE_").unwrap_or(name);
    IGNORED_TYPES.contains(&short)
}

/// Filters the window facts down to the taskbar's windows, keeping their order (already top of the stack first).
pub(super) fn select_tasks(facts: Vec<WindowFacts>, current_desktop: Option<u32>, all_desktops: bool) -> Vec<Task> {
    facts
        .into_iter()
        .filter(|f| {
            if f.override_redirect || f.skip_taskbar {
                return false;
            }
            if f.window_types.iter().any(|t| ignored_type(t)) {
                return false;
            }
            if !all_desktops
                && let Some(d) = f.desktop
                && d != 0xFFFF_FFFF
                && current_desktop.is_some_and(|c| d != c)
            {
                return false;
            }
            true
        })
        .map(|f| Task { hwnd: f.id, title: f.title, pid: f.pid, exe: f.exe, app_id: f.app_id, minimized: f.minimized, relaunch: None })
        .collect()
}

fn get_u32s(win: u32, property: u32) -> Vec<u32> {
    crate::dock::x11::get_property_u32s(win, property).ok().flatten().unwrap_or_default()
}

fn get_text(win: u32, property: u32) -> Option<String> {
    crate::dock::x11::get_property_text(win, property).ok().flatten().filter(|s| !s.is_empty())
}

/// Whether an input focus names a real window rather than `None`, `PointerRoot` or the root window itself.
pub(super) fn focus_is_window(focus: u32, root: u32) -> bool {
    focus != 0 && focus != 1 && focus != root
}

fn top_level_of(conn: &x11rb::rust_connection::RustConnection, root: u32, focus: u32, tasks: &[u32]) -> Option<u32> {
    if !focus_is_window(focus, root) {
        return None;
    }
    let mut at = focus;
    for _ in 0..8 {
        if tasks.contains(&at) {
            return Some(at);
        }
        let parent = x11rb::protocol::xproto::query_tree(conn, at).ok().and_then(|c| c.reply().ok()).map(|r| r.parent)?;
        if parent == 0 || parent == root || parent == at {
            break;
        }
        at = parent;
    }
    tasks.contains(&at).then_some(at)
}

fn active_window(conn: &x11rb::rust_connection::RustConnection, root: u32, active_atom: u32, tasks: &[u32]) -> isize {
    if let Ok(Some(values)) = crate::dock::x11::get_property_u32s(root, active_atom)
        && let Some(&w) = values.first()
    {
        return w as isize;
    }
    let focus = x11rb::protocol::xproto::get_input_focus(conn)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| r.focus)
        .unwrap_or(0);
    top_level_of(conn, root, focus, tasks).map_or(0, |w| w as isize)
}

fn snapshot_inner(all_desktops: bool) -> anyhow::Result<Snap> {
    let conn = crate::dock::x11::conn()?;
    let root = crate::dock::x11::root_window()?;
    let atom = crate::dock::x11::atom;
    let client_list_stacking = atom("_NET_CLIENT_LIST_STACKING")?;
    let client_list = atom("_NET_CLIENT_LIST")?;
    let net_wm_name = atom("_NET_WM_NAME")?;
    let net_wm_pid = atom("_NET_WM_PID")?;
    let net_wm_state = atom("_NET_WM_STATE")?;
    let net_wm_desktop = atom("_NET_WM_DESKTOP")?;
    let net_current_desktop = atom("_NET_CURRENT_DESKTOP")?;
    let net_wm_window_type = atom("_NET_WM_WINDOW_TYPE")?;
    let net_active_window = atom("_NET_ACTIVE_WINDOW")?;
    let wm_state = atom("WM_STATE")?;
    let skip_taskbar = atom("_NET_WM_STATE_SKIP_TASKBAR")?;
    let hidden = atom("_NET_WM_STATE_HIDDEN")?;
    let full = atom("_NET_WM_STATE_FULLSCREEN")?;
    let horizontal = atom("_NET_WM_STATE_MAXIMIZED_HORZ")?;
    let vertical = atom("_NET_WM_STATE_MAXIMIZED_VERT")?;
    let urgent = atom("_NET_WM_STATE_DEMANDS_ATTENTION")?;
    let mut ignored_ids = HashMap::new();
    for name in IGNORED_TYPES {
        ignored_ids.insert(atom(&format!("_NET_WM_WINDOW_TYPE_{name}"))?, name);
    }
    let stacking = crate::dock::x11::get_property_u32s(root, client_list_stacking)?;
    let listed = crate::dock::x11::get_property_u32s(root, client_list)?;
    let ewmh = stacking.is_some() || listed.is_some();
    let moveresize = atom("_NET_MOVERESIZE_WINDOW")?;
    CAN_PLACE.store(ewmh && get_u32s(root, atom("_NET_SUPPORTED")?).contains(&moveresize), Ordering::Relaxed);
    let current_desktop = crate::dock::x11::get_property_u32s(root, net_current_desktop)?.and_then(|v| v.first().copied());
    let mut ids: Vec<u32> = if let Some(s) = stacking {
        s.into_iter().rev().collect()
    } else if let Some(l) = listed {
        l.into_iter().rev().collect()
    } else {
        let children = conn.query_tree(root)?.reply()?.children;
        children.into_iter().rev().collect()
    };
    ids.retain(|&id| id != 0 && id != root);
    let mut facts = Vec::with_capacity(ids.len());
    let mut placements = Vec::new();
    for id in ids {
        let Some(attrs) = conn.get_window_attributes(id).ok().and_then(|c| c.reply().ok()) else { continue };
        let title = get_text(id, net_wm_name).or_else(|| get_text(id, u32::from(AtomEnum::WM_NAME))).unwrap_or_default();
        let class = crate::dock::x11::get_property_bytes(id, u32::from(AtomEnum::WM_CLASS), u32::from(AtomEnum::ANY))
            .ok()
            .flatten()
            .map(|b| crate::dock::x11::parse_wm_class(&b))
            .filter(|(i, c)| !i.is_empty() || !c.is_empty());
        if !ewmh && class.is_none() && title.is_empty() {
            continue;
        }
        let states = get_u32s(id, net_wm_state);
        let pid = get_u32s(id, net_wm_pid).first().copied().unwrap_or(0);
        let mut minimized = states.contains(&hidden);
        if get_u32s(id, wm_state).first().copied() == Some(3) {
            minimized = true;
        }
        if !ewmh && attrs.map_state != MapState::VIEWABLE {
            minimized = true;
        }
        let exe = if pid != 0 { process_exe_path(pid) } else { None };
        let types: Vec<String> = get_u32s(id, net_wm_window_type)
            .into_iter()
            .filter_map(|t| ignored_ids.get(&t).map(|n| format!("_NET_WM_WINDOW_TYPE_{n}")))
            .collect();
        let desktop = get_u32s(id, net_wm_desktop).first().copied();
        if !attrs.override_redirect && !states.contains(&skip_taskbar) && types.is_empty() {
            // X11 positions are relative to the window manager's frame.
            // Translate the client origin back to the shared root (#4875).
            let rect = (|| {
                let geometry = conn.get_geometry(id).ok()?;
                let translate = conn.translate_coordinates(id, root, 0, 0).ok()?;
                let (g, top) = (geometry.reply().ok()?, translate.reply().ok()?);
                Some(crate::dock::Rect::from_xywh(top.dst_x.into(), top.dst_y.into(), g.width.into(), g.height.into()))
            })();
            let here = desktop.is_none_or(|d| d == u32::MAX || current_desktop.is_none_or(|c| d == c));
            placements.push(crate::dock::placement::Window {
                id: id as isize, rect, output: None, active: false, attention: states.contains(&urgent),
                maximized: states.contains(&horizontal) && states.contains(&vertical),
                fullscreen: states.contains(&full),
                elsewhere: !here,
                visible: here && !minimized && attrs.map_state == MapState::VIEWABLE,
            });
        }
        facts.push(WindowFacts {
            id: id as isize,
            title,
            pid,
            exe,
            app_id: None,
            wm_class: class,
            minimized,
            skip_taskbar: states.contains(&skip_taskbar),
            window_types: types,
            desktop,
            override_redirect: attrs.override_redirect,
        });
    }
    let classes: HashMap<isize, (String, String)> = facts.iter().filter_map(|f| f.wm_class.clone().map(|c| (f.id, c))).collect();
    let tasks = select_tasks(facts, current_desktop, all_desktops);
    let task_ids: Vec<u32> = tasks.iter().map(|t| t.hwnd as u32).collect();
    let foreground = active_window(conn, root, net_active_window, &task_ids);
    for window in &mut placements { window.active = window.id == foreground; }
    if !super::gnome_dock() && crate::dock::zoomwatch::watches_pointer() {
        let pointer = conn.query_pointer(root).ok().and_then(|c| c.reply().ok())
            .filter(|p| p.same_screen).map(|p| (p.root_x.into(), p.root_y.into(), p.mask.bits() & 0x1f00 != 0));
        crate::dock::zoomwatch::update_pointer(pointer);
    }
    crate::dock::placement::publish(placements, false);
    Ok(Snap { tasks, classes, foreground })
}


fn valid_xid(hwnd: isize) -> Option<u32> {
    if hwnd <= 0 { return None }
    u32::try_from(hwnd).ok().filter(|&id| id != 0)
}

fn window_alive(conn: &x11rb::rust_connection::RustConnection, win: u32) -> bool {
    conn.get_window_attributes(win).ok().and_then(|c| c.reply().ok()).is_some()
}

/// Whether a window manager that speaks EWMH is managing this screen.
fn ewmh_present(root: u32) -> bool {
    let check = crate::dock::x11::atom("_NET_SUPPORTING_WM_CHECK").ok();
    if let Some(atom) = check
        && crate::dock::x11::get_property_u32s(root, atom).ok().flatten().is_some_and(|v| !v.is_empty())
    {
        return true;
    }
    let list = crate::dock::x11::atom("_NET_CLIENT_LIST").ok();
    list.is_some_and(|atom| crate::dock::x11::get_property_bytes(root, atom, u32::from(AtomEnum::ANY)).ok().flatten().is_some())
}

// The cached display area predates our own dock strut, so positioning the
// dock does not subtract it twice. Fitting another app needs the current
// set of struts on its desktop, including ours (#4875).
fn usable(screen: crate::dock::Rect, areas: &[u32], desktop: u32) -> crate::dock::Rect {
    let Some(&[x, y, w, h]) = areas.chunks_exact(4).nth(desktop as usize) else { return screen };
    let (Ok(w), Ok(h)) = (i32::try_from(w), i32::try_from(h)) else { return screen };
    let (x, y) = (x as i32, y as i32);
    let left = x.max(screen.left);
    let top = y.max(screen.top);
    let right = x.saturating_add(w).min(screen.right);
    let bottom = y.saturating_add(h).min(screen.bottom);
    if left < right && top < bottom { crate::dock::Rect::new(left, top, right, bottom) } else { screen }
}

/// Keep the window manager's decorations inside the work area too (#4875).
fn client_area(work: crate::dock::Rect, extents: &[u32]) -> crate::dock::Rect {
    let [left, right, top, bottom] = extents else { return work };
    if left.saturating_add(*right) >= work.width().max(0) as u32
        || top.saturating_add(*bottom) >= work.height().max(0) as u32 { return work; }
    crate::dock::Rect::new(work.left + *left as i32, work.top + *top as i32, work.right - *right as i32, work.bottom - *bottom as i32)
}

pub(super) fn place(w: crate::dock::winops::WinRef, target: Option<crate::dock::winmove::Screen>) -> bool {
    use crate::dock::{monitors, placement, winmove, x11};
    let Some(win) = valid_xid(w.hwnd) else { return false };
    let Some(view) = placement::window(w.hwnd) else { return false };
    let Some(frame) = view.rect else { return false };
    if !can_place() || view.fullscreen { return false; }
    let Ok(conn) = x11::conn() else { return false };
    let Ok(pid) = x11::atom("_NET_WM_PID") else { return false };
    if !window_alive(conn, win) || get_u32s(win, pid).first().copied().unwrap_or(0) != w.pid { return false; }
    let Some(on) = monitors::monitor_of_window(w.hwnd) else { return false };
    let Some(from) = winmove::screens().into_iter().find(|s| s.handle == on) else { return false };
    let extents = x11::atom("_NET_FRAME_EXTENTS").map(|a| get_u32s(win, a)).unwrap_or_default();
    let Ok(root) = x11::root_window() else { return false };
    let areas = x11::atom("_NET_WORKAREA").map(|a| get_u32s(root, a)).unwrap_or_default();
    let desktop = x11::atom("_NET_CURRENT_DESKTOP").ok().and_then(|a| get_u32s(root, a).first().copied()).unwrap_or(0);
    let area = |screen: winmove::Screen| usable(screen.work, &areas, desktop);
    let destination = area(target.unwrap_or(from));
    let work = client_area(destination, &extents);
    let to = match target {
        Some(t) if t.handle != on => winmove::moved_rect(frame, client_area(area(from), &extents), work),
        Some(_) => return true,
        None if view.maximized => return true,
        None => winmove::fitted_rect(frame, work),
    };
    if frame == to { return true; }
    let Ok(kind) = x11::atom("_NET_MOVERESIZE_WINDOW") else { return false };
    let maximize = |enable: bool| -> anyhow::Result<()> {
        x11::send_root_message(win, x11::atom("_NET_WM_STATE")?, [
            u32::from(enable), x11::atom("_NET_WM_STATE_MAXIMIZED_HORZ")?, x11::atom("_NET_WM_STATE_MAXIMIZED_VERT")?, 2, 0,
        ])
    };
    if view.maximized && maximize(false).is_err() { return false; }
    // With StaticGravity Openbox adds the original client border, now
    // hidden behind its frame. NorthWestGravity takes the frame origin.
    let x = to.left - (work.left - destination.left);
    let y = to.top - (work.top - destination.top);
    let sent = x11::send_root_message(win, kind, [1 | (15 << 8) | (2 << 12), x as u32, y as u32, to.width() as u32, to.height() as u32]);
    if view.maximized { let _ = maximize(true); }
    sent.is_ok()
}

/// Brings an X11 window to the front: asks an EWMH window manager, else maps, raises and focuses it directly.
pub(super) fn activate_window(hwnd: isize) -> bool {
    let Some(win) = valid_xid(hwnd) else { return false };
    let Ok(conn) = crate::dock::x11::conn() else { return false };
    let Ok(root) = crate::dock::x11::root_window() else { return false };
    if !window_alive(conn, win) {
        return false;
    }
    if ewmh_present(root) {
        let Ok(kind) = crate::dock::x11::atom("_NET_ACTIVE_WINDOW") else { return false };
        return crate::dock::x11::send_root_message(win, kind, [2, 0, 0, 0, 0]).is_ok();
    }
    let aux = ConfigureWindowAux::new().stack_mode(StackMode::ABOVE);
    let ok = x11rb::protocol::xproto::map_window(conn, win).is_ok()
        && x11rb::protocol::xproto::configure_window(conn, win, &aux).is_ok()
        && x11rb::protocol::xproto::set_input_focus(conn, InputFocus::POINTER_ROOT, win, x11rb::CURRENT_TIME).is_ok();
    if ok {
        let _ = conn.flush();
    }
    ok
}

/// Minimises an X11 window: asks an EWMH window manager (`WM_CHANGE_STATE` IconicState), else unmaps it.
pub(super) fn minimize_window(hwnd: isize) -> bool {
    let Some(win) = valid_xid(hwnd) else { return false };
    let Ok(conn) = crate::dock::x11::conn() else { return false };
    let Ok(root) = crate::dock::x11::root_window() else { return false };
    if !window_alive(conn, win) {
        return false;
    }
    if ewmh_present(root) {
        let Ok(kind) = crate::dock::x11::atom("WM_CHANGE_STATE") else { return false };
        return crate::dock::x11::send_root_message(win, kind, [3, 0, 0, 0, 0]).is_ok();
    }
    let ok = x11rb::protocol::xproto::unmap_window(conn, win).is_ok();
    if ok {
        let _ = conn.flush();
    }
    ok
}

/// Asks an X11 window to close: an EWMH window manager gets `_NET_CLOSE_WINDOW`, else the window gets `WM_DELETE_WINDOW`
/// when it says it handles it. Never kills the client behind its back, and only acts on a window the task list saw.
pub(super) fn close_window(hwnd: isize) -> bool {
    let Some(win) = valid_xid(hwnd) else { return false };
    if super::cached_window(hwnd).is_none() {
        return false;
    }
    let Ok(conn) = crate::dock::x11::conn() else { return false };
    let Ok(root) = crate::dock::x11::root_window() else { return false };
    if !window_alive(conn, win) {
        return false;
    }
    if ewmh_present(root) {
        let Ok(kind) = crate::dock::x11::atom("_NET_CLOSE_WINDOW") else { return false };
        return crate::dock::x11::send_root_message(win, kind, [0, 2, 0, 0, 0]).is_ok();
    }
    let (Ok(protocols_atom), Ok(delete_atom)) = (crate::dock::x11::atom("WM_PROTOCOLS"), crate::dock::x11::atom("WM_DELETE_WINDOW")) else {
        return false;
    };
    let protocols = crate::dock::x11::get_property_u32s(win, protocols_atom).ok().flatten().unwrap_or_default();
    if !protocols.contains(&delete_atom) {
        return false;
    }
    let event = ClientMessageEvent::new(32, win, protocols_atom, [delete_atom, x11rb::CURRENT_TIME, 0, 0, 0]);
    let ok = x11rb::protocol::xproto::send_event(conn, false, win, EventMask::NO_EVENT, event).is_ok();
    if ok {
        let _ = conn.flush();
    }
    ok
}

/// Reads the X11 task list, returning an empty snapshot (and logging at debug) when X11 cannot be read.
pub(super) fn snapshot(all_desktops: bool) -> Snap {
    match snapshot_inner(all_desktops) {
        Ok(s) => s,
        Err(e) => {
            log::debug!("dock: cannot read the X11 window list: {e:#}");
            crate::dock::placement::publish(Vec::new(), false);
            crate::dock::zoomwatch::update_pointer(None);
            Snap { tasks: Vec::new(), classes: HashMap::new(), foreground: 0 }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fact(id: isize, title: &str, desktop: Option<u32>, app_id: Option<&str>, skip: bool, override_redirect: bool, types: Vec<&str>) -> WindowFacts {
        WindowFacts {
            id,
            title: title.into(),
            desktop,
            app_id: app_id.map(str::to_string),
            skip_taskbar: skip,
            override_redirect,
            window_types: types.into_iter().map(str::to_string).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn fitting_uses_the_current_desktops_dock_reservation_on_the_target_screen() {
        let screen = crate::dock::Rect::new(1400, 0, 2800, 998);
        let areas = [0, 0, 2800, 998, 0, 20, 2800, 899];
        assert_eq!(usable(screen, &areas, 1), crate::dock::Rect::new(1400, 20, 2800, 919));
        assert_eq!(usable(screen, &areas, 0), screen);
        assert_eq!(usable(screen, &areas, u32::MAX), screen);
        assert_eq!(usable(screen, &[0, 0, 900, 680], 0), screen);
    }

    #[test]
    fn fitting_includes_frame_extents_and_rejects_impossible_ones() {
        let work = crate::dock::Rect::new(-1200, 24, 0, 700);
        assert_eq!(client_area(work, &[3, 4, 20, 5]), crate::dock::Rect::new(-1197, 44, -4, 695));
        assert_eq!(client_area(work, &[u32::MAX, 2, 3, 4]), work);
        assert_eq!(client_area(work, &[]), work);
    }

    #[test]
    fn focus_fallback_ignores_root_and_pointer_root() {
        assert!(!focus_is_window(0, 0x100));
        assert!(!focus_is_window(1, 0x100));
        assert!(!focus_is_window(0x100, 0x100));
        assert!(focus_is_window(0x200, 0x100));
    }

    #[test]
    fn select_tasks_filters_skip_taskbar_dock_utility_and_other_desktops() {
        let facts = vec![
            fact(1, "keep", None, None, false, false, vec![]),
            fact(2, "skip", None, None, true, false, vec![]),
            fact(3, "dock", None, None, false, false, vec!["_NET_WM_WINDOW_TYPE_DOCK"]),
            fact(4, "utility", None, None, false, false, vec!["_NET_WM_WINDOW_TYPE_UTILITY"]),
            fact(5, "other", Some(2), None, false, false, vec![]),
            fact(6, "sticky", Some(0xFFFF_FFFF), None, false, false, vec![]),
            fact(7, "fallback", Some(1), None, false, false, vec![]),
        ];
        let got = select_tasks(facts.clone(), Some(1), false);
        assert_eq!(got.iter().map(|t| t.hwnd).collect::<Vec<_>>(), [1, 6, 7]);
        let all = select_tasks(facts, Some(1), true);
        assert_eq!(all.iter().map(|t| t.hwnd).collect::<Vec<_>>(), [1, 5, 6, 7]);
    }

    #[test]
    fn select_tasks_carries_the_window_fields_in_the_order_given() {
        let mut f = fact(10, "term", Some(1), None, false, false, vec![]);
        f.pid = 42;
        f.exe = Some("/usr/bin/foot".into());
        f.app_id = Some("foot.desktop".into());
        f.minimized = true;
        let got = select_tasks(vec![f], Some(1), false);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].hwnd, 10);
        assert_eq!(got[0].title, "term");
        assert_eq!(got[0].pid, 42);
        assert_eq!(got[0].exe.as_deref(), Some(std::path::Path::new("/usr/bin/foot")));
        assert_eq!(got[0].app_id.as_deref(), Some("foot.desktop"));
        assert!(got[0].minimized);
    }
}
