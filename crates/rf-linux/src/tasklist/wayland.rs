//! Wayland open windows through wlr-foreign-toplevel-management, and the actions on them.
//!
//! One background thread owns the Wayland connection and event queue: it binds `zwlr_foreign_toplevel_manager_v1` and
//! `wl_seat`, applies the toplevel title/app_id/state/done/closed events to a live list and publishes a copy for the task
//! list; requests (activate, minimize, close) arrive on a channel. When the compositor has no such global, or the connection
//! fails, the list stays empty. Plasma uses KWin scripting. On GNOME, an optional extension supplements XWayland.

mod bridge;
mod sway;
pub use sway::set_sway_scratchpad;
pub(super) use bridge::stop as stop_script;

use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::fd::AsRawFd;
use std::sync::{Arc, Mutex, OnceLock};

use crossbeam_channel::{Receiver, Sender, TryRecvError};
use rf_core::desktop::cover::showdesktop;
use wayland_client::backend::WaylandError;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_handle_v1::{Event as HandleEvent, ZwlrForeignToplevelHandleV1};
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_manager_v1::{self, Event as ManagerEvent, ZwlrForeignToplevelManagerV1};

use super::Task;

/// The task-list backend is Wayland when `WAYLAND_DISPLAY` names a non-empty socket.
pub(crate) fn uses_wayland(wayland_display: Option<&OsStr>) -> bool {
    wayland_display.is_some_and(|v| !v.is_empty())
}

/// The dock needs a panel surface, not just a regular Wayland toplevel (#4875).
/// Check the registry once, before GPUI starts. Never take its inherited socket.
pub(super) fn has_layer_shell() -> Option<bool> {
    if std::env::var_os("WAYLAND_SOCKET").is_some() {
        return None;
    }
    let conn = Connection::connect_to_env().ok()?;
    let (globals, _queue) = registry_queue_init::<State>(&conn).ok()?;
    Some(globals.contents().with_list(|list| list.iter().any(|g| g.interface == "zwlr_layer_shell_v1")))
}

/// One open Wayland toplevel as the task list sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WaylandWindow {
    pub id: isize,
    pub title: String,
    pub app_id: Option<String>,
    pub minimized: bool,
    pub activated: bool,
    pub placement: Placement,
}

// Older versions of the GNOME extension send no placement data. The
// window list must still work until the user starts a new session (#4875).
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Placement {
    pid: u32,
    minimizable: bool,
    stacking: i32,
    movable: bool,
    fit: bool,
    #[serde(skip)]
    obscured: bool,
    frame: Option<[i32; 4]>,
    #[serde(skip)]
    origin: Option<(i32, i32)>,
    #[serde(skip)]
    output_name: Option<String>,
    maximized: bool,
    fullscreen: bool,
    attention: bool,
    elsewhere: bool,
}

fn frame_rect([x, y, w, h]: [i32; 4]) -> Option<crate::dock::Rect> {
    if !(1..=131072).contains(&w) || !(1..=131072).contains(&h) { return None; }
    Some(crate::dock::Rect::new(x, y, x.checked_add(w)?, y.checked_add(h)?))
}

impl Placement {
    fn output(&self, displays: &[crate::dock::monitors::Display]) -> Option<crate::dock::Rect> {
        if let [one] = displays { return Some(one.info.rect); }
        if let Some(name) = &self.output_name {
            return displays.iter().find(|d| d.name == *name).map(|d| d.info.rect);
        }
        let origin = self.origin?;
        displays.iter().map(|d| d.info.rect).find(|r| (r.left, r.top) == origin)
    }

    fn rect(&self, output: Option<crate::dock::Rect>) -> Option<crate::dock::Rect> {
        if let Some(frame) = self.frame { return frame_rect(frame); }
        // An ordinary wlr toplevel need not cover the dock on its output.
        if self.maximized || self.fullscreen { output } else { None }
    }
}

impl WaylandWindow {
    fn new(id: u32) -> Self {
        WaylandWindow { id: id as isize, title: String::new(), app_id: None, minimized: false, activated: false, placement: Placement::default() }
    }
}

/// The toplevel states in a `state` event on the wire: an array of native-endian 32-bit values (0 maximized, 1 minimized,
/// 2 activated, 3 fullscreen). Shorter slices are the values padded with zero bytes, as the pure tests give them.
pub(crate) fn flags_from_state(bytes: &[u8]) -> (bool, bool, bool, bool) {
    let mut flags = (false, false, false, false);
    let mut rest = bytes;
    while !rest.is_empty() {
        let n = rest.len().min(4);
        let mut buf = [0u8; 4];
        buf[..n].copy_from_slice(&rest[..n]);
        let value = u32::from_ne_bytes(buf);
        match value {
            0 => flags.0 = true,
            1 => flags.1 = true,
            2 => flags.2 = true,
            3 => flags.3 = true,
            _ => {}
        }
        rest = &rest[n..];
    }
    flags
}

/// The taskbar entry of a Wayland toplevel: the opaque handle id, its title and app id, and whether it is minimized.
pub(crate) fn toplevel_task(w: &WaylandWindow) -> Task {
    Task {
        hwnd: w.id,
        title: w.title.clone(),
        pid: w.placement.pid,
        exe: None,
        app_id: w.app_id.clone(),
        minimized: w.minimized,
        relaunch: None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WaylandCommand {
    Activate(u32),
    Minimize(u32, bool),
    Close(u32),
    Place(u32, Option<(i32, i32)>),
    Notifications,
}

struct WaylandShared {
    windows: Arc<Mutex<HashMap<u32, WaylandWindow>>>,
    commands: Sender<WaylandCommand>,
}

/// The one Wayland task-list connection, started on first use. A failed start is remembered (the list is empty).
fn shared() -> Option<&'static WaylandShared> {
    static SHARED: OnceLock<Option<WaylandShared>> = OnceLock::new();
    SHARED
        .get_or_init(|| {
            let windows = Arc::new(Mutex::new(HashMap::new()));
            let (tx, rx) = crossbeam_channel::unbounded();
            let thread_windows = Arc::clone(&windows);
            let spawned = std::thread::Builder::new().name("rf-linux-wayland".into()).spawn(move || {
                if let Err(e) = run(thread_windows, rx) {
                    log::debug!("tasklist: Wayland window list is unavailable: {e:#}");
                }
            });
            if let Err(e) = spawned {
                log::debug!("tasklist: cannot start the Wayland window thread: {e}");
                return None;
            }
            // The task watcher picks up the initial snapshot. Never wait for the
            // compositor (or the session bus) on the first read from the UI.
            Some(WaylandShared { windows, commands: tx })
        })
        .as_ref()
}

fn listed(wins: &[&WaylandWindow], all_desktops: bool) -> (Vec<Task>, isize) {
    let foreground = wins.iter().find(|w| w.activated && !w.placement.elsewhere && !w.minimized).map_or(0, |w| w.id);
    let tasks = wins.iter().copied().filter(|w| all_desktops || !w.placement.elsewhere).map(toplevel_task).collect();
    (tasks, foreground)
}

/// Keep all placements for changes of workspace, even when this dock only lists local windows (#4875).
pub(super) fn snapshot(all_desktops: bool) -> (Vec<Task>, isize) {
    let Some(shared) = shared() else { return (Vec::new(), 0) };
    let map = shared.windows.lock().unwrap_or_else(|p| p.into_inner());
    let mut wins: Vec<&WaylandWindow> = map.values().collect();
    wins.sort_by_key(|w| w.id);
    let displays = crate::dock::system::cached_displays();
    let offset = if super::gnome_dock() { super::NATIVE } else { 0 };
    let placements = wins.iter().map(|w| {
        let output = w.placement.output(&displays);
        crate::dock::placement::Window {
            id: offset + w.id,
            rect: w.placement.rect(output),
            output,
            active: w.activated,
            visible: !w.minimized && !w.placement.elsewhere && !w.placement.obscured,
            elsewhere: w.placement.elsewhere,
            maximized: w.placement.maximized,
            fullscreen: w.placement.fullscreen,
            attention: w.placement.attention,
        }
    }).collect();
    let listing = listed(&wins, all_desktops);
    drop(map);
    crate::dock::placement::publish(placements, true);
    listing
}

fn window_id(hwnd: isize) -> Option<u32> {
    if hwnd <= 0 { return None }
    u32::try_from(hwnd).ok().filter(|&id| id != 0)
}

fn send_command(id: u32, make: impl FnOnce(u32) -> WaylandCommand) -> bool {
    let Some(shared) = shared() else { return false };
    let present = {
        let map = shared.windows.lock().unwrap_or_else(|p| p.into_inner());
        map.contains_key(&id)
    };
    present && shared.commands.send(make(id)).is_ok()
}

pub(crate) fn has_date_menu() -> bool {
    bridge::has_date_menu()
}

pub(crate) fn toggle_date_menu() -> bool {
    has_date_menu() && shared().is_some_and(|w| w.commands.send(WaylandCommand::Notifications).is_ok())
}

// On KWin 6 showDesktop also hides the layer-shell dock, including the
// strip that would bring the windows back. Apply the Windows toggle to
// the current workspace's normal windows through our KWin script (#4875).
fn desktop_action(state: &mut showdesktop::State, windows: &HashMap<u32, WaylandWindow>) -> showdesktop::Action {
    let mut local: Vec<_> = windows.values().filter(|w| !w.placement.elsewhere && (w.placement.minimizable || w.minimized)).collect();
    // Pressing the strip can take focus before the click arrives. KWin's
    // stacking order still tells us which window was in front (#4875).
    local.sort_by_key(|w| (!w.activated, std::cmp::Reverse((w.placement.stacking, w.id))));
    let now: Vec<_> = local.iter().map(|w| showdesktop::Now {
        hwnd: w.id, exists: true, minimized: w.minimized,
    }).collect();
    let z: Vec<_> = local.iter().map(|w| showdesktop::Win {
        hwnd: w.id, visible: true, cloaked: false, tool_window: false, minimizable: w.placement.minimizable,
        minimized: w.minimized, ours: false, shell: false, speck: false,
    }).collect();
    state.toggle_show_desktop(&z, &now)
}

pub(crate) fn toggle_plasma_desktop() {
    static DESKTOP: OnceLock<Mutex<showdesktop::State>> = OnceLock::new();
    let Some(shared) = shared() else { return };
    let mut state = DESKTOP.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner());
    let action = desktop_action(&mut state, &shared.windows.lock().unwrap_or_else(|p| p.into_inner()));
    match action {
        showdesktop::Action::Minimize { windows, .. } => for id in windows { minimize_window(id); },
        showdesktop::Action::Restore { windows, .. } => for id in windows { activate_window(id); },
        showdesktop::Action::Nothing => {}
    }
}

pub(super) fn activate_window(hwnd: isize) -> bool {
    window_id(hwnd).is_some_and(|id| send_command(id, WaylandCommand::Activate))
}

pub(super) fn minimize_window(hwnd: isize) -> bool {
    window_id(hwnd).is_some_and(|id| send_command(id, |id| WaylandCommand::Minimize(id, true)))
}

pub(super) fn close_window(hwnd: isize) -> bool {
    window_id(hwnd).is_some_and(|id| send_command(id, WaylandCommand::Close))
}

pub(super) fn move_actions(hwnd: isize) -> (bool, bool) {
    let Some(id) = window_id(hwnd) else { return (false, false) };
    let Some(shared) = shared() else { return (false, false) };
    let map = shared.windows.lock().unwrap_or_else(|p| p.into_inner());
    map.get(&id).map_or((false, false), |w| (w.placement.movable, w.placement.fit))
}

pub(super) fn place(hwnd: isize, target: Option<crate::dock::Rect>) -> bool {
    let (can_move, can_fit) = move_actions(hwnd);
    if !target.map_or(can_fit, |_| can_move) { return false; }
    let centre = target.map(|r| (r.left.midpoint(r.right), r.top.midpoint(r.bottom)));
    window_id(hwnd).is_some_and(|id| send_command(id, |id| WaylandCommand::Place(id, centre)))
}

// GPUI uses a DNS namespace UUID v5 for the wl_output name. A proxy id
// is local to a connection and the coordinates can all be zero (#4875).
fn display_name(name: &str) -> String {
    use sha1::{Digest, Sha1};
    let dns = 0x6ba7b810_9dad_11d1_80b4_00c04fd430c8u128.to_be_bytes();
    let digest = Sha1::new().chain_update(dns).chain_update(name.as_bytes()).finalize();
    let mut uuid = [0u8; 16];
    uuid.copy_from_slice(&digest[..16]);
    uuid[6] = (uuid[6] & 0x0f) | 0x50;
    uuid[8] = (uuid[8] & 0x3f) | 0x80;
    format!("wayland-{:032x}", u128::from_be_bytes(uuid))
}

struct Output {
    proxy: WlOutput,
    name: Option<String>,
    position: Option<(i32, i32)>,
    scale: i32,
}

impl Output {
    fn origin(&self) -> Option<(i32, i32)> {
        let (x, y) = self.position?;
        let scaled = |p: i32| (p as f32 / self.scale.max(1) as f32).round() as i32;
        Some((scaled(x), scaled(y)))
    }
}

struct State {
    shared: Arc<Mutex<HashMap<u32, WaylandWindow>>>,
    live: HashMap<u32, WaylandWindow>,
    handles: HashMap<u32, ZwlrForeignToplevelHandleV1>,
    outputs: HashMap<u32, Output>,
    entered: HashMap<u32, Vec<u32>>,
    seat: Option<WlSeat>,
    finished: bool,
}

impl State {
    fn new(shared: Arc<Mutex<HashMap<u32, WaylandWindow>>>, seat: Option<WlSeat>) -> Self {
        State { shared, live: HashMap::new(), handles: HashMap::new(), outputs: HashMap::new(), entered: HashMap::new(), seat, finished: false }
    }

    fn bind_output(&mut self, registry: &WlRegistry, name: u32, version: u32, qh: &QueueHandle<Self>) {
        let proxy = registry.bind(name, version.min(4), qh, name);
        self.outputs.insert(name, Output { proxy, name: None, position: None, scale: 1 });
    }

    fn publish(&self) {
        let mut shared = self.shared.lock().unwrap_or_else(|p| p.into_inner());
        shared.clear();
        shared.extend(self.live.iter().map(|(k, v)| {
            let mut w = v.clone();
            if let Some(output) = self.entered.get(k).and_then(|ids| ids.iter().rev().find_map(|id| self.outputs.get(id))) {
                w.placement.origin = output.origin();
                w.placement.output_name = output.name.clone();
            }
            (*k, w)
        }));
    }

    fn add_toplevel(&mut self, handle: &ZwlrForeignToplevelHandleV1) {
        let id = handle.id().protocol_id();
        self.handles.insert(id, handle.clone());
        self.live.entry(id).or_insert_with(|| WaylandWindow::new(id));
    }

    fn window_mut(&mut self, id: u32) -> &mut WaylandWindow {
        self.live.entry(id).or_insert_with(|| WaylandWindow::new(id))
    }

    fn remove_toplevel(&mut self, id: u32) {
        self.entered.remove(&id);
        self.handles.remove(&id);
        self.live.remove(&id);
        self.publish();
    }

    fn apply_command(&mut self, command: WaylandCommand) {
        match command {
            WaylandCommand::Activate(id) => {
                if let Some(handle) = self.handles.get(&id) {
                    if let Some(seat) = &self.seat {
                        handle.activate(seat);
                    } else {
                        log::debug!("tasklist: Wayland has no seat to activate a window with");
                    }
                }
            }
            WaylandCommand::Minimize(id, minimize) => {
                let current = self.live.get(&id).map(|w| w.minimized).unwrap_or(false);
                if let Some(handle) = self.handles.get(&id) {
                    if minimize && !current {
                        handle.set_minimized();
                    } else if !minimize && current {
                        handle.unset_minimized();
                    }
                }
            }
            WaylandCommand::Notifications | WaylandCommand::Place(..) => {} // No wlr requests for these.
            WaylandCommand::Close(id) => {
                if let Some(handle) = self.handles.get(&id) {
                    handle.close();
                }
            }
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self,
        proxy: &WlRegistry,
        event: wl_registry::Event,
        _data: &GlobalListContents,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { name, interface, version } if interface == "wl_output" => {
                state.bind_output(proxy, name, version, qh);
            }
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(output) = state.outputs.remove(&name) {
                    if output.proxy.version() >= 3 { output.proxy.release(); }
                    for ids in state.entered.values_mut() { ids.retain(|id| *id != name); }
                    state.publish();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, u32> for State {
    fn event(state: &mut Self, _: &WlOutput, event: wl_output::Event, name: &u32, _: &Connection, _: &QueueHandle<Self>) {
        let Some(output) = state.outputs.get_mut(name) else { return };
        match event {
            wl_output::Event::Geometry { x, y, .. } => output.position = Some((x, y)),
            wl_output::Event::Name { name } => output.name = Some(display_name(&name)),
            wl_output::Event::Scale { factor } => output.scale = factor,
            wl_output::Event::Done => state.publish(),
            _ => {}
        }
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(_state: &mut Self, _proxy: &WlSeat, _event: wl_seat::Event, _data: &(), _conn: &Connection, _qh: &QueueHandle<Self>) {}
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrForeignToplevelManagerV1,
        event: ManagerEvent,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            ManagerEvent::Toplevel { toplevel } => state.add_toplevel(&toplevel),
            ManagerEvent::Finished => state.finished = true,
            _ => {}
        }
    }

    wayland_client::event_created_child!(State, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        proxy: &ZwlrForeignToplevelHandleV1,
        event: HandleEvent,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let id = proxy.id().protocol_id();
        match event {
            HandleEvent::Title { title } => state.window_mut(id).title = title,
            HandleEvent::OutputEnter { output } => {
                if let Some(&name) = output.data::<u32>() {
                    let ids = state.entered.entry(id).or_default();
                    if !ids.contains(&name) { ids.push(name); }
                }
            }
            HandleEvent::OutputLeave { output } => {
                if let (Some(name), Some(ids)) = (output.data::<u32>(), state.entered.get_mut(&id)) {
                    ids.retain(|id| id != name);
                }
            }
            HandleEvent::AppId { app_id } => {
                state.window_mut(id).app_id = (!app_id.is_empty()).then_some(app_id);
            }
            HandleEvent::State { state: bytes } => {
                let (maximized, minimized, activated, fullscreen) = flags_from_state(&bytes);
                let w = state.window_mut(id);
                w.placement.maximized = maximized;
                w.placement.fullscreen = fullscreen;
                w.minimized = minimized;
                w.activated = activated;
            }
            HandleEvent::Done => state.publish(),
            HandleEvent::Closed => {
                proxy.destroy();
                state.remove_toplevel(id);
            }
            _ => {}
        }
    }
}

fn run(
    shared: Arc<Mutex<HashMap<u32, WaylandWindow>>>,
    commands: Receiver<WaylandCommand>,
) -> anyhow::Result<()> {
    if super::gnome_dock() {
        return bridge::run(shared, commands, true);
    }
    if super::sway_session() && std::env::args_os().nth(1).as_deref() == Some(OsStr::new("--dock"))
        && let Some(path) = std::env::var_os("SWAYSOCK")
    {
        match sway::run(&shared, &commands, std::path::Path::new(&path)) {
            Ok(()) => return Ok(()),
            Err(e) => log::debug!("tasklist: falling back from Sway IPC to wlr-foreign-toplevel: {e:#}"),
        }
        shared.lock().unwrap_or_else(|p| p.into_inner()).clear();
        crate::dock::system::set_wayland_layout(Vec::new());
        // A Sway container number can also be an unrelated wlr handle.
        while commands.try_recv().is_ok() {}
    }
    let conn = Connection::connect_to_env().map_err(|e| anyhow::anyhow!("Wayland connect: {e}"))?;
    let (globals, mut event_queue) = registry_queue_init::<State>(&conn).map_err(|e| anyhow::anyhow!("Wayland registry: {e}"))?;
    let qh = event_queue.handle();
    let seat: Option<WlSeat> = globals.bind(&qh, 1..=3, ()).ok();
    let mut state = State::new(Arc::clone(&shared), seat);
    // The compositor can only send output_enter for outputs already bound.
    globals.contents().with_list(|list| {
        for g in list.iter().filter(|g| g.interface == "wl_output") {
            state.bind_output(globals.registry(), g.name, g.version, &qh);
        }
    });
    let manager: ZwlrForeignToplevelManagerV1 = match globals.bind(&qh, 1..=3, ()) {
        Ok(manager) => manager,
        Err(_) if crate::kio::on_kde() && std::env::args_os().nth(1).as_deref() == Some(OsStr::new("--dock")) => {
            return bridge::run(shared, commands, false);
        }
        Err(e) => anyhow::bail!("no zwlr_foreign_toplevel_manager_v1: {e}"),
    };
    event_queue.roundtrip(&mut state).map_err(|e| anyhow::anyhow!("Wayland roundtrip: {e}"))?;
    state.publish();
    let result = event_loop(&conn, &mut event_queue, &mut state, &commands);
    {
        let mut shared = shared.lock().unwrap_or_else(|p| p.into_inner());
        shared.clear();
    }
    manager.stop();
    let _ = conn.flush();
    result
}

fn event_loop(conn: &Connection, event_queue: &mut EventQueue<State>, state: &mut State, commands: &Receiver<WaylandCommand>) -> anyhow::Result<()> {
    loop {
        loop {
            match commands.try_recv() {
                Ok(cmd) => state.apply_command(cmd),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        }
        if state.finished {
            return Ok(());
        }
        conn.flush().map_err(|e| anyhow::anyhow!("Wayland flush: {e}"))?;
        event_queue.dispatch_pending(state).map_err(|e| anyhow::anyhow!("Wayland dispatch: {e}"))?;
        if let Some(guard) = conn.prepare_read() {
            let fd = guard.connection_fd().as_raw_fd();
            let mut pfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
            let n = unsafe { libc::poll(&mut pfd, 1, 20) };
            if n > 0 {
                if let Err(e) = guard.read() {
                    let would_block = matches!(&e, WaylandError::Io(io) if io.kind() == std::io::ErrorKind::WouldBlock);
                    if !would_block {
                        return Err(anyhow::anyhow!("Wayland read: {e}"));
                    }
                }
            } else if n < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() != std::io::ErrorKind::Interrupted {
                    return Err(anyhow::anyhow!("Wayland poll: {err}"));
                }
            } else {
                drop(guard);
            }
        }
        event_queue.dispatch_pending(state).map_err(|e| anyhow::anyhow!("Wayland dispatch: {e}"))?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn a_non_empty_wayland_display_selects_wayland() {
        assert!(uses_wayland(Some(OsStr::new("wayland-0"))));
        assert!(!uses_wayland(None));
        assert!(!uses_wayland(Some(OsStr::new(""))));
    }

    #[test]
    fn state_flags_name_the_toplevel_states() {
        assert_eq!(flags_from_state(&[0]), (true, false, false, false));
        assert_eq!(flags_from_state(&[1]), (false, true, false, false));
        assert_eq!(flags_from_state(&[2]), (false, false, true, false));
        assert_eq!(flags_from_state(&[3, 0]), (false, false, false, true));
        assert_eq!(flags_from_state(&[]), (false, false, false, false));
        assert_eq!(flags_from_state(&[0, 0, 0, 0, 2, 0, 0, 0]), (true, false, true, false));
    }

    #[test]
    fn a_wlr_output_locates_apps_without_turning_every_window_into_a_cover() {
        use crate::dock::{Rect, monitors::Display, system::MonitorInfo};
        let display = |x| {
            let rect = Rect::new(x, 0, x + 1200, 800);
            Display { name: x.to_string(), primary: x == 0, info: MonitorInfo { rect, work: rect, dpi: 96, handle: x as isize } }
        };
        let displays = [display(-1200), display(0)];
        let mut placement = Placement::default();
        assert_eq!(placement.output(&displays), None);
        assert_eq!(placement.output(&displays[1..]), Some(displays[1].info.rect));
        placement.origin = Some((-1200, 0));
        let output = placement.output(&displays);
        assert_eq!(output, Some(displays[0].info.rect));
        assert_eq!(placement.rect(output), None);
        placement.fullscreen = true;
        assert_eq!(placement.rect(output), output);
        let mut displays = displays;
        displays[1].name = "wayland-db1cfde6a3075263bfaa7643e0b07250".into();
        placement.output_name = Some(display_name("HEADLESS-2"));
        assert_eq!(placement.output(&displays), Some(displays[1].info.rect));
    }

    #[test]
    fn showing_the_plasma_desktop_restores_only_our_windows_with_the_active_one_last() {
        let mut state = showdesktop::State::default();
        let mut windows: HashMap<_, _> = (1..=6).map(|id| {
            let mut w = WaylandWindow::new(id);
            w.placement.minimizable = id != 3;
            w.activated = id == 1;
            w.minimized = id == 4;
            w.placement.elsewhere = id == 5;
            (id, w)
        }).collect();
        assert_eq!(desktop_action(&mut state, &windows), showdesktop::Action::Minimize {
            windows: vec![1, 6, 2], raise_desktop: true,
        });
        for id in [1, 2, 6] { windows.get_mut(&id).unwrap().minimized = true; }
        windows.remove(&6);
        assert_eq!(desktop_action(&mut state, &windows), showdesktop::Action::Restore {
            windows: vec![2, 1], lower_desktop: true,
        });
    }

    #[test]
    fn the_desktop_strip_restores_the_stack_even_if_it_took_focus() {
        let mut state = showdesktop::State::default();
        let mut windows: HashMap<_, _> = [(1, 3), (10, 4), (11, 2)].into_iter().map(|(id, stacking)| {
            let mut w = WaylandWindow::new(id);
            w.placement.minimizable = true;
            w.placement.stacking = stacking;
            (id, w)
        }).collect();
        assert_eq!(desktop_action(&mut state, &windows), showdesktop::Action::Minimize {
            windows: vec![10, 1, 11], raise_desktop: true,
        });
        for w in windows.values_mut() {
            w.minimized = true;
            w.placement.stacking = 0;
        }
        assert_eq!(desktop_action(&mut state, &windows), showdesktop::Action::Restore {
            windows: vec![11, 1, 10], lower_desktop: true,
        });
    }

    #[test]
    fn a_minimized_local_window_stays_in_the_list_when_switching_desktops() {
        let mut local = WaylandWindow::new(12);
        local.minimized = true;
        let mut remote = WaylandWindow::new(15);
        remote.activated = true;
        remote.placement.elsewhere = true;
        let (tasks, active) = listed(&[&local, &remote], false);
        assert_eq!(tasks, [toplevel_task(&local)]);
        assert_eq!(active, 0);
        assert_eq!(listed(&[&local, &remote], true).0.len(), 2);
        remote.placement.elsewhere = false;
        local.placement.elsewhere = true;
        assert_eq!(listed(&[&local, &remote], false), (vec![toplevel_task(&remote)], 15));
    }

    #[test]
    fn a_toplevel_becomes_a_task_with_its_app_id_and_state() {
        let w = WaylandWindow {
            id: 42,
            title: "foot".into(),
            app_id: Some("foot".into()),
            minimized: true,
            activated: false,
            placement: Placement::default(),
        };
        let t = toplevel_task(&w);
        assert_eq!(t.hwnd, 42);
        assert_eq!(t.title, "foot");
        assert_eq!(t.pid, 0);
        assert_eq!(t.exe, None);
        assert_eq!(t.app_id.as_deref(), Some("foot"));
        assert!(t.minimized);
        assert_eq!(t.relaunch, None);
    }
}
