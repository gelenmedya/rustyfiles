//! The dock's open windows and change watch on X11, Wayland and mixed GNOME sessions.
//! The public shape is the same as `rf-win::tasklist`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crossbeam_channel::{RecvTimeoutError, Sender};

mod wayland;
pub use wayland::set_sway_scratchpad;
pub(crate) use wayland::{has_date_menu, toggle_date_menu, toggle_plasma_desktop};
mod x11;

/// Called by the dock's background quit hook. No thread or bus is opened on other desktops.
pub fn stop_dock() {
    wayland::stop_script();
}

/// One taskbar button's window, as the dock sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub hwnd: isize,
    pub title: String,
    pub pid: u32,
    pub exe: Option<PathBuf>,
    pub app_id: Option<String>,
    pub minimized: bool,
    pub relaunch: Option<Relaunch>,
}

/// What a window asks the taskbar to start for it instead of its own program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Relaunch {
    pub program: PathBuf,
    pub args: String,
    pub name: Option<String>,
    pub icon: Option<(PathBuf, i32)>,
}

impl Task {
    pub fn group(&self) -> String {
        match (&self.app_id, &self.exe) {
            (Some(id), _) => id.to_lowercase(),
            (None, Some(exe)) => exe.to_string_lossy().to_lowercase(),
            // Missing credentials do not mean that all unnamed clients are the same application.
            (None, None) if self.pid == 0 => format!("window:{}", self.hwnd),
            (None, None) => format!("pid:{}", self.pid),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub list: bool,
    pub titles: bool,
    pub active: bool,
}

/// A window as the last snapshot saw it: what the menus and previews read without asking X11 on the UI thread.
#[derive(Clone, Debug)]
pub(crate) struct CachedWindow {
    pub pid: u32,
    pub title: String,
    pub minimized: bool,
    pub app_id: Option<String>,
    pub exe: Option<PathBuf>,
    pub wm_class: Option<(String, String)>,
}

/// The window the dock last saw in front (0 when none).
static FOREGROUND: AtomicIsize = AtomicIsize::new(0);
static CACHE: OnceLock<Mutex<HashMap<isize, CachedWindow>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<isize, CachedWindow>> {
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn publish(tasks: &[Task], classes: &HashMap<isize, (String, String)>, foreground: isize) {
    let mut map = HashMap::with_capacity(tasks.len());
    for t in tasks {
        map.insert(
            t.hwnd,
            CachedWindow {
                pid: t.pid,
                title: t.title.clone(),
                minimized: t.minimized,
                app_id: t.app_id.clone(),
                exe: t.exe.clone(),
                wm_class: classes.get(&t.hwnd).cloned(),
            },
        );
    }
    *cache().lock().unwrap_or_else(|p| p.into_inner()) = map;
    FOREGROUND.store(foreground, Ordering::Relaxed);
}

/// The cached state of a window the task list last showed.
pub(crate) fn cached_window(hwnd: isize) -> Option<CachedWindow> {
    cache().lock().unwrap_or_else(|p| p.into_inner()).get(&hwnd).cloned()
}

/// The `WM_CLASS` (instance, class) of a task window, when the last snapshot saw one.
pub(crate) fn window_class(hwnd: isize) -> Option<(String, String)> {
    cached_window(hwnd).and_then(|w| w.wm_class)
}

/// The window in front (opaque id, 0 when none), from the last snapshot.
pub(crate) fn foreground_window() -> isize {
    FOREGROUND.load(Ordering::Relaxed)
}

/// Whether two snapshots differ, and in which of the three ways the UI reacts to.
fn changes_between(prev: &[Task], next: &[Task], prev_foreground: isize, next_foreground: isize) -> Changes {
    let same_ids = prev.len() == next.len()
        && prev.iter().zip(next).all(|(a, b)| a.hwnd == b.hwnd && a.pid == b.pid && a.exe == b.exe && a.app_id == b.app_id);
    let titles = prev.iter().zip(next).any(|(a, b)| a.title != b.title);
    let minimized = prev.iter().zip(next).any(|(a, b)| a.minimized != b.minimized);
    Changes { list: !same_ids, titles, active: minimized || prev_foreground != next_foreground }
}

pub struct TaskWatch {
    stop: Option<Sender<()>>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl Drop for TaskWatch {
    fn drop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
        if let Some(join) = self.join.take()
            && join.thread().id() != std::thread::current().id()
        {
            let _ = join.join();
        }
    }
}

pub fn tasks() -> Vec<Task> {
    tasks_on(false)
}

static XWAYLAND_DOCK: OnceLock<bool> = OnceLock::new();

/// Called only by the dock process before its first window, when both display
/// servers are present. An XWayland dock must use the X11 task list and geometry
/// too. Keep the original environment for the applications it launches.
pub fn dock_needs_xwayland() -> bool {
    *XWAYLAND_DOCK.get_or_init(|| wayland::has_layer_shell() == Some(false))
}

pub fn wayland_session() -> bool {
    !XWAYLAND_DOCK.get().copied().unwrap_or(false) && wayland::uses_wayland(std::env::var_os("WAYLAND_DISPLAY").as_deref())
}

/// Sway does not set XDG_CURRENT_DESKTOP in every session. A nested
/// compositor can inherit SWAYSOCK, so respect a different desktop (#4875).
pub fn sway_session() -> bool {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    wayland_session() && std::env::var_os("SWAYSOCK").is_some_and(|p| std::path::Path::new(&p).is_absolute())
        && (desktop.is_empty() || desktop.split(':').any(|d| d.eq_ignore_ascii_case("sway")))
}

// X11 reserves the high three bits of a resource id. Keep GNOME's native
// windows distinct even when an X client happens to have the same number.
const NATIVE: isize = 1 << 30;

fn gnome_dock() -> bool {
    static GNOME: OnceLock<bool> = OnceLock::new();
    XWAYLAND_DOCK.get() == Some(&true) && *GNOME.get_or_init(|| {
        std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().split(':').any(|s| s.eq_ignore_ascii_case("gnome"))
    })
}

fn native_id(hwnd: isize, wayland: bool, mixed: bool) -> Option<isize> {
    if wayland { Some(hwnd) } else if mixed && hwnd > NATIVE { Some(hwnd - NATIVE) } else { None }
}

/// One read of the current backend's window list: tasks, their X11 `WM_CLASS` map (empty on Wayland) and the foreground id.
fn snapshot_on(all_desktops: bool) -> (Vec<Task>, HashMap<isize, (String, String)>, isize) {
    if wayland_session() {
        let (tasks, foreground) = wayland::snapshot(all_desktops);
        (tasks, HashMap::new(), foreground)
    } else {
        let mut snap = x11::snapshot(all_desktops);
        if gnome_dock() {
            let (mut native, foreground) = wayland::snapshot(all_desktops);
            for task in &mut native {
                task.hwnd += NATIVE;
            }
            if foreground != 0 {
                snap.foreground = NATIVE + foreground;
            }
            snap.tasks.extend(native);
        }
        (snap.tasks, snap.classes, snap.foreground)
    }
}

pub fn tasks_on(all_desktops: bool) -> Vec<Task> {
    let (tasks, classes, foreground) = snapshot_on(all_desktops);
    publish(&tasks, &classes, foreground);
    tasks
}

/// Brings a window to the front. False when it is gone or no window manager can be asked.
pub fn activate_window(hwnd: isize) -> bool {
    if let Some(id) = native_id(hwnd, wayland_session(), gnome_dock()) { wayland::activate_window(id) } else { x11::activate_window(hwnd) }
}

/// Minimises a window. False when it is gone or no window manager can be asked.
pub fn minimize_window(hwnd: isize) -> bool {
    if let Some(id) = native_id(hwnd, wayland_session(), gnome_dock()) { wayland::minimize_window(id) } else { x11::minimize_window(hwnd) }
}

/// Asks a window the task list saw to close. False when it is gone or cannot be asked.
pub fn close_window(hwnd: isize) -> bool {
    if let Some(id) = native_id(hwnd, wayland_session(), gnome_dock()) { wayland::close_window(id) } else { x11::close_window(hwnd) }
}

/// The icon menu must not offer window placement on a compositor that
/// shares only a foreign-toplevel handle. Use the last snapshot (#4875).
pub fn move_actions(hwnd: Option<isize>) -> (bool, bool) {
    let Some(hwnd) = hwnd else {
        let supported = if wayland_session() { crate::dock::system::has_wayland_layout() } else { x11::can_place() };
        return (supported, false);
    };
    if let Some(id) = native_id(hwnd, wayland_session(), gnome_dock()) { return wayland::move_actions(id); }
    let Some(view) = crate::dock::placement::window(hwnd) else { return (false, false) };
    let movable = x11::can_place() && view.rect.is_some() && !view.fullscreen;
    (movable, movable && !view.maximized)
}

pub(crate) fn place_window(w: crate::dock::winops::WinRef, target: Option<crate::dock::winmove::Screen>) -> bool {
    if !w.is_still() { return false; }
    if let Some(id) = native_id(w.hwnd, wayland_session(), gnome_dock()) {
        wayland::place(id, target.map(|s| s.rect))
    } else {
        x11::place(w, target)
    }
}

pub fn grouped(tasks: Vec<Task>) -> Vec<(String, Vec<Task>)> {
    let mut out: Vec<(String, Vec<Task>)> = Vec::new();
    for t in tasks {
        let key = t.group();
        match out.iter_mut().find(|(k, _)| *k == key) {
            Some((_, v)) => v.push(t),
            None => out.push((key, vec![t])),
        }
    }
    out
}

/// The executable of a process (`/proc/<pid>/exe`), with the kernel's `" (deleted)"` suffix removed.
pub fn process_exe_path(pid: u32) -> Option<PathBuf> {
    if pid == 0 {
        return None;
    }
    let path = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    let text = path.to_string_lossy();
    if let Some(stripped) = text.strip_suffix(" (deleted)") {
        return Some(PathBuf::from(stripped));
    }
    Some(path)
}

pub fn icon_resource(_text: &str) -> Option<(PathBuf, i32)> {
    None
}

pub fn style_is_task(has_owner: bool, ex_style: u32) -> bool {
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_APPWINDOW: u32 = 0x0004_0000;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
    let tool = ex_style & WS_EX_TOOLWINDOW != 0;
    let no_activate = ex_style & WS_EX_NOACTIVATE != 0;
    if tool && no_activate {
        return false;
    }
    if ex_style & WS_EX_APPWINDOW != 0 {
        return true;
    }
    !has_owner && !tool && !no_activate
}

pub fn relaunch_of(_command: &str, _name: Option<String>) -> Option<Relaunch> {
    None
}

/// Tray recovery uses an exact executable match. A Wayland app id alone is not an executable path.
pub fn window_for_program_matching(exe: &std::path::Path) -> Option<isize> {
    let windows = cache().lock().unwrap_or_else(|p| p.into_inner());
    windows.iter().find_map(|(&id, window)| (window.exe.as_deref() == Some(exe)).then_some(id))
}

pub fn has_running_windows_for_program(exe: &std::path::Path) -> bool {
    window_for_program_matching(exe).is_some()
}

// Neither X11 nor Wayland provides Explorer's tray re-registration message (#4875).
pub fn hidden_main_window_of(_exe: &std::path::Path) -> Option<isize> { None }
pub fn request_tray_reregister_for_program(_exe: &std::path::Path) -> usize { 0 }

/// Watches the task list on a background thread and calls `on_change` when the window set, titles or active state change.
pub fn watch(on_change: impl Fn(Changes) + Send + 'static) -> anyhow::Result<TaskWatch> {
    let (tx, rx) = crossbeam_channel::bounded::<()>(1);
    let tick = if wayland_session() { Duration::from_millis(100) } else { Duration::from_millis(200) };
    let thread = std::thread::Builder::new().name("rf-linux-taskwatch".into()).spawn(move || {
        let mut prev: Vec<Task> = Vec::new();
        let mut prev_foreground = 0isize;
        loop {
            match rx.recv_timeout(tick) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
            // (all desktops, so another workspace's change wakes the docks too; the setting filters the listing itself)
            let (tasks, classes, foreground) = snapshot_on(true);
            // Wayland lists containers by ID, X11 can put a minimized
            // window at the bottom. Remember focus before waking the docks (#4875).
            if prev_foreground != foreground { crate::switcher::mru::used(foreground); }
            publish(&tasks, &classes, foreground);
            let changes = changes_between(&prev, &tasks, prev_foreground, foreground);
            prev = tasks;
            prev_foreground = foreground;
            if changes.list || changes.titles || changes.active {
                on_change(changes);
            }
        }
    })?;
    Ok(TaskWatch { stop: Some(tx), join: Some(thread) })
}


#[cfg(test)]
mod tests {
    #[test]
    fn gnome_native_actions_never_target_an_xid_with_the_same_number() {
        use super::{NATIVE, native_id};
        assert_eq!(native_id(37, false, true), None);
        assert_eq!(native_id(NATIVE + 37, false, true), Some(37));
        assert_eq!(native_id(37, true, false), Some(37));
        assert_eq!(native_id(37, false, false), None);
    }

    use super::*;
    use std::path::Path;

    fn task(hwnd: isize, title: &str, app: Option<&str>, exe: Option<&str>, minimized: bool) -> Task {
        Task {
            hwnd,
            title: title.into(),
            pid: 10,
            exe: exe.map(PathBuf::from),
            app_id: app.map(str::to_string),
            minimized,
            relaunch: None,
        }
    }

    #[test]
    fn window_actions_on_no_window_are_refused() {
        assert!(!activate_window(0));
        assert!(!minimize_window(0));
        assert!(!close_window(0));
    }

    #[test]
    fn changes_tell_the_list_titles_and_active_state_apart() {
        let base = vec![task(1, "A", Some("a.desktop"), Some("/usr/bin/a"), false)];
        assert_eq!(changes_between(&base, &base, 1, 1), Changes::default());
        let title = vec![task(1, "B", Some("a.desktop"), Some("/usr/bin/a"), false)];
        assert_eq!(changes_between(&base, &title, 1, 1), Changes { list: false, titles: true, active: false });
        let minimized = vec![task(1, "A", Some("a.desktop"), Some("/usr/bin/a"), true)];
        assert_eq!(changes_between(&base, &minimized, 1, 1), Changes { list: false, titles: false, active: true });
        assert_eq!(changes_between(&base, &base, 1, 2), Changes { list: false, titles: false, active: true });
        let added = vec![base[0].clone(), task(2, "C", None, None, false)];
        assert_eq!(changes_between(&base, &added, 1, 1), Changes { list: true, titles: false, active: false });
        let other_app = vec![task(1, "A", Some("b.desktop"), Some("/usr/bin/a"), false)];
        assert_eq!(changes_between(&base, &other_app, 1, 1), Changes { list: true, titles: false, active: false });
    }

    #[test]
    fn a_process_executable_comes_from_proc_and_a_missing_one_is_none() {
        assert_eq!(process_exe_path(0), None);
        assert_eq!(process_exe_path(u32::MAX), None);
        let me = process_exe_path(std::process::id()).expect("the test's own executable");
        assert!(me.is_absolute() || Path::new(&me).exists(), "{me:?}");
    }

    #[test]
    fn windows_without_ids_or_processes_keep_their_own_buttons() {
        let mut a = task(10, "A", None, None, false);
        a.pid = 0;
        let b = Task { hwnd: 20, ..a.clone() };
        assert_eq!(grouped(vec![a, b]).len(), 2);
    }

    #[test]
    fn groups_use_the_app_id_then_the_executable_then_the_pid() {
        let g = grouped(vec![
            task(1, "A", Some("Firefox.Desktop"), Some("/usr/bin/firefox"), false),
            task(2, "B", None, Some("/usr/bin/firefox"), false),
            task(3, "C", None, None, false),
        ]);
        assert_eq!(g[0].0, "firefox.desktop");
        assert_eq!(g[1].0, "/usr/bin/firefox");
        assert_eq!(g[2].0, "pid:10");
    }
}
