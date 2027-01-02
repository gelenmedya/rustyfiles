//! Explorer sometimes activates a new /select frame while it is still hidden. At SHOW it can
//! then take the keyboard without a second activation. A WinEvent arrives too late to stop this.
//! Windows requires this callback in a DLL for a window belonging to another process.

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::WindowsAndMessaging::{
    CBTACTIVATESTRUCT, CallNextHookEx, GUITHREADINFO, GetForegroundWindow, GetGUIThreadInfo, GetLayeredWindowAttributes,
    GetPropW, GetWindowThreadProcessId, HCBT_ACTIVATE, IsIconic, IsWindowVisible, LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, SetForegroundWindow, SetPropW,
};
use windows::core::w;

fn fresh(since: u32, now: u32) -> bool {
    since != 0 && now.wrapping_sub(since) < 2200
}

fn out_of_sight(frame: HWND) -> bool {
    let mut alpha = 255;
    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
    !unsafe { IsWindowVisible(frame) }.as_bool() || (unsafe { GetLayeredWindowAttributes(frame, None, Some(&mut alpha), Some(&mut flags)) }.is_ok()
        && flags.0 & LWA_ALPHA.0 != 0 && alpha == 0)
}

fn keep_keyboard(frame: HWND) -> bool {
    unsafe {
        let folder = HWND(GetPropW(frame, w!("rustyfiles.SelectFolder")).0);
        if folder.is_invalid()
            || GetPropW(folder, w!("rustyfiles.FileManager")).is_invalid()
            || !fresh(GetPropW(frame, w!("rustyfiles.SelectSince")).0 as u32, GetTickCount()) || !out_of_sight(frame) {
            return false;
        }

        // Keep the user's new choice if they switched away before SHOW. Windows can switch
        // queues before it asks about activation, leaving no foreground window at all. Only
        // return to the last foreground window while its own thread still has it active.
        let front = GetForegroundWindow();
        if !front.is_invalid() {
            return front != frame;
        }
        let previous = HWND(GetPropW(frame, w!("rustyfiles.SelectFront")).0);
        if previous.is_invalid() || previous == frame || !IsWindowVisible(previous).as_bool() || IsIconic(previous).as_bool() {
            return false;
        }
        let thread = GetWindowThreadProcessId(previous, None);
        let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        if thread == 0 || GetGUIThreadInfo(thread, &mut info).is_err() || info.hwndActive != previous {
            return false;
        }
        // A delayed deactivation can otherwise clear the file manager's own focus after the return.
        if previous == folder {
            let _ = SetPropW(frame, w!("rustyfiles.SelectReturn"), Some(HANDLE(GetTickCount() as *mut _)));
            let _ = SetPropW(folder, w!("rustyfiles.SelectFrame"), Some(HANDLE(frame.0)));
        }
        GetForegroundWindow().is_invalid() && SetForegroundWindow(previous).as_bool()
    }
}

/// # Safety
/// Windows passes a CBTACTIVATESTRUCT for HCBT_ACTIVATE. Always leave a mouse activation alone.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn RustyFilesSelectActivation(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HCBT_ACTIVATE as i32 && l.0 != 0 && !unsafe { (*(l.0 as *const CBTACTIVATESTRUCT)).fMouse }.as_bool()
        && keep_keyboard(HWND(w.0 as *mut _)) {
        return LRESULT(1);
    }
    unsafe { CallNextHookEx(None, code, w, l) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_mark_cannot_stop_activation_even_if_the_watcher_stopped() {
        assert!(!fresh(0, 10));
        assert!(fresh(9, 2208));
        assert!(!fresh(9, 2209));
        assert!(fresh(u32::MAX - 50, 60));
        assert!(!fresh(u32::MAX - 50, 2200));
        assert!(!fresh(100, 99));
    }

    #[test]
    fn an_unmarked_window_is_left_alone() {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WINDOW_STYLE, WS_EX_TOOLWINDOW};
        let frame = unsafe { CreateWindowExW(WS_EX_TOOLWINDOW, w!("STATIC"), w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, None, None, None, None) }.unwrap();
        assert!(out_of_sight(frame));
        assert!(!keep_keyboard(frame));
        unsafe { DestroyWindow(frame) }.unwrap();
    }
}
