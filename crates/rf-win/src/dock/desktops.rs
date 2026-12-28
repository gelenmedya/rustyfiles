//! Reading Windows' virtual desktops from the registry and stepping between them (#3343).
//!
//! WHY REGISTRY + SENDINPUT. Windows keeps the ordered list of virtual desktops in `Explorer\VirtualDesktops\VirtualDesktopIDs`
//! (16 bytes per GUID), each custom name in `Explorer\VirtualDesktops\Desktops\{guid}\Name`, and the active desktop's GUID in
//! `Explorer\VirtualDesktops\CurrentVirtualDesktop` on Windows 11 or `Explorer\SessionInfo\<session>\VirtualDesktops\CurrentVirtualDesktop`
//! on Windows 10. Reading those keys is read-only and never touches undocumented `IVirtualDesktopManagerInternal` COM interfaces
//! whose IIDs shift across Windows builds, while balanced `SendInput` chords (`Win+Ctrl+Left`, `Win+Ctrl+Right`, `Win+Ctrl+D`,
//! `Win+Ctrl+F4`, `Win+Tab`) execute directly on the host machine—even when the user clicks from a remote-desktop browser or phone
//! where the local OS locks the Windows key.
//!
//! All registry reads and multi-step desktop jumps belong on a background thread.

use std::time::Duration;

use rf_core::desktop::wallpaper::{KEY_VIRTUAL_DESKTOPS, guid_string};

/// One virtual desktop in Windows' order (`index` is 0-based: `Desktop 1` is `0`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VirtualDesktopEntry {
    pub index: usize,
    pub guid: String,
    /// Custom name set by the user in Windows, trimmed; `None` when unnamed ("Desktop 1", ...).
    pub name: Option<String>,
    pub current: bool,
}

/// All virtual desktops currently known to Windows and which one is active.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VirtualDesktopSnapshot {
    pub items: Vec<VirtualDesktopEntry>,
    pub current_index: usize,
}

impl Default for VirtualDesktopSnapshot {
    fn default() -> Self {
        Self {
            items: vec![VirtualDesktopEntry { index: 0, guid: String::new(), name: None, current: true }],
            current_index: 0,
        }
    }
}

/// Pure parser for `VirtualDesktopIDs` (`16 * N` bytes), `CurrentVirtualDesktop` (16 bytes), and optional per-GUID names.
pub fn parse_snapshot(
    ids_bytes: Option<&[u8]>,
    current_bytes: Option<&[u8]>,
    read_name: impl Fn(&str) -> Option<String>,
) -> VirtualDesktopSnapshot {
    let guids: Vec<String> = ids_bytes
        .map(|b| b.chunks_exact(16).filter_map(guid_string).collect())
        .unwrap_or_default();
    if guids.is_empty() {
        return VirtualDesktopSnapshot::default();
    }
    let current_guid = current_bytes.and_then(guid_string);
    let current_index = current_guid
        .as_deref()
        .and_then(|cur| guids.iter().position(|g| g.eq_ignore_ascii_case(cur)))
        .unwrap_or(0);
    let items = guids
        .into_iter()
        .enumerate()
        .map(|(index, guid)| {
            let name = read_name(&guid).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            VirtualDesktopEntry { index, guid, name, current: index == current_index }
        })
        .collect();
    VirtualDesktopSnapshot { items, current_index }
}

/// Signed number of adjacent steps needed to move from `from` to `to` (negative: left/previous, positive: right/next).
pub fn steps_between(from: usize, to: usize) -> i32 {
    to as i32 - from as i32
}

fn current_session_id() -> u32 {
    use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows::Win32::System::Threading::GetCurrentProcessId;
    let mut sid = 0u32;
    let _ = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut sid) };
    sid
}

fn read_reg_bytes(subkey: &str, value: &str) -> Option<Vec<u8>> {
    let key = windows_registry::CURRENT_USER.open(subkey).ok()?;
    let val = key.get_value(value).ok()?;
    Some(val.to_vec())
}

fn read_reg_string(subkey: &str, value: &str) -> Option<String> {
    windows_registry::CURRENT_USER.open(subkey).ok()?.get_string(value).ok()
}

/// Reads the current virtual desktops from `HKCU` (Windows 11 and Windows 10 `SessionInfo` fallback). Call off the UI thread.
pub fn read_snapshot() -> VirtualDesktopSnapshot {
    let ids = read_reg_bytes(KEY_VIRTUAL_DESKTOPS, "VirtualDesktopIDs");
    let current = read_reg_bytes(KEY_VIRTUAL_DESKTOPS, "CurrentVirtualDesktop").or_else(|| {
        let session_key = format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\SessionInfo\{}\VirtualDesktops", current_session_id());
        read_reg_bytes(&session_key, "CurrentVirtualDesktop")
    });
    parse_snapshot(ids.as_deref(), current.as_deref(), |guid| {
        let sub = format!(r"{KEY_VIRTUAL_DESKTOPS}\Desktops\{guid}");
        read_reg_string(&sub, "Name")
    })
}

/// Steps `delta` virtual desktops left (`delta < 0`) or right (`delta > 0`) on a background thread.
pub fn step_by(delta: i32) {
    let count = delta.unsigned_abs().min(32);
    for i in 0..count {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(35));
        }
        if delta < 0 {
            super::triggers::previous_desktop();
        } else {
            super::triggers::next_desktop();
        }
    }
}

/// Marks a popup window with `WS_EX_TOOLWINDOW` (and clears `WS_EX_APPWINDOW`) so Windows DWM keeps it visible across virtual
/// desktop switches while the user clicks Previous / Next / New desktop inside it.
pub fn pin_across_desktops(hwnd: isize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GetWindowLongPtrW, SetWindowLongPtrW, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW};
    if hwnd == 0 {
        return;
    }
    let h = HWND(hwnd as *mut _);
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        let want = (ex | WS_EX_TOOLWINDOW.0) & !WS_EX_APPWINDOW.0;
        if want != ex {
            SetWindowLongPtrW(h, GWL_EXSTYLE, want as isize);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_snapshot, steps_between};

    const GUID_A: [u8; 16] = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10];
    const GUID_B: [u8; 16] = [0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x20];
    const GUID_C: [u8; 16] = [0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x2b, 0x2c, 0x2d, 0x2e, 0x2f, 0x30];

    #[test]
    fn empty_or_missing_registry_values_report_one_active_desktop() {
        let s = parse_snapshot(None, None, |_| None);
        assert_eq!(s.items.len(), 1);
        assert_eq!(s.current_index, 0);
        assert!(s.items[0].current);
        assert_eq!(s.items[0].name, None);
    }

    #[test]
    fn multiple_desktops_preserve_order_active_guid_and_trimmed_names() {
        let mut all = Vec::new();
        all.extend_from_slice(&GUID_A);
        all.extend_from_slice(&GUID_B);
        all.extend_from_slice(&GUID_C);
        let s = parse_snapshot(Some(&all), Some(&GUID_B), |g| {
            if g.starts_with("{14131211-") { Some("  Work  ".into()) } else { Some("   ".into()) }
        });
        assert_eq!(s.items.len(), 3);
        assert_eq!(s.current_index, 1);
        assert!(!s.items[0].current && s.items[1].current && !s.items[2].current);
        assert_eq!(s.items[0].name, None);
        assert_eq!(s.items[1].name.as_deref(), Some("Work"));
        assert_eq!(s.items[2].name, None);
    }

    #[test]
    fn unknown_current_guid_defaults_cleanly_to_the_first_desktop() {
        let mut two = Vec::new();
        two.extend_from_slice(&GUID_A);
        two.extend_from_slice(&GUID_B);
        let s = parse_snapshot(Some(&two), Some(&GUID_C), |_| None);
        assert_eq!(s.current_index, 0);
        assert!(s.items[0].current && !s.items[1].current);
    }

    #[test]
    fn steps_between_computes_signed_direction_and_distance() {
        assert_eq!(steps_between(0, 2), 2);
        assert_eq!(steps_between(2, 0), -2);
        assert_eq!(steps_between(1, 1), 0);
    }
}
