//! WinShun (LingCore/WinShun) as the Space previewer instead of DirectLook: Settings › DirectLook › "Space opens WinShun".
//!
//! WinShun has an external preview entry for other programs: `WinShunSearch.exe --preview "<file>"` (what Arke's Space and a
//! Total Commander button use). The helper hands the file and the window in front to the running WinShun (`WinShun.SearchHere`,
//! `WM_COPYDATA` "WSPV"), starting WinShun first when it is not running. WinShun's preview opens for that file, switches to
//! another file sent for the same window, closes when the same file is sent again, and closes itself when another program comes
//! to the front. Esc, Ctrl+C and the scroll/zoom keys are held as hotkeys by WinShun while it is up.
//!
//! So Space only has to hand the focused file over; one helper start per press keeps the contract to WinShun's public command
//! line (no private message layout here). While WinShun's preview is up (`preview_open`), a selection move hands over the new
//! file too, and WinShun switches its preview to it; with the preview closed nothing is sent, so moving the selection never
//! opens one. Blocking: the caller never waits on the UI thread.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, Once};
use std::time::Duration;

/// How long a selection move waits for a newer one before the helper is started (held arrow keys move several files).
const FOLLOW_COALESCE: Duration = Duration::from_millis(60);

/// Strips a `\\?\` extended-length prefix and checks the path is one WinShun's preview message accepts (drive or UNC; see
/// `isFolderPath` in WinShun's `MessageWindow.cpp`).
fn normalize_path(path: &Path) -> Option<String> {
    let s = path.to_string_lossy();
    let plain = if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.into_owned()
    };
    // a location opened with forward slashes ("H:/dir/a.png") comes through the same way
    let plain = plain.replace('/', "\\");
    let bytes = plain.as_bytes();
    let drive = bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\';
    let unc = plain.starts_with(r"\\") && !plain.starts_with(r"\\?") && !plain.starts_with(r"\\.\");
    (drive || unc).then_some(plain)
}

/// The path to hand to WinShun, or `None` for items that are not real files on disk (a member of an archive, a virtual page).
fn preview_path(path: &Path) -> Option<PathBuf> {
    if crate::archive_view::split_inside(path).is_some() {
        return None;
    }
    normalize_path(path).map(PathBuf::from)
}

/// A `WinShunSearch.exe` to run: `WINSHUN_PATH`, the usual install folders, else where its uninstall entry says WinShun was put.
fn search_exe() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("WINSHUN_PATH") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    let mut places = Vec::new();
    for var in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(d) = std::env::var_os(var) {
            places.push(PathBuf::from(d).join(r"WinShun\WinShunSearch.exe"));
        }
    }
    if let Some(d) = std::env::var_os("LOCALAPPDATA") {
        let base = PathBuf::from(d);
        places.push(base.join(r"Programs\WinShun\WinShunSearch.exe"));
        places.push(base.join(r"WinShun\WinShunSearch.exe"));
    }
    places
        .into_iter()
        .find(|p| p.is_file())
        .or_else(|| rf_win::editors::registered_program("WinShun", "WinShunSearch.exe"))
        // the installer's DisplayName is "Win顺"
        .or_else(|| rf_win::editors::registered_program("Win顺", "WinShunSearch.exe"))
}

/// Whether WinShun's own preview window is on screen.
///
/// WinShun's message window gives its process; its preview is a Qt tool window that stays on top and never takes the focus
/// (`Qt.Tool | Frameless | StaysOnTop | WindowDoesNotAcceptFocus`, `PreviewWindow.qml`), and Qt puts `" - <app name>"` after its
/// title. The launcher is not topmost with no focus and its title has no separator; the clipboard window accepts the focus.
fn preview_open() -> bool {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, FindWindowExW, GWL_EXSTYLE, GetClassNameW, GetWindowLongPtrW, GetWindowTextW, GetWindowThreadProcessId,
        HWND_MESSAGE, IsWindowVisible, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    };
    use windows::core::{BOOL, PCWSTR, w};
    let Ok(message) = (unsafe { FindWindowExW(Some(HWND_MESSAGE), None, w!("WinShun.SearchHere"), PCWSTR::null()) }) else {
        return false;
    };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(message, Some(&mut pid)) };
    if pid == 0 {
        return false;
    }
    struct Search {
        pid: u32,
        open: bool,
    }
    unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let search = unsafe { &mut *(lparam.0 as *mut Search) };
        let mut owner = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut owner)) };
        if owner == search.pid && unsafe { IsWindowVisible(hwnd) }.as_bool() {
            let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
            let wanted = WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0;
            if ex & wanted == wanted {
                let mut class = [0u16; 64];
                let n = unsafe { GetClassNameW(hwnd, &mut class) };
                let mut title = [0u16; 256];
                let m = unsafe { GetWindowTextW(hwnd, &mut title) };
                let qt = n > 0 && String::from_utf16_lossy(&class[..n as usize]).starts_with("Qt");
                let text = String::from_utf16_lossy(&title[..m.max(0) as usize]);
                if qt && text.contains(" - ") {
                    search.open = true;
                    return BOOL(0);
                }
            }
        }
        BOOL(1)
    }
    let mut search = Search { pid, open: false };
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(&mut search as *mut _ as isize));
    }
    search.open
}

/// Runs the helper for `path`; false when WinShun could not be found or the helper could not be started.
fn toggle(path: &Path) -> bool {
    let Some(exe) = search_exe() else {
        log::warn!("winshun: WinShunSearch.exe not found (set WINSHUN_PATH or install WinShun)");
        return false;
    };
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    match Command::new(&exe).arg("--preview").arg(path).creation_flags(CREATE_NO_WINDOW).spawn() {
        Ok(_) => true,
        Err(e) => {
            log::warn!("winshun: could not start {}: {e}", exe.display());
            false
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Request {
    Space(PathBuf),
    Follow(PathBuf),
}

/// Stores the next request in the single pending slot without letting a selection move overwrite an unhandled Space press.
fn enqueue_pending(slot: &mut Option<Request>, req: Request) {
    if matches!(req, Request::Follow(_)) && matches!(slot, Some(Request::Space(_))) {
        return;
    }
    *slot = Some(req);
}

static USED: AtomicBool = AtomicBool::new(false);
static FOLLOWED: Mutex<Option<PathBuf>> = Mutex::new(None);
static PENDING: Mutex<Option<Request>> = Mutex::new(None);
static WAKE: Condvar = Condvar::new();
static WORKER: Once = Once::new();

fn ensure_worker() {
    WORKER.call_once(|| {
        let _ = std::thread::Builder::new().name("winshun-preview".into()).spawn(worker_loop);
    });
}

fn worker_loop() {
    loop {
        let mut req = {
            let mut guard = PENDING.lock().unwrap_or_else(|e| e.into_inner());
            while guard.is_none() {
                guard = WAKE.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
            guard.take().unwrap()
        };
        // Held arrow keys move several files: let a selection move wait a moment for a newer one.
        if matches!(req, Request::Follow(_)) {
            let guard = PENDING.lock().unwrap_or_else(|e| e.into_inner());
            let (mut guard, _) = WAKE.wait_timeout(guard, FOLLOW_COALESCE).unwrap_or_else(|e| e.into_inner());
            if let Some(newer) = guard.take() {
                req = newer;
            }
        }
        let (what, path) = match req {
            Request::Space(path) => ("Space", path),
            Request::Follow(path) => ("Follow", path),
        };
        let ok = toggle(&path);
        if ok {
            USED.store(true, Ordering::Relaxed);
        }
        log::info!("winshun: {what} on {} -> {}", path.display(), if ok { "sent" } else { "not reached" });
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
}

/// Space in the list with WinShun chosen: handed off to the worker thread, as starting the helper blocks.
pub fn space(path: PathBuf) {
    let Some(path) = preview_path(&path) else {
        log::info!("winshun: Space on a path WinShun cannot preview: {}", path.display());
        return;
    };
    *FOLLOWED.lock().unwrap_or_else(|e| e.into_inner()) = Some(path.clone());
    ensure_worker();
    enqueue_pending(&mut PENDING.lock().unwrap_or_else(|e| e.into_inner()), Request::Space(path));
    WAKE.notify_one();
}

/// The focused item of the active list (each frame): once WinShun has been used, moving the selection hands the new file to an
/// open WinShun preview, which switches to it. Nothing is sent while the preview is closed (the helper would open one).
pub fn selection_is(path: &Path) {
    if !USED.load(Ordering::Relaxed) {
        return;
    }
    let Some(path) = preview_path(path) else {
        return;
    };
    let mut last = FOLLOWED.lock().unwrap_or_else(|e| e.into_inner());
    if last.as_deref().is_some_and(|shown| same_path(shown, &path)) {
        return;
    }
    *last = Some(path.clone());
    drop(last);
    if !preview_open() {
        return;
    }
    ensure_worker();
    enqueue_pending(&mut PENDING.lock().unwrap_or_else(|e| e.into_inner()), Request::Follow(path));
    WAKE.notify_one();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_path_takes_drive_and_unc_and_strips_the_extended_prefix() {
        assert_eq!(preview_path(Path::new(r"C:\a b\c.png")), Some(PathBuf::from(r"C:\a b\c.png")));
        assert_eq!(preview_path(Path::new(r"\\?\C:\a\b.txt")), Some(PathBuf::from(r"C:\a\b.txt")));
        assert_eq!(preview_path(Path::new(r"\\?\UNC\srv\share\x.pdf")), Some(PathBuf::from(r"\\srv\share\x.pdf")));
        assert_eq!(preview_path(Path::new(r"\\srv\share\x.pdf")), Some(PathBuf::from(r"\\srv\share\x.pdf")));
        assert_eq!(preview_path(Path::new("H:/dir/a.png")), Some(PathBuf::from(r"H:\dir\a.png")));
        assert_eq!(preview_path(Path::new(r"relative\file.txt")), None);
        assert_eq!(preview_path(Path::new(r"\\?\Volume{1}\x")), None);
    }

    #[test]
    fn a_follow_does_not_drop_an_unhandled_space() {
        let mut slot = Some(Request::Space(PathBuf::from(r"C:\a.png")));
        enqueue_pending(&mut slot, Request::Follow(PathBuf::from(r"C:\b.png")));
        assert_eq!(slot, Some(Request::Space(PathBuf::from(r"C:\a.png"))));
        enqueue_pending(&mut slot, Request::Space(PathBuf::from(r"C:\c.png")));
        assert_eq!(slot, Some(Request::Space(PathBuf::from(r"C:\c.png"))));
    }
}
