//! A Windows key tap in an elevated application can reach only Windows (issues 4972, 3090).
//! While such an application is in front, the Dock owns a one-bit event that the optional
//! elevated `rustyfiles-winkey.exe` helper can signal when the user taps the Windows key.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows::Win32::Foundation::{HANDLE, HWND, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
use windows::core::PCWSTR;

/// Only a one-bit notification crosses the privilege boundary. The dock owns the event
/// while this specific window has focus. The optional helper cannot launch programs for it.
pub fn tap_event(pid: u32, game: isize) -> Vec<u16> {
    format!("Local\\rustyfiles-WinTap-{pid}-{game:x}\0").encode_utf16().collect()
}

fn request_name(pid: u32) -> Vec<u16> {
    format!("Local\\rustyfiles-WinRequest-{pid}\0").encode_utf16().collect()
}

pub fn requested(pid: u32) -> bool {
    use windows::Win32::System::Threading::{OpenEventW, SYNCHRONIZATION_SYNCHRONIZE};
    let name = request_name(pid);
    let Ok(h) = (unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(name.as_ptr())) }) else { return false };
    drop(unsafe { OwnedHandle::from_raw_handle(h.0) });
    true
}

#[derive(Default)]
pub struct Helper {
    trace: Vec<(&'static str, OwnedHandle)>,
    enabled: bool,
    request: Option<OwnedHandle>,
}

// The elevated process only signals fixed milestones. The Dock owns the log (#4972).
const STAGES: [&str; 8] = ["ready", "hook-on", "hook-off", "hook-error", "clean-tap", "mask-ok", "mask-failed", "signal-sent"];
pub const EDGES: [&str; 4] = ["win-down-unflagged", "win-up-unflagged", "win-down-injected", "win-up-injected"];

// Windows reports injection, not which remote client (if any) sent the key.
// Coalesce edges until the next poll so the hook never blocks on logging.
pub fn edge(k: &crate::switcher::hook::RawKey) -> u32 {
    use crate::winkey::machine::{VK_LWIN, VK_RWIN};
    if !matches!(k.vk, VK_LWIN | VK_RWIN) { return 0; }
    1 << (2 * u32::from(k.injected()) + u32::from(!k.down))
}

pub fn trace_name(pid: u32, stage: &str) -> Vec<u16> {
    format!("Local\\rustyfiles-WinTrace-{pid}-{stage}\0").encode_utf16().collect()
}

impl Helper {
    pub fn update(&mut self, enabled: bool) {
        if enabled && !self.enabled && log::log_enabled!(log::Level::Info) {
            for stage in STAGES.into_iter().chain(EDGES) {
                let name = trace_name(std::process::id(), stage);
                if let Ok(h) = unsafe { CreateEventW(None, false, false, PCWSTR(name.as_ptr())) } {
                    self.trace.push((stage, unsafe { OwnedHandle::from_raw_handle(h.0) }));
                }
            }
        }
        for (stage, h) in &self.trace {
            if unsafe { WaitForSingleObject(HANDLE(h.as_raw_handle()), 0) } == WAIT_OBJECT_0 {
                log::info!("WinTrace helper: {stage}");
            }
        }
        if !enabled { self.trace.clear(); }
        self.update_with(enabled, || {
            // UAC can wait indefinitely. Keep the key service heartbeat running.
            let _ = std::thread::Builder::new().name("winkey-launch".into()).spawn(launch);
        });
    }

    fn update_with(&mut self, enabled: bool, start: impl FnOnce()) {
        // One UAC request per transition, even if the user declines (#4972).
        if self.enabled == enabled { return; }
        log::info!("WinTrace requested={enabled}");
        self.enabled = enabled;
        self.request = None;
        if !enabled { return; }
        let name = request_name(std::process::id());
        let Ok(h) = (unsafe { CreateEventW(None, true, false, PCWSTR(name.as_ptr())) }) else { return };
        self.request = Some(unsafe { OwnedHandle::from_raw_handle(h.0) });
        start();
    }
}

fn launch() {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::Shell::{ShellExecuteExW, SHELLEXECUTEINFOW};
    use windows::core::w;
    let Ok(exe) = std::env::current_exe() else { return };
    let file = exe.with_file_name("rustyfiles-winkey.exe");
    if !file.is_file() {
        log::warn!("keys: missing rustyfiles-winkey.exe");
        return;
    }
    let path: Vec<u16> = file.as_os_str().encode_wide().chain([0]).collect();
    let args: Vec<u16> = std::process::id().to_string().encode_utf16().chain([0]).collect();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(path.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        ..Default::default()
    };
    if let Err(e) = unsafe { ShellExecuteExW(&mut info) } {
        log::warn!("keys: Windows key helper did not start: {e}");
    }
}

#[derive(Default)]
pub struct ElevatedTap {
    /// Check the token once per foreground change, not four times a second.
    checked: Option<(isize, u32, bool)>,
    event: Option<(isize, OwnedHandle)>,
}

// A normal window can need the same handoff as a full-screen game (#2071, #5431).
// An unreadable token alone does not justify enabling an elevated keyboard hook.
fn needs_helper(dock: Option<bool>, foreground: Option<bool>) -> bool {
    dock == Some(false) && foreground == Some(true)
}

impl ElevatedTap {

    pub fn poll(&mut self, enabled: bool) -> Option<isize> {
        if !enabled {
            *self = Self::default();
            return None;
        }
        let front = crate::window::foreground();
        let hwnd = HWND(front as *mut _);
        let mut pid = 0;
        if front != 0 {
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        }
        let eligible = match self.checked {
            Some((h, p, eligible)) if h == front && p == pid => eligible,
            _ => {
                use crate::single_instance::elevation_of;
                pid != 0 && pid != std::process::id()
                    && needs_helper(elevation_of(None), elevation_of(Some(pid)))
            }
        };
        if front != crate::window::foreground() {
            self.event = None;
            return None;
        }
        if self.checked != Some((front, pid, eligible)) {
            self.event = None;
            log::info!("WinTrace foreground pid={pid} eligible={eligible}");
        }
        self.checked = Some((front, pid, eligible));
        if !eligible {
            self.event = None;
            return None;
        }
        if self.event.as_ref().is_none_or(|(h, _)| *h != front) {
            let name = tap_event(std::process::id(), front);
            // SAFETY: a new auto-reset event, with its handle transferred to the owner.
            let event = unsafe { CreateEventW(None, false, false, PCWSTR(name.as_ptr())).ok()? };
            log::info!("WinTrace listening hwnd={front:x}");
            self.event = Some((front, unsafe { OwnedHandle::from_raw_handle(event.0) }));
        }
        let event = &self.event.as_ref()?.1;
        (unsafe { WaitForSingleObject(HANDLE(event.as_raw_handle()), 0) } == WAIT_OBJECT_0).then_some(front)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_is_requested_once_and_disabling_releases_the_helper() {
        let mut helper = Helper::default();
        let mut calls = 0;
        let pid = std::process::id();
        for enabled in [false, true, true, true] {
            helper.update_with(enabled, || calls += 1);
            assert_eq!(requested(pid), enabled);
        }
        assert_eq!(calls, 1);
        helper.update_with(false, || panic!());
        assert!(!requested(pid));
        helper.update_with(true, || calls += 1);
        assert_eq!(calls, 2);
        drop(helper);
        assert!(!requested(pid));
    }

    #[test]
    fn only_a_confirmed_elevated_foreground_needs_a_normal_docks_helper() {
        for dock in [None, Some(false), Some(true)] {
            for front in [None, Some(false), Some(true)] {
                assert_eq!(needs_helper(dock, front), matches!((dock, front), (Some(false), Some(true))));
            }
        }
    }

    #[test]
    fn tap_event_names_the_dock_pid_and_game_window() {
        let name = tap_event(1234, 0x1a2b);
        let text = String::from_utf16(&name[..name.len() - 1]).unwrap();
        assert_eq!(text, "Local\\rustyfiles-WinTap-1234-1a2b");
        assert_eq!(name.last(), Some(&0));
    }
}
