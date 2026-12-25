//! A Windows key tap in an elevated game can reach only Windows (issues 4972, 3090).
//! While such a game is in front, the Dock owns a one-bit event that the optional
//! elevated `rustyfiles-winkey.exe` helper can signal when the user taps the Windows key.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows::Win32::Foundation::{HANDLE, HWND, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
use windows::core::PCWSTR;

/// Only a one-bit notification crosses the privilege boundary. The dock owns the event
/// while this specific game has focus. The optional helper cannot launch programs for it.
pub fn tap_event(pid: u32, game: isize) -> Vec<u16> {
    format!("Local\\rustyfiles-WinTap-{pid}-{game:x}\0").encode_utf16().collect()
}

#[derive(Default)]
pub struct GameTap {
    /// Check the token once per foreground change, not four times a second.
    checked: Option<(isize, u32, bool)>,
    event: Option<(isize, OwnedHandle)>,
}

impl GameTap {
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
        let elevated = match self.checked {
            Some((h, p, elevated)) if h == front && p == pid => elevated,
            _ => pid != 0 && crate::single_instance::front_out_of_reach(),
        };
        let game = elevated && super::fullscreen::foreground_is_fullscreen();
        if front != crate::window::foreground() {
            return None;
        }
        self.checked = Some((front, pid, elevated));
        if !game {
            self.event = None;
            return None;
        }
        if self.event.as_ref().is_none_or(|(h, _)| *h != front) {
            let name = tap_event(std::process::id(), front);
            // SAFETY: a new auto-reset event, with its handle transferred to the owner.
            let event = unsafe { CreateEventW(None, false, false, PCWSTR(name.as_ptr())).ok()? };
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
    fn tap_event_names_the_dock_pid_and_game_window() {
        let name = tap_event(1234, 0x1a2b);
        let text = String::from_utf16(&name[..name.len() - 1]).unwrap();
        assert_eq!(text, "Local\\rustyfiles-WinTap-1234-1a2b");
        assert_eq!(name.last(), Some(&0));
    }
}
