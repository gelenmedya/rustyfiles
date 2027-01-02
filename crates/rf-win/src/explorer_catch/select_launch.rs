//! An Explorer launch with /select or a local folder gives us the name before there is a folder window.
//! The short-lived launcher creates a COM window. Only ask a new system Explorer for its arguments,
//! never the calling application. The normal shell check alone decides whether to close a folder window.

mod activation;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use super::{Caught, GIVE_UP, HANDLER, ON, Ordering, quiet_now};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    EVENT_OBJECT_CREATE, GetClassNameW, GetWindowThreadProcessId, OBJID_WINDOW, PostThreadMessageW, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS, WM_APP,
};

pub(super) const LAUNCH: u32 = WM_APP + 2;
pub(super) const FRAME: u32 = WM_APP + 3;

fn owner(window: HWND) -> u32 {
    let mut pid = 0;
    if !window.is_invalid() {
        unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    }
    pid
}

unsafe extern "system" fn created(_: HWINEVENTHOOK, _: u32, window: HWND, object: i32, child: i32, thread: u32, _: u32) {
    if object != OBJID_WINDOW.0 || child != 0 || window.is_invalid() || !ON.load(Ordering::Relaxed) {
        return;
    }
    // This event can arrive for every control created on the desktop. Only queue launchers and folder frames.
    let mut class = [0u16; 32];
    let len = unsafe { GetClassNameW(window, &mut class) }.max(0) as usize;
    if class[..len].iter().copied().eq("OleMainThreadWndClass".encode_utf16()) {
        let _ = unsafe { PostThreadMessageW(GetCurrentThreadId(), LAUNCH, WPARAM(owner(window) as usize), LPARAM(0)) };
    } else if class[..len].iter().copied().eq("CabinetWClass".encode_utf16()) {
        let _ = unsafe { PostThreadMessageW(GetCurrentThreadId(), FRAME, WPARAM(thread as usize), LPARAM(window.0 as isize)) };
    }
}

fn system_explorer(exe: &Path, windows: &Path) -> bool {
    !windows.as_os_str().is_empty() && [r"explorer.exe", r"SysWOW64\explorer.exe"].iter().any(|name| {
        exe.as_os_str().eq_ignore_ascii_case(windows.join(name).as_os_str())
    })
}

// FILETIME counts 100 ns units. A later COM window in the desktop's Explorer is not another launch.
fn fresh(created: u64, now: u64) -> bool {
    created != 0 && now.checked_sub(created).is_some_and(|age| age < 2 * 10_000_000)
}

fn new_explorer(pid: u32) -> Option<u64> {
    let exe = crate::tasklist::exe_of(pid)?;
    if !exe.file_name()?.eq_ignore_ascii_case("explorer.exe") || !system_explorer(&exe, Path::new(&crate::startup::system::windows_dir())) {
        return None;
    }
    let created = crate::appvolume::created_at(pid);
    let now = unsafe { GetSystemTimePreciseAsFileTime() };
    fresh(created, (u64::from(now.dwHighDateTime) << 32) | u64::from(now.dwLowDateTime)).then_some(created)
}

fn requested_place(line: &str) -> Option<Caught> {
    // CommandLineToArgvW makes "/select,C:\My file.txt" look like /select,"C:\My file.txt".
    // Explorer can open Documents for the first form. Wait for its view instead of opening two tabs.
    if line.contains("\"/") {
        return None;
    }
    let words = crate::dock::launch::split(line);
    let args = words.get(1..)?;
    target(args).or_else(|| plain_folder(args))
}

/// /select, may follow /e, or /n,. The path may be a separate argument. Do not split commas inside a file name.
fn target(args: &[String]) -> Option<Caught> {
    let mut words = args.iter().map(|s| s.trim());
    let mut arg = words.next()?;
    let (mut tree, mut new_window) = (false, false);
    loop {
        let (flag, rest) = arg.split_once(',')?;
        if flag.eq_ignore_ascii_case("/select") {
            let path = if rest.is_empty() { words.next()? } else { rest };
            return if words.next().is_none() { local_target(path) } else { None };
        }
        if flag.eq_ignore_ascii_case("/e") && !tree {
            tree = true;
        } else if flag.eq_ignore_ascii_case("/n") && !new_window {
            new_window = true;
        } else {
            return None;
        }
        arg = if rest.is_empty() { words.next()? } else { rest.trim_start() };
    }
}

fn local_target(raw: &str) -> Option<Caught> {
    let path = local_path(raw)?;
    Some(Caught { folder: path.parent()?.into(), selected: Some(path) })
}

fn local_path(raw: &str) -> Option<PathBuf> {
    let name = raw.trim();
    let [drive, b':', b'\\', ..] = name.as_bytes() else { return None };
    if !drive.is_ascii_alphabetic() || name[3..].contains([':', '"', '/', '*', '?']) || name.chars().any(char::is_control)
        || name.split('\\').skip(1).any(|s| s.is_empty() || s == "." || s == "..") {
        return None;
    }
    Some(PathBuf::from(name))
}

/// Only a single absolute folder name. Namespaces, shell verbs and switches still need the shell view.
fn plain_folder(args: &[String]) -> Option<Caught> {
    let [arg] = args else { return None };
    let name = arg.trim();
    let folder = if matches!(name.as_bytes(), [drive, b':', b'\\'] if drive.is_ascii_alphabetic()) {
        PathBuf::from(name)
    } else {
        local_path(name.strip_suffix('\\').unwrap_or(name))?
    };
    Some(Caught { folder, selected: None })
}

fn same_request(asked: &Caught, found: &Caught) -> bool {
    match (&asked.selected, &found.selected) {
        (None, None) => asked.folder.as_os_str().eq_ignore_ascii_case(found.folder.as_os_str()),
        (Some(_), Some(_)) => asked.selected_child().zip(found.selected_child())
            .is_some_and(|(a, b)| a.as_os_str().eq_ignore_ascii_case(b.as_os_str())),
        _ => false,
    }
}

struct Launch {
    pid: u32,
    created: u64,
    sent: Instant,
    // Keep the launch identity after confirmation. One process can create several COM windows.
    pending: Option<Caught>,
    // Each overlapping launch can account for only one new frame. Dropping the sender ends its watch.
    protected: Option<(isize, Sender<()>)>,
}

#[derive(Default)]
pub(super) struct Watch {
    hook: Option<HWINEVENTHOOK>,
    recent: Vec<Launch>,
}

impl Watch {
    fn stop(&mut self) {
        self.recent.clear();
        if let Some(hook) = self.hook.take() {
            let _ = unsafe { UnhookWinEvent(hook) };
        }
    }

    pub(super) fn refresh(&mut self) {
        if !ON.load(Ordering::Relaxed) {
            self.stop();
            return;
        }
        self.recent.retain(|request| request.sent.elapsed() < GIVE_UP);
        if self.hook.is_none() {
            let hook = unsafe {
                SetWinEventHook(EVENT_OBJECT_CREATE, EVENT_OBJECT_CREATE, None, Some(created), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS)
            };
            if !hook.is_invalid() {
                self.hook = Some(hook);
            }
        }
    }

    fn seen(&self, pid: u32, created: u64) -> bool {
        self.recent.iter().any(|r| r.pid == pid && r.created == created)
    }

    pub(super) fn launch(&mut self, pid: u32) {
        if self.hook.is_none() || !ON.load(Ordering::Relaxed) || pid == 0 || pid == std::process::id() {
            return;
        }
        let Some(created) = new_explorer(pid) else { return };
        if self.seen(pid, created) || quiet_now() {
            return;
        }
        // The line itself is never kept, logged or executed. Leave uncertain requests to the normal shell check.
        let Some(line) = crate::dock::identity::command_line_of(pid) else { return };
        let Some(caught) = requested_place(&line) else { return };
        let item = caught.selected_child();
        let selected = item.is_some();
        if crate::drives::is_network_path(&caught.folder) || !item.map_or_else(|| caught.folder.is_dir(), Path::is_file)
            || !ON.load(Ordering::Relaxed) || quiet_now() {
            return;
        }
        if let Ok(h) = HANDLER.lock()
            && let Some(f) = h.as_ref()
        {
            f(caught.clone());
            self.recent.push(Launch { pid, created, sent: Instant::now(), pending: Some(caught), protected: None });
            if selected {
                log::debug!("explorer catch: received /select before the folder window");
            } else {
                log::debug!("explorer catch: received the folder before the window");
            }
        }
    }

    /// The next frame gets at most one watch. Only the shell's path and selection confirm a request.
    fn unclaimed(&mut self) -> Option<&mut Launch> {
        self.recent.iter_mut().find(|r| r.pending.is_some() && r.protected.is_none() && r.sent.elapsed() < Duration::from_millis(600))
    }

    pub(super) fn frame(&mut self, frame: isize, thread: u32) {
        if !ON.load(Ordering::Relaxed) || self.recent.iter().any(|r| r.protected.as_ref().is_some_and(|(key, _)| *key == frame)) {
            return;
        }
        if let Some(request) = self.unclaimed()
            && let Some(tx) = activation::start(frame, thread, request.created) {
            request.protected = Some((frame, tx));
        }
    }

    pub(super) fn finished(&mut self, frame: isize) {
        if let Some(request) = self.recent.iter_mut().find(|r| r.protected.as_ref().is_some_and(|(key, _)| *key == frame)) {
            request.protected = None;
        }
    }

    /// Fallback when the creation was missed or the DLL was unavailable. The shell can move the keyboard a
    /// moment later, during the blocking shell query. Dropping the sender ends the watch as soon as that returns.
    pub(super) fn keep_focus(&self, frame: isize) -> Option<Sender<()>> {
        let mut pending = self.recent.iter().filter(|r| r.pending.is_some());
        if pending.next()?.sent.elapsed() > Duration::from_secs(1) || pending.next().is_some() {
            return None;
        }
        let ours = crate::window::foreground();
        if !our_folder(ours) || !transparent(frame) {
            return None;
        }
        let (tx, rx) = channel();
        std::thread::Builder::new().name("select-focus".into()).spawn(move || watch_focus(rx, ours, frame)).ok()?;
        Some(tx)
    }

    /// Only a folder given by name and confirmed in this frame can skip waiting for a later selection.
    pub(super) fn known_folder(&self, frame: isize, found: &Caught) -> bool {
        found.selected.is_none() && self.recent.iter().any(|r| {
            r.sent.elapsed() < GIVE_UP && r.protected.as_ref().is_some_and(|(key, _)| *key == frame)
                && r.pending.as_ref().is_some_and(|asked| same_request(asked, found))
        })
    }

    pub(super) fn already_opened(&mut self, found: &Caught) -> bool {
        let Some(request) = self.recent.iter_mut().find(|r| {
            r.sent.elapsed() < GIVE_UP && r.pending.as_ref().is_some_and(|asked| same_request(asked, found))
        }) else { return false };
        request.pending = None;
        true
    }
}

fn our_folder(key: isize) -> bool {
    let window = HWND(key as *mut _);
    owner(window) == std::process::id() && crate::window::is_file_manager(key) && !crate::window::is_minimized(key)
        && unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(window) }.as_bool()
}

pub(super) fn transparent(key: isize) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetLayeredWindowAttributes, LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA};
    let mut alpha = 255;
    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
    unsafe { GetLayeredWindowAttributes(HWND(key as *mut _), None, Some(&mut alpha), Some(&mut flags)) }.is_ok()
        && flags.0 & LWA_ALPHA.0 != 0 && alpha == 0
}

fn watch_focus(rx: Receiver<()>, ours: isize, frame: isize) {
    use crate::switcher::activate::{ActivateOps, Win32Ops};
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(150) && ON.load(Ordering::Relaxed) {
        if !matches!(rx.recv_timeout(Duration::from_millis(3)), Err(RecvTimeoutError::Timeout)) {
            return;
        }
        let front = crate::window::foreground();
        if front == ours || front == 0 {
            continue;
        }
        // Never raise a minimized folder or pull the user away from a different program.
        if front == frame && transparent(frame) && our_folder(ours) && crate::window::is_foreground(frame) {
            let mut ops = Win32Ops;
            if !ops.set_foreground(ours) && crate::window::is_foreground(frame) {
                ops.raise_attached(ours);
            }
        }
        return;
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_native_and_32_bit_system_launchers_are_asked() {
        let root = Path::new(r"C:\Windows");
        for exe in [r"c:\WINDOWS\EXPLORER.EXE", r"C:\Windows\SysWOW64\explorer.exe"] {
            assert!(system_explorer(Path::new(exe), root));
        }
        for exe in [r"C:\Apps\explorer.exe", r"C:\Windows\Explorer.exe.bak", r"C:\Windows\sub\explorer.exe", "explorer.exe"] {
            assert!(!system_explorer(Path::new(exe), root));
        }
        assert!(!system_explorer(Path::new("explorer.exe"), Path::new("")));
        assert!(fresh(1, 10_000_001));
        assert!(!fresh(0, 1));
        assert!(!fresh(2, 1));
        assert!(!fresh(1, 20_000_001));
    }

    #[test]
    fn different_programs_can_spell_the_same_selection_several_ways() {
        for line in [
            r#""C:\Windows\SysWOW64\explorer.exe" /e,/select,"C:\My Files\笔记,1.txt""#,
            r#"explorer.exe /select,"C:\My Files\笔记,1.txt""#,
            r#"explorer.exe /SELECT, "C:\My Files\笔记,1.txt""#,
            r#"explorer.exe /n,/e,/select,"C:\My Files\笔记,1.txt""#,
            r#"explorer.exe /E, /N, /SELECT, "C:\My Files\笔记,1.txt""#,
        ] {
            let expected = requested_place(line).unwrap();
            assert_eq!(expected.selected_child(), Some(Path::new(r"C:\My Files\笔记,1.txt")));
        }
    }

    #[test]
    fn only_the_path_can_be_quoted_for_an_early_selection() {
        let whole = r#"explorer.exe "/select,C:\My Files\report 1, example.txt""#;
        let path = r#"explorer.exe /select,"C:\My Files\report 1, example.txt""#;
        assert_eq!(crate::dock::launch::split(whole), crate::dock::launch::split(path));
        assert!(requested_place(whole).is_none());
        assert_eq!(requested_place(path).unwrap().selected_child(), Some(Path::new(r"C:\My Files\report 1, example.txt")));
        assert_eq!(requested_place(r#""C:\Windows\explorer.exe" "C:\My Files""#).unwrap().folder, Path::new(r"C:\My Files"));
    }

    #[test]
    fn leave_other_requests_for_the_shell() {
        for bad in [r"/select,\\server\files\a", "/select,", "/select,relative", r"/select,C:\a\..\x", r"/select,C:\a:b",
            r"/select,C:\a\", r"/e,C:\a", "/select,C:\\a\nb", r"/e,/e,/select,C:\x", r"/root,/select,C:\x", r"C:\files"] {
            assert!(target(&[bad.into()]).is_none());
        }
        assert!(target(&[r"/select,C:\x".into(), "/e".into()]).is_none());
    }

    #[test]
    fn a_folder_name_is_separate_from_a_file_selection() {
        assert_eq!(plain_folder(&[r"C:\".into()]).unwrap().folder, Path::new(r"C:\"));
        let folder = plain_folder(&[r"D:\Files, 1\资料\".into()]).unwrap();
        let same = plain_folder(&[r"d:\files, 1\资料".into()]).unwrap();
        assert!(same_request(&folder, &same));
        assert!(!same_request(&folder, &local_target(r"D:\Files, 1\资料\one.txt").unwrap()));
        assert!(!same_request(&folder, &plain_folder(&[r"D:\other".into()]).unwrap()));
        for arg in [r"\\server\docs", "shell:Downloads", "/e,C:\\files", "/select,C:\\file", r"C:\one\..\two", "C:folder", "relative"] {
            assert!(plain_folder(&[arg.into()]).is_none());
        }
        assert!(plain_folder(&[r"D:\one".into(), r"D:\two".into()]).is_none());
    }

    #[test]
    fn only_the_named_folder_in_the_expected_window_can_skip_the_wait() {
        let mut watch = Watch::default();
        let folder = plain_folder(&[r"C:\files".into()]).unwrap();
        let other = plain_folder(&[r"C:\other".into()]).unwrap();
        let item = local_target(r"C:\files\file.txt").unwrap();
        let (tx, _rx) = channel();
        watch.recent.push(Launch { pid: 5, created: 7, sent: Instant::now(), pending: Some(folder.clone()), protected: Some((11, tx)) });
        assert!(watch.known_folder(11, &folder));
        assert!(!watch.known_folder(12, &folder));
        assert!(!watch.known_folder(11, &other));
        assert!(!watch.known_folder(11, &item));
        watch.recent[0].pending = Some(item);
        assert!(!watch.known_folder(11, &folder));
    }

    #[test]
    fn opening_another_folder_does_not_end_the_first_watch() {
        let mut watch = Watch::default();
        let launch = |pid, created| Launch { pid, created, sent: Instant::now(), pending: local_target(r"C:\files\one.txt"), protected: None };
        assert!(watch.unclaimed().is_none());
        watch.recent.push(launch(5, 7));
        let (first, rx) = channel();
        watch.unclaimed().unwrap().protected = Some((11, first));
        assert!(watch.unclaimed().is_none());
        watch.recent.push(launch(9, 10));
        let (second, other) = channel();
        watch.unclaimed().unwrap().protected = Some((12, second));
        watch.recent[0].pending = None;
        watch.finished(11);
        assert_eq!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected));
        assert_eq!(other.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty));
        assert!(watch.unclaimed().is_none());
        watch.stop();
        assert_eq!(other.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected));
        let mut old = launch(13, 14);
        old.sent -= Duration::from_millis(601);
        watch.recent.push(old);
        assert!(watch.unclaimed().is_none());
    }

    #[test]
    fn only_the_same_file_confirms_a_recent_launch_once() {
        let mut watch = Watch::default();
        let a = target(&[r"/select,C:\one\a.txt".into()]).unwrap();
        watch.recent.push(Launch { pid: 5, created: 7, sent: Instant::now(), pending: Some(a.clone()), protected: None });
        assert!(!watch.already_opened(&target(&[r"/select,C:\two\a.txt".into()]).unwrap()));
        assert!(!watch.already_opened(&Caught { folder: a.folder.clone(), selected: None }));
        assert!(watch.already_opened(&target(&[r"/select,C:\ONE\a.txt".into()]).unwrap()));
        assert!(!watch.already_opened(&a));
        assert!(watch.seen(5, 7));
        assert!(!watch.seen(5, 8));
        assert!(!watch.seen(6, 7));
        watch.recent.push(Launch { pid: 6, created: 9, sent: Instant::now() - GIVE_UP, pending: Some(a.clone()), protected: None });
        assert!(!watch.already_opened(&a));
    }
}
