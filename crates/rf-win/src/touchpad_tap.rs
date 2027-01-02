//! Windows Precision Touchpad 3- and 4-finger tap settings and OS-level tap actions (#4541, #4626).
//!
//! When rustyfiles runs as the Windows shell (`ShellMode::Shell`, `explorer.exe` not running),
//! multi-finger Precision Touchpad tap actions stop working because `explorer.exe` is what handles
//! them. The user's chosen actions remain in `HKCU\Software\Microsoft\Windows\CurrentVersion\PrecisionTouchPad`,
//! so we read Windows' own settings rather than adding a duplicate toggle in rustyfiles.

use crate::shellhost::ShellMode;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEINPUT, SendInput, VK_MEDIA_PLAY_PAUSE,
};

/// Which multi-finger Precision Touchpad tap gesture occurred.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapFingers {
    Three,
    Four,
}

/// The Windows Precision Touchpad tap actions rustyfiles can carry out in `ShellMode::Shell`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapAction {
    MiddleClick,
    Search,
    NotificationPanel,
    PlayPause,
}

/// Resolved 3- and 4-finger tap actions read from Windows' Precision Touchpad settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TapSettings {
    pub three_finger: Option<TapAction>,
    pub four_finger: Option<TapAction>,
}

impl TapSettings {
    /// Returns the configured action for `fingers`, or `None` when disabled/unsupported.
    pub fn action_for(self, fingers: TapFingers) -> Option<TapAction> {
        match fingers {
            TapFingers::Three => self.three_finger,
            TapFingers::Four => self.four_finger,
        }
    }
}

/// Maps a raw `ThreeFingerTapEnabled` / `FourFingerTapEnabled` REG_DWORD value to a [`TapAction`].
///
/// Windows omits these values until the user changes them from their defaults (`1` Search for
/// 3-finger tap, `2` Notification panel for 4-finger tap). Custom (`65535`) and unknown values
/// are ignored safely. Note: 3-/4-finger taps are intentionally NOT gated on `TapsEnabled`, which
/// only controls single-finger tap-to-click (#4541, #4626).
pub fn map_tap_value(fingers: TapFingers, raw: Option<u32>) -> Option<TapAction> {
    let code = raw.unwrap_or(match fingers {
        TapFingers::Three => 1,
        TapFingers::Four => 2,
    });
    match code {
        1 => Some(TapAction::Search),
        2 => Some(TapAction::NotificationPanel),
        3 => Some(TapAction::PlayPause),
        4 => Some(TapAction::MiddleClick),
        // 0 is disabled, 65535 is Windows' "Custom" shortcut, and any other code is unknown.
        _ => None,
    }
}

/// Builds [`TapSettings`] from the raw optional `ThreeFingerTapEnabled` and `FourFingerTapEnabled`
/// registry values. Pure; suitable for unit tests without touching the live registry.
pub fn settings_from_raw(three: Option<u32>, four: Option<u32>) -> TapSettings {
    TapSettings {
        three_finger: map_tap_value(TapFingers::Three, three),
        four_finger: map_tap_value(TapFingers::Four, four),
    }
}

/// Whether rustyfiles should handle Precision Touchpad 3- and 4-finger taps.
///
/// True only in `ShellMode::Shell` (no Explorer running) so Explorer and rustyfiles never
/// double-fire a tap action in `ShellMode::Beside` (#4541, #4626).
pub fn should_handle_taps(mode: Option<ShellMode>) -> bool {
    mode == Some(ShellMode::Shell)
}

/// Reads the user's Precision Touchpad 3- and 4-finger tap actions from the Windows registry.
///
/// Missing keys or values fall back cleanly to Windows' defaults. Never panics; do not call on
/// the UI thread.
pub fn read_settings() -> TapSettings {
    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\PrecisionTouchPad";
    let key = windows_registry::CURRENT_USER.open(KEY).ok();
    let three = key.as_ref().and_then(|k| k.get_u32("ThreeFingerTapEnabled").ok());
    let four = key.as_ref().and_then(|k| k.get_u32("FourFingerTapEnabled").ok());
    settings_from_raw(three, four)
}

/// Builds the two `INPUT_MOUSE` events for a middle mouse button click (down, then up).
fn middle_click_inputs() -> [INPUT; 2] {
    [
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT { dwFlags: MOUSEEVENTF_MIDDLEDOWN, ..Default::default() },
            },
        },
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT { dwFlags: MOUSEEVENTF_MIDDLEUP, ..Default::default() },
            },
        },
    ]
}

/// Builds the two `INPUT_KEYBOARD` events for a Play/Pause media key tap (down, then up).
fn play_pause_inputs() -> [INPUT; 2] {
    let key = |up: bool| {
        // VK_MEDIA_PLAY_PAUSE is an extended key (matches dock/triggers.rs convention for extended VKs).
        let mut flags = KEYEVENTF_EXTENDEDKEY.0;
        if up {
            flags |= KEYEVENTF_KEYUP.0;
        }
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_MEDIA_PLAY_PAUSE,
                    wScan: 0,
                    dwFlags: KEYBD_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    };
    [key(false), key(true)]
}

/// Injects a middle mouse button click (down and up together) in one `SendInput` call.
///
/// Never call on the UI thread. Returns `true` when Windows accepted both events (a higher
/// integrity foreground window can block injected input via UIPI).
pub fn send_middle_click() -> bool {
    let inputs = middle_click_inputs();
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) as usize == inputs.len() }
}

/// Injects a Play/Pause media key tap (down and up together) in one `SendInput` call.
///
/// Never call on the UI thread. Returns `true` when Windows accepted both events.
pub fn send_play_pause() -> bool {
    let inputs = play_pause_inputs();
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) as usize == inputs.len() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_tap_value_covers_defaults_known_codes_custom_and_unknown() {
        // Missing values use Windows' defaults: Search for 3-finger, Notification panel for 4-finger.
        assert_eq!(map_tap_value(TapFingers::Three, None), Some(TapAction::Search));
        assert_eq!(map_tap_value(TapFingers::Four, None), Some(TapAction::NotificationPanel));

        for fingers in [TapFingers::Three, TapFingers::Four] {
            assert_eq!(map_tap_value(fingers, Some(0)), None, "disabled");
            assert_eq!(map_tap_value(fingers, Some(1)), Some(TapAction::Search));
            assert_eq!(map_tap_value(fingers, Some(2)), Some(TapAction::NotificationPanel));
            assert_eq!(map_tap_value(fingers, Some(3)), Some(TapAction::PlayPause));
            assert_eq!(map_tap_value(fingers, Some(4)), Some(TapAction::MiddleClick));
            assert_eq!(map_tap_value(fingers, Some(65535)), None, "custom shortcut ignored");
            assert_eq!(map_tap_value(fingers, Some(5)), None);
            assert_eq!(map_tap_value(fingers, Some(99)), None);
            assert_eq!(map_tap_value(fingers, Some(u32::MAX)), None);
        }
    }

    #[test]
    fn settings_from_raw_and_action_for_resolve_each_finger_count() {
        let defaults = settings_from_raw(None, None);
        assert_eq!(defaults.action_for(TapFingers::Three), Some(TapAction::Search));
        assert_eq!(defaults.action_for(TapFingers::Four), Some(TapAction::NotificationPanel));

        let custom = settings_from_raw(Some(4), Some(3));
        assert_eq!(custom.action_for(TapFingers::Three), Some(TapAction::MiddleClick));
        assert_eq!(custom.action_for(TapFingers::Four), Some(TapAction::PlayPause));

        let disabled = settings_from_raw(Some(0), Some(65535));
        assert_eq!(disabled.action_for(TapFingers::Three), None);
        assert_eq!(disabled.action_for(TapFingers::Four), None);
    }

    #[test]
    fn should_handle_taps_is_true_only_in_shell_mode() {
        assert!(should_handle_taps(Some(ShellMode::Shell)));
        assert!(!should_handle_taps(Some(ShellMode::Beside)));
        assert!(!should_handle_taps(None));
    }

    #[test]
    fn middle_click_inputs_are_down_then_up_mouse_events() {
        let inputs = middle_click_inputs();
        assert_eq!(inputs.len(), 2);
        assert_eq!(inputs[0].r#type, INPUT_MOUSE);
        assert_eq!(inputs[1].r#type, INPUT_MOUSE);
        unsafe {
            assert_eq!(inputs[0].Anonymous.mi.dwFlags, MOUSEEVENTF_MIDDLEDOWN);
            assert_eq!(inputs[0].Anonymous.mi.dx, 0);
            assert_eq!(inputs[0].Anonymous.mi.dy, 0);
            assert_eq!(inputs[0].Anonymous.mi.mouseData, 0);

            assert_eq!(inputs[1].Anonymous.mi.dwFlags, MOUSEEVENTF_MIDDLEUP);
            assert_eq!(inputs[1].Anonymous.mi.dx, 0);
            assert_eq!(inputs[1].Anonymous.mi.dy, 0);
            assert_eq!(inputs[1].Anonymous.mi.mouseData, 0);
        }
    }

    #[test]
    fn play_pause_inputs_are_extended_media_key_down_then_up() {
        let inputs = play_pause_inputs();
        assert_eq!(inputs.len(), 2);
        assert_eq!(inputs[0].r#type, INPUT_KEYBOARD);
        assert_eq!(inputs[1].r#type, INPUT_KEYBOARD);
        unsafe {
            assert_eq!(inputs[0].Anonymous.ki.wVk, VK_MEDIA_PLAY_PAUSE);
            assert_eq!(inputs[0].Anonymous.ki.wScan, 0);
            assert_eq!(inputs[0].Anonymous.ki.dwFlags, KEYEVENTF_EXTENDEDKEY);

            assert_eq!(inputs[1].Anonymous.ki.wVk, VK_MEDIA_PLAY_PAUSE);
            assert_eq!(inputs[1].Anonymous.ki.wScan, 0);
            assert_eq!(
                inputs[1].Anonymous.ki.dwFlags,
                KEYBD_EVENT_FLAGS(KEYEVENTF_EXTENDEDKEY.0 | KEYEVENTF_KEYUP.0)
            );
        }
    }
}
