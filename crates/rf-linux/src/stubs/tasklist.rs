//! Linux stub for the taskbar's windows (rf-win::tasklist).

use std::path::PathBuf;

/// One taskbar button's window.
#[derive(Clone, Debug)]
pub struct Task {
    pub hwnd: isize,
    pub title: String,
    pub pid: u32,
    /// The program, when it can be read.
    pub exe: Option<PathBuf>,
    /// The window's AppUserModelID, when it sets one.
    pub app_id: Option<String>,
    pub minimized: bool,
    /// How the window asks to be started again, when it says so.
    pub relaunch: Option<Relaunch>,
}

/// What a window tells the taskbar to start for it when the program that owns the window is not the one to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Relaunch {
    pub program: PathBuf,
    pub args: String,
    pub name: Option<String>,
    pub icon: Option<(PathBuf, i32)>,
}

/// An icon resource as the shell writes it, `C:\x\app.ico` or `C:\x\app.dll,-101`.
pub fn icon_resource(text: &str) -> Option<(PathBuf, i32)> {
    let t = text.trim().trim_start_matches('@');
    let (file, index) = match t.rsplit_once(',') {
        Some((f, i)) if i.trim().parse::<i32>().is_ok() => (f, i.trim().parse::<i32>().ok()?),
        _ => (t, 0),
    };
    let file = file.trim().trim_matches('"');
    (!file.is_empty()).then(|| (PathBuf::from(file), index))
}

/// A relaunch command line's program and arguments.
pub fn relaunch_of(command: &str, name: Option<String>) -> Option<Relaunch> {
    let line = command.trim();
    let end = line.to_ascii_lowercase().find(".exe")? + 4;
    let program = line[..end].trim().trim_matches('"');
    if program.is_empty() {
        return None;
    }
    let args = line[end..].trim_start_matches('"').trim().to_string();
    let name = name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty() && !n.starts_with('@'));
    Some(Relaunch { program: PathBuf::from(program), args, name, icon: None })
}

impl Task {
    /// What Explorer groups by: the app id, else the program path (case-insensitive).
    pub fn group(&self) -> String {
        match (&self.app_id, &self.exe) {
            (Some(id), _) => id.to_lowercase(),
            (None, Some(exe)) => exe.to_string_lossy().to_lowercase(),
            (None, None) => format!("pid:{}", self.pid),
        }
    }
}

/// The style rules alone (owner, extended style).
pub fn style_is_task(has_owner: bool, ex_style: u32) -> bool {
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_APPWINDOW: u32 = 0x0004_0000;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
    let app = ex_style & WS_EX_APPWINDOW != 0;
    if app {
        return true;
    }
    !has_owner && ex_style & WS_EX_TOOLWINDOW == 0 && ex_style & WS_EX_NOACTIVATE == 0
}

/// An untitled window of no size is a helper, not a button.
pub fn is_helper(title: &str, width: i32, height: i32, minimized: bool) -> bool {
    !minimized && title.is_empty() && (width <= 0 || height <= 0)
}

/// The full path of the program a process runs.
pub fn process_exe_path(_pid: u32) -> Option<PathBuf> {
    None
}

/// The processes that show a taskbar window and run `exe` (compared without case).
pub fn processes_with_task_windows(_exe: &std::path::Path) -> Vec<u32> {
    Vec::new()
}

/// The current task windows, in Z order (the active one first).
pub fn tasks() -> Vec<Task> {
    Vec::new()
}

/// Tasks grouped like taskbar buttons: (group key, its windows), in order of first appearance.
pub fn grouped(tasks: Vec<Task>) -> Vec<(String, Vec<Task>)> {
    let mut groups: Vec<(String, Vec<Task>)> = Vec::new();
    for t in tasks {
        let k = t.group();
        match groups.iter_mut().find(|g| g.0 == k) {
            Some(g) => g.1.push(t),
            None => groups.push((k, vec![t])),
        }
    }
    groups
}

/// What changed among the task windows (coalesced over a frame).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// Windows appeared, went away, or were shown / hidden / cloaked: the list changed.
    pub list: bool,
    /// A title changed.
    pub titles: bool,
    /// Another window came to the front, or one was minimized / restored.
    pub active: bool,
}

/// Watches the task windows; `on_change` runs on a background thread.
pub struct TaskWatch {
    _private: (),
}

/// Starts watching the task windows. Drop to stop.
pub fn watch(_on_change: impl Fn(Changes) + Send + 'static) -> anyhow::Result<TaskWatch> {
    Ok(TaskWatch { _private: () })
}
