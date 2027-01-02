//! After choosing rustyfiles as the next shell and clicking Later, Explorer still handles Windows app launches.
//! If it exits, Settings can stop opening (issues 771 and 2279). Restore just the Windows app host in this session.

use std::path::Path;
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, ERROR_NO_MORE_FILES, GetLastError};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, RegCloseKey, RegOpenKeyExW};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::GetShellWindow;
use windows::core::{PCWSTR, w};

use super::procs;
use super::session::{Names, RealSession};
use super::wide;
use crate::machine::EXPLORER_WAIT_MS;
use crate::sys::Session;
use crate::winro;

fn pending(value: Option<&str>, guard: &Path) -> bool {
    let Some(value) = value else { return false };
    let v = value.trim();
    let path = v.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(v);
    guard.as_os_str().eq_ignore_ascii_case(std::ffi::OsStr::new(path))
}

fn session_id(pid: u32) -> Option<u32> {
    let mut id = 0;
    // SAFETY: a plain query with a valid out-pointer.
    unsafe { ProcessIdToSessionId(pid, &mut id) }.ok().map(|()| id)
}

// ShellAppRuntime can run startup programs a second time. Only proceed if Explorer already left both
// marks for this session. Unlike the guard at sign-in, this guard must never create them (issue 2952).
fn startup_ran(id: u32) -> bool {
    procs::STARTUP_MARKERS.iter().all(|name| {
        let path = wide(&procs::startup_marker_path(id, name));
        let mut key = HKEY::default();
        // SAFETY: path is NUL-terminated. Each successfully opened key is closed once.
        unsafe {
            if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr()), None, KEY_QUERY_VALUE, &mut key).is_err() {
                return false;
            }
            let _ = RegCloseKey(key);
        }
        true
    })
}

fn could_own_desktop(name: &str, id: u32, session: impl FnOnce() -> Option<u32>) -> bool {
    (name.eq_ignore_ascii_case("explorer.exe") || name.eq_ignore_ascii_case("ShellAppRuntime.exe"))
        && session().is_none_or(|other| other == id)
}

// A replacement process may have started without a desktop window yet. An incomplete snapshot is not safe to act on.
fn no_replacement(id: u32) -> bool {
    // SAFETY: the snapshot stays open for the walk. The structure has its required size, and we stay inside szExeFile.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return false };
        let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut next = Process32FirstW(snapshot, &mut entry);
        while next.is_ok() {
            let n = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..n]);
            if could_own_desktop(&name, id, || session_id(entry.th32ProcessID)) {
                break;
            }
            next = Process32NextW(snapshot, &mut entry);
        }
        let _ = CloseHandle(snapshot);
        next.is_err_and(|e| e.code() == ERROR_NO_MORE_FILES.to_hresult())
    }
}

fn ready(mut needed: impl FnMut() -> bool, startup_done: impl FnOnce() -> bool, alone: impl FnOnce() -> bool) -> bool {
    needed() && startup_done() && alone() && needed()
}

fn restore(guard: &Path, session: &mut RealSession, exited: u64, log: &mut dyn FnMut(&str)) -> Result<(), String> {
    let Some(id) = session_id(std::process::id()) else { return Ok(()) };
    let needed = || {
        pending(winro::read_shell_value().ok().flatten().as_deref(), guard)
            && !session.session_ending()
            // SAFETY: any owner, including one we cannot identify, rules out starting another shell.
            && unsafe { GetShellWindow().0.is_null() }
    };
    if !ready(needed, || startup_ran(id), || no_replacement(id)) || !procs::start_shell_app_runtime()? {
        return Ok(());
    }
    // A successful spawn alone does not tell us that Windows took the desktop.
    let runtime_owns_desktop = || procs::shell_window_program().is_some_and(|p| p.eq_ignore_ascii_case("ShellAppRuntime.exe"));
    if !runtime_owns_desktop() {
        return Err("ShellAppRuntime did not take the desktop".into());
    }
    // SAFETY: Windows gives the current time in the same units as the process creation and exit times.
    let restored = procs::ticks(unsafe { GetSystemTimeAsFileTime() });
    procs::hide_shell_app_runtime_desktop();
    log("ShellAppRuntime owns the desktop after Explorer exited");
    let still_needed = || !session.session_ending() && runtime_owns_desktop()
        && pending(winro::read_shell_value().ok().flatten().as_deref(), guard);
    if let Some(pid) = super::settings::finish(exited, restored, still_needed)? {
        log(&format!("Windows activated the pending Settings request (PID {pid})"));
    }
    Ok(())
}

/// Only the guard linked to the Dock watches Explorer. It exits with that guard.
pub fn watch_explorer(log: &mut dyn FnMut(&str)) -> Result<(), String> {
    let guard = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut session = RealSession::new(Names::real());
    while let Some(exited) = procs::wait_for_explorer_exit() {
        // Let an ordinary Explorer restart finish. If it returned, wait on the new process instead.
        std::thread::sleep(Duration::from_millis(EXPLORER_WAIT_MS));
        // SAFETY: a plain query of the current desktop.
        if !unsafe { GetShellWindow().0.is_null() } {
            continue;
        }
        // Two linked guards must not start two copies. Never take the sign-in guard's own mutex.
        // SAFETY: the name is a static wide string. Close our handle on either result.
        let lock = unsafe { CreateMutexW(None, false, w!("Local\\rustyfiles-app-runtime-recovery")) }.map_err(|e| e.to_string())?;
        let busy = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        let result = if busy { Ok(()) } else { restore(&guard, &mut session, exited, log) };
        unsafe { let _ = CloseHandle(lock); }
        return result;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_selected_copy_can_restore_windows_apps() {
        let guard = Path::new(r"C:\My App\rustyfiles-shellguard.exe");
        assert!(pending(Some(r#""c:\my app\rustyfiles-shellguard.exe""#), guard));
        assert!(pending(guard.to_str(), guard));
        assert!(!pending(None, guard));
        assert!(!pending(Some("explorer.exe"), guard));
        assert!(!pending(Some(r"C:\Other\rustyfiles-shellguard.exe"), guard));
        assert!(!pending(Some(r#""C:\My App\rustyfiles-shellguard.exe" --panic"#), guard));
    }

    #[test]
    fn a_windows_host_in_this_session_may_still_be_starting() {
        for name in ["Explorer.EXE", "ShellAppRuntime.exe"] {
            assert!(could_own_desktop(name, 3, || Some(3)));
            assert!(could_own_desktop(name, 3, || None));
            assert!(!could_own_desktop(name, 3, || Some(2)));
        }
        assert!(!could_own_desktop("notepad.exe", 3, || panic!("unrelated program")));
    }

    #[test]
    fn no_start_if_explorer_returns_or_the_user_changes_the_shell() {
        assert!(!ready(|| false, || panic!("no need to check startup"), || true));
        let mut pending = [true, false].into_iter();
        assert!(!ready(|| pending.next().unwrap(), || true, || true));
    }

    #[test]
    fn startup_must_have_run_and_no_other_shell_can_be_starting() {
        assert!(!ready(|| true, || false, || panic!("startup incomplete")));
        assert!(!ready(|| true, || true, || false));
        assert!(ready(|| true, || true, || true));
    }
}
