//! A Settings link opened while Explorer was gone can leave a running app without its frame (issue 2279).
//! Ask Windows to activate that app once. Sending a second ms-settings: link could change the requested page.

use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWM_CLOAKED_SHELL, DwmGetWindowAttribute};
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Com::{CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoAllowSetForegroundWindow, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Shell::{AO_NONE, ApplicationActivationManager, IApplicationActivationManager};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowThreadProcessId, IsIconic, IsWindowVisible};
use windows::core::{PCWSTR, PWSTR, w};

use super::{tbwin, wide};

const SETTINGS: &str = "windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel";

fn is_settings(pid: u32) -> bool {
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    // SAFETY: a query-only handle and a buffer of len characters. The returned length includes the final NUL.
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let result = GetApplicationUserModelId(h, &mut len, Some(PWSTR(buf.as_mut_ptr())));
        let _ = CloseHandle(h);
        if result.is_err() || len < 2 || len as usize > buf.len() {
            return false;
        }
        String::from_utf16_lossy(&buf[..len as usize - 1]).eq_ignore_ascii_case(SETTINGS)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Request {
    window: HWND,
    pid: u32,
    started: u64,
}

fn can_finish(request: Request, current: Option<Request>, still_needed: impl FnOnce() -> bool) -> bool {
    current == Some(request) && still_needed()
}

fn in_gap(started: u64, exited: u64, restored: u64) -> bool {
    exited < started && started <= restored
}

// Once Settings has a frame, its CoreWindow is a child. Only consider a top-level window on this desktop
// that Windows is still hiding. Ignore older windows, minimized windows and anything we cannot identify.
fn waiting(exited: u64, restored: u64) -> Option<Request> {
    let mut after = None;
    // SAFETY: query windows on this desktop only. The attribute is a DWORD. Any window may go away between calls.
    unsafe {
        // Bound the walk even if windows are being created or reordered while we look.
        for _ in 0..128 {
            let window = FindWindowExW(None, after, w!("Windows.UI.Core.CoreWindow"), PCWSTR::null()).ok()?;
            after = Some(window);
            let mut pid = 0;
            let mut cloak = 0u32;
            if !IsWindowVisible(window).as_bool() || IsIconic(window).as_bool()
                || GetWindowThreadProcessId(window, Some(&mut pid)) == 0
                || DwmGetWindowAttribute(window, DWMWA_CLOAKED, (&raw mut cloak).cast(), size_of::<u32>() as u32).is_err()
                || cloak != DWM_CLOAKED_SHELL {
                continue;
            }
            if let Some(started) = tbwin::process_start_time(pid)
                && in_gap(started, exited, restored) && is_settings(pid) {
                return Some(Request { window, pid, started });
            }
        }
    }
    None
}

// Give Windows time to attach its own frame. After COM starts, check the exact window and process again
// so that closing Settings, changing the next shell or signing out cancels the request.
pub(super) fn finish(exited: u64, restored: u64, mut still_needed: impl FnMut() -> bool) -> Result<Option<u32>, String> {
    for _ in 0..5 {
        std::thread::sleep(Duration::from_millis(400));
        let Some(request) = waiting(exited, restored) else { continue };
        std::thread::sleep(Duration::from_millis(350));
        // SAFETY: this is the guard's worker thread. Drop the COM object before balancing CoInitializeEx.
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().map_err(|e| e.to_string())?;
            let result = CoCreateInstance::<_, IApplicationActivationManager>(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)
                .and_then(|manager| {
                    if !can_finish(request, waiting(exited, restored), &mut still_needed) {
                        return Ok(None);
                    }
                    let _ = CoAllowSetForegroundWindow(&manager, None);
                    let id = wide(SETTINGS);
                    manager.ActivateApplication(PCWSTR(id.as_ptr()), PCWSTR::null(), AO_NONE).map(Some)
                });
            CoUninitialize();
            return result.map_err(|e| format!("Windows could not finish opening Settings: {e}"));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_or_replaced_window_cancels_the_request() {
        let first = Request { window: HWND::default(), pid: 7, started: 10 };
        assert!(!can_finish(first, None, || true));
        assert!(!can_finish(first, Some(Request { pid: 8, ..first }), || true));
        assert!(!can_finish(first, Some(Request { started: 11, ..first }), || true));
        let other = HWND(std::ptr::dangling_mut());
        assert!(!can_finish(first, Some(Request { window: other, ..first }), || true));
    }

    #[test]
    fn only_finish_the_same_request_while_the_shell_change_is_still_pending() {
        let request = Request { window: HWND::default(), pid: 7, started: 10 };
        assert!(!can_finish(request, Some(request), || false));
        assert!(can_finish(request, Some(request), || true));
    }

    #[test]
    fn leave_settings_alone_if_it_started_before_explorer_exited_or_after_windows_recovered() {
        assert!(!in_gap(1, 2, 5));
        assert!(!in_gap(2, 2, 5));
        assert!(in_gap(3, 2, 5));
        assert!(!in_gap(6, 2, 5));
        assert!(!in_gap(3, 5, 2));
    }
}
