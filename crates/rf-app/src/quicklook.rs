//! QuickLook (QL-Win) as the Space previewer instead of DirectLook: Settings › DirectLook › "Space opens QuickLook" (asked on
//! Discord). QuickLook watches Explorer's windows only, so rustyfiles hands it the file itself.
//!
//! QuickLook listens on the pipe `\\.\pipe\QuickLook.App.Pipe.<the user's SID>` for one line per connection:
//! `Message|path|options`. `Toggle` opens a preview of the file, or closes the preview when it already shows that file; `Switch`
//! moves an open preview to another file and does nothing while none is open (so it can be sent whenever the selection moves).
//! When the pipe is not there, QuickLook is started (the chosen program, an installed desktop copy, or the Store package).
//! QuickLook Next uses its own pipe and message format when its executable is selected.
//!
//! Everything here blocks (pipe, process start): the callers run it on a worker thread.

use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, OnceLock};
use std::time::{Duration, Instant};

use rf_win::quicklook_next::Action;

/// The Microsoft Store package of QuickLook (`family!app`).
const STORE_AUMID: &str = "21090PaddyXu.QuickLook_egxr34yet59cg!Main";
const TOGGLE: &str = "QuickLook.App.PipeMessages.Toggle";
const SWITCH: &str = "QuickLook.App.PipeMessages.Switch";
/// How long a just-started QuickLook gets to open its pipe.
const START_WAIT: Duration = Duration::from_secs(6);

fn pipe() -> Option<&'static str> {
    static PIPE: OnceLock<Option<String>> = OnceLock::new();
    PIPE.get_or_init(|| rf_win::dock::startuser::current_sid().map(|sid| format!(r"\\.\pipe\QuickLook.App.Pipe.{sid}"))).as_deref()
}

/// The line QuickLook reads: the message, the path, no options.
fn line(message: &str, path: &Path) -> String {
    format!("{message}|{}|\r\n", path.display())
}

/// One message on QuickLook's pipe; false when nobody listens. The server takes one connection at a time and reopens between them,
/// so a busy pipe is tried again for a moment.
fn send(message: &str, path: &Path, current: &impl Fn() -> bool) -> bool {
    let Some(pipe) = pipe() else { return false };
    let until = Instant::now() + Duration::from_millis(400);
    while current() {
        match std::fs::OpenOptions::new().write(true).open(pipe) {
            Ok(mut f) => return current() && f.write_all(line(message, path).as_bytes()).and_then(|_| f.flush()).is_ok(),
            // 231 = ERROR_PIPE_BUSY: between two connections
            Err(e) if e.raw_os_error() == Some(231) && Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => return false,
        }
    }
    false
}

/// A desktop install's QuickLook.exe, if there is one: in the usual folders, else where its uninstall entry says it was put (issue
/// 1242: installed in `D:\Program\QuickLook`, it was said to be missing).
fn desktop_exe() -> Option<PathBuf> {
    let mut places = Vec::new();
    if let Some(d) = std::env::var_os("LOCALAPPDATA") {
        places.push(PathBuf::from(d).join(r"Programs\QuickLook\QuickLook.exe"));
    }
    for var in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(d) = std::env::var_os(var) {
            places.push(PathBuf::from(d).join(r"QuickLook\QuickLook.exe"));
        }
    }
    places.into_iter().find(|p| p.is_file()).or_else(|| rf_win::editors::registered_program("QuickLook", "QuickLook.exe"))
}

/// Starts QuickLook; false when it is not installed (or would not start). The Store package is started the way the Start menu
/// does it, through Explorer: started by the activation manager (`rf_win::activate`) it ran but never opened its pipe (tried
/// 2026-11-19 with 4.5.0; through Explorer the pipe was there within a second).
fn start(exe: Option<&Path>) -> bool {
    if let Some(exe) = exe {
        // A portable copy can keep its plug-ins and other files next to the executable.
        return std::process::Command::new(exe).current_dir(exe.parent().unwrap()).spawn().is_ok();
    }
    if let Some(exe) = desktop_exe() {
        return std::process::Command::new(exe).spawn().is_ok();
    }
    store_installed() && std::process::Command::new("explorer.exe").arg(format!(r"shell:AppsFolder\{STORE_AUMID}")).spawn().is_ok()
}

/// The Store package is installed for this user (its key in the package repository). Asking Explorer for a package that is not
/// there would show the user an error window.
fn store_installed() -> bool {
    let family = STORE_AUMID.split('!').next().unwrap_or_default();
    let (name, publisher) = family.split_once('_').unwrap_or((family, ""));
    let Ok(packages) = windows_registry::CURRENT_USER.open(r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages")
    else {
        return false;
    };
    packages.keys().is_ok_and(|mut keys| keys.any(|k| k.starts_with(name) && k.ends_with(publisher)))
}

#[derive(Debug, PartialEq, Eq)]
enum Program<'a> {
    Auto,
    Desktop(&'a Path),
    Next(&'a Path),
}

fn program(exe: &Path) -> Option<Program<'_>> {
    if exe.as_os_str().is_empty() {
        return Some(Program::Auto);
    }
    // The filename selects the protocol, not just which executable to start.
    let text = exe.to_str()?;
    if exe.is_absolute() && !text.contains(['|', '\0', '\r', '\n'])
        && exe.file_name().is_some_and(|name| name.eq_ignore_ascii_case("QuickLook.exe"))
    {
        Some(Program::Desktop(exe))
    } else if rf_win::quicklook_next::valid_executable(exe) {
        Some(Program::Next(exe))
    } else {
        None
    }
}

pub fn valid_override(exe: &Path) -> bool {
    matches!(program(exe), Some(Program::Desktop(_) | Program::Next(_)))
}

fn send_classic(action: Action, path: &Path, exe: Option<&Path>, current: impl Fn() -> bool) -> bool {
    if action == Action::Switch {
        return send(SWITCH, path, &current);
    }
    if send(TOGGLE, path, &current) {
        return true;
    }
    if !current() || !start(exe) {
        return false;
    }
    let until = Instant::now() + START_WAIT;
    while current() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(150));
        if send(TOGGLE, path, &current) {
            return true;
        }
    }
    false
}

// Serialize the requests so a slow startup cannot send an older selection after a newer one.
#[derive(Default)]
struct Queue {
    running: bool,
    config: u64,
    revision: u64,
    used: bool,
    last: Option<PathBuf>,
    toggles: VecDeque<(PathBuf, PathBuf)>,
    switch: Option<(PathBuf, PathBuf)>,
}

static QUEUE: LazyLock<parking_lot::Mutex<Queue>> = LazyLock::new(|| parking_lot::Mutex::new(Queue::default()));

impl Queue {
    fn toggle(&mut self, path: PathBuf, exe: PathBuf) {
        self.used = true;
        self.last = Some(path.clone());
        self.revision += 1;
        self.switch = None;
        self.toggles.push_back((path, exe));
    }

    fn select(&mut self, path: Option<&Path>, exe: &Path) {
        if self.used && self.last.as_deref() != path {
            self.revision += 1;
            self.last = path.map(Path::to_path_buf);
            self.switch = path.map(|p| (p.to_path_buf(), exe.to_path_buf()));
        }
    }

    fn next(&mut self) -> Option<(Action, PathBuf, PathBuf)> {
        if let Some((path, exe)) = self.toggles.pop_front() {
            Some((Action::Toggle, path, exe))
        } else {
            self.switch.take().map(|(path, exe)| (Action::Switch, path, exe))
        }
    }
}

pub fn reset() {
    let mut q = QUEUE.lock();
    *q = Queue { running: q.running, config: q.config + 1, ..Queue::default() };
}

pub fn space(path: PathBuf, exe: &Path) {
    let mut q = QUEUE.lock();
    q.toggle(path, exe.to_path_buf());
    wake(&mut q);
}

pub fn selection_is(path: Option<&Path>, exe: &Path) {
    let mut q = QUEUE.lock();
    q.select(path, exe);
    if q.switch.is_some() {
        wake(&mut q);
    }
}

fn wake(q: &mut Queue) {
    if !q.running {
        q.running = true;
        std::thread::spawn(work);
    }
}

fn work() {
    loop {
        let (action, path, exe, config, revision) = {
            let mut q = QUEUE.lock();
            let Some((action, path, exe)) = q.next() else {
                q.running = false;
                return;
            };
            (action, path, exe, q.config, q.revision)
        };
        let current = || {
            let q = QUEUE.lock();
            q.config == config && (action == Action::Toggle || q.revision == revision)
        };
        // Archive members have no path QuickLook can open; distinguishing one from a real path can ask the disk.
        if !current() || crate::archive_view::split_inside(&path).is_some() {
            continue;
        }
        let sent = match program(&exe) {
            Some(Program::Auto) => send_classic(action, &path, None, current),
            Some(Program::Desktop(exe)) => send_classic(action, &path, Some(exe), current),
            Some(Program::Next(exe)) => rf_win::quicklook_next::send(action, &path, exe, current),
            None => false,
        };
        if action == Action::Toggle {
            log::info!("quicklook: Space on {} -> {}", path.display(), if sent { "sent" } else { "not reached" });
        }
    }
}

/// Whether QuickLook is installed (for the setting's description).
pub fn installed() -> bool {
    static FOUND: OnceLock<bool> = OnceLock::new();
    *FOUND.get_or_init(|| desktop_exe().is_some() || store_installed())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_is_message_path_and_empty_options() {
        assert_eq!(line(TOGGLE, Path::new(r"C:\A folder\photo.jpg")), "QuickLook.App.PipeMessages.Toggle|C:\\A folder\\photo.jpg|\r\n");
    }

    /// Manual: `RF_QL_PATH=<file> cargo test -p rf-app --lib quicklook::tests::manual_toggle -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn manual_toggle() {
        let p = PathBuf::from(std::env::var("RF_QL_PATH").unwrap());
        println!("pipe {:?}", pipe());
        println!("send -> {}", send(TOGGLE, &p, &|| true));
    }

    #[test]
    fn looking_for_the_store_package_does_not_fail() {
        // (installed on the developer's PC, maybe not on a build machine: only that the registry walk answers)
        let _ = store_installed();
    }

    #[test]
    fn the_pipe_is_named_after_the_user() {
        let p = pipe().expect("the user's SID");
        assert!(p.starts_with(r"\\.\pipe\QuickLook.App.Pipe.S-1-5-"), "{p}");
    }

    #[test]
    fn only_a_supported_absolute_path_overrides_auto_detection() {
        let classic = Path::new(r"D:\Portable QuickLook\QuickLook.EXE");
        let next = Path::new(r"D:\QuickLook Next\App\QuickLook.Next.App.exe");
        assert_eq!(program(Path::new("")), Some(Program::Auto));
        assert_eq!(program(classic), Some(Program::Desktop(classic)));
        assert_eq!(program(next), Some(Program::Next(next)));
        assert!(!valid_override(Path::new("")));
        for invalid in [r".\QuickLook.exe", "QuickLook.Next.App.exe", r"D:\Preview.exe", r"D:\a|b\QuickLook.exe"] {
            assert_eq!(program(Path::new(invalid)), None);
        }
    }

    #[test]
    fn selection_follows_space_and_only_the_latest_selection_is_sent() {
        let exe = Path::new(r"C:\QuickLook.Next.App.exe");
        let a = Path::new(r"C:\a");
        let b = Path::new(r"C:\b");
        let c = Path::new(r"C:\c");
        let mut q = Queue::default();
        q.select(Some(a), exe);
        assert!(q.next().is_none());
        q.toggle(a.into(), exe.into());
        q.select(Some(b), exe);
        let old = q.revision;
        q.select(Some(c), exe);
        assert_ne!(q.revision, old);
        assert_eq!(q.next(), Some((Action::Toggle, a.into(), exe.into())));
        assert_eq!(q.next(), Some((Action::Switch, c.into(), exe.into())));
        q.select(Some(c), exe);
        assert!(q.next().is_none());
        q.select(Some(b), exe);
        q.select(None, exe);
        assert!(q.next().is_none(), "no real selection cancels a pending Switch");
    }

    #[test]
    fn space_presses_are_not_coalesced() {
        let exe = Path::new(r"C:\QuickLook.Next.App.exe");
        let a = Path::new(r"C:\a");
        let b = Path::new(r"C:\b");
        let mut q = Queue::default();
        q.toggle(a.into(), exe.into());
        q.select(Some(b), exe);
        q.toggle(a.into(), exe.into());
        assert_eq!(q.next(), Some((Action::Toggle, a.into(), exe.into())));
        assert_eq!(q.next(), Some((Action::Toggle, a.into(), exe.into())));
        assert!(q.next().is_none());
    }
}
