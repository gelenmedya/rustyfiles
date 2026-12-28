//! Keystrokes the dock sends to Windows on the user's behalf: the Windows key (the Start menu) and Win+A (quick settings and
//! the Windows 10 Action Center) and Win+N (the Windows 11 notification centre and calendar).
//!
//! ONLY as the direct answer to the user's click on the element that stands for it. Never at start-up, never from a timer, never to
//! "warm something up": a key that was not asked for is a surprise in whatever window is in front. Each press goes out in ONE
//! `SendInput` call, key down and key up together, with the modifier released at the end, so no other input can slip in between and
//! the Windows key is never left held.

/// One step of a key sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyStep {
    /// Virtual-key code.
    pub vk: u16,
    pub up: bool,
}

pub const VK_LWIN: u16 = 0x5B;
pub const VK_TAB: u16 = 0x09;
pub const VK_LEFT: u16 = 0x25;
pub const VK_RIGHT: u16 = 0x27;
pub const VK_A: u16 = 0x41;
pub const VK_D: u16 = 0x44;
pub const VK_N: u16 = 0x4E;
pub const VK_F4: u16 = 0x73;
pub const VK_LCONTROL: u16 = 0xA2;

/// The steps of "hold the Windows key, tap `key`, release the Windows key" (no `key`: the Windows key alone).
pub fn win_chord(key: Option<u16>) -> Vec<KeyStep> {
    let mut v = vec![KeyStep { vk: VK_LWIN, up: false }];
    if let Some(k) = key {
        v.push(KeyStep { vk: k, up: false });
        v.push(KeyStep { vk: k, up: true });
    }
    v.push(KeyStep { vk: VK_LWIN, up: true });
    v
}

/// The steps of "hold Win+Ctrl, tap `key`, release Ctrl then Win": used by Windows' virtual-desktop shortcuts.
pub fn win_ctrl_chord(key: u16) -> Vec<KeyStep> {
    vec![
        KeyStep { vk: VK_LWIN, up: false },
        KeyStep { vk: VK_LCONTROL, up: false },
        KeyStep { vk: key, up: false },
        KeyStep { vk: key, up: true },
        KeyStep { vk: VK_LCONTROL, up: true },
        KeyStep { vk: VK_LWIN, up: true },
    ]
}

/// Whether every key that goes down comes up again, last pressed first released (the sequence leaves nothing held).
pub fn is_balanced(steps: &[KeyStep]) -> bool {
    let mut held: Vec<u16> = Vec::new();
    for s in steps {
        if s.up {
            // a key may be released while a later one is still held (a tap inside a chord), but it has to be held
            match held.iter().rposition(|&k| k == s.vk) {
                Some(i) => {
                    held.remove(i);
                }
                None => return false,
            }
        } else {
            held.push(s.vk);
        }
    }
    held.is_empty()
}

/// The Start menu: a tap of the Windows key.
pub fn start_menu_steps() -> Vec<KeyStep> {
    win_chord(None)
}

/// Quick settings: Win+A. On Windows 10 the same chord opens Action Center and the quick action tiles live there.
pub fn quick_settings_steps() -> Vec<KeyStep> {
    win_chord(Some(VK_A))
}

/// The notification centre and the calendar. Win+N on Windows 11. Win+A on Windows 10 where Win+N does not exist and the
/// letter would fall through to the focused window as text (issue 2903). An unreadable build also sends Win+A because that
/// chord opens a panel on both versions and never types a letter.
pub fn notification_center_steps() -> Vec<KeyStep> {
    notification_center_steps_for_build(crate::osver::build())
}

/// [`notification_center_steps`] for a build number. Pure.
pub fn notification_center_steps_for_build(build: u32) -> Vec<KeyStep> {
    if build >= crate::osver::WIN11_BUILD {
        win_chord(Some(VK_N))
    } else {
        win_chord(Some(VK_A))
    }
}

/// Virtual-key codes that carry the extended-key scan prefix (`KEYEVENTF_EXTENDEDKEY`), including the Windows key and the
/// dedicated arrow keys so Windows never mistakes them for the numeric keypad.
pub const fn is_extended_vk(vk: u16) -> bool {
    matches!(vk, VK_LWIN | VK_LEFT | VK_RIGHT)
}

/// Sends the steps in one `SendInput` call. Whether all of them were accepted (a window of a higher integrity level can block the
/// input; then nothing was sent).
pub fn send(steps: &[KeyStep]) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY};
    if steps.is_empty() || !is_balanced(steps) {
        return false;
    }
    let inputs: Vec<INPUT> = steps
        .iter()
        .map(|s| {
            let mut flags = if is_extended_vk(s.vk) { KEYEVENTF_EXTENDEDKEY.0 } else { 0 };
            if s.up {
                flags |= KEYEVENTF_KEYUP.0;
            }
            INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(s.vk), wScan: 0, dwFlags: KEYBD_EVENT_FLAGS(flags), time: 0, dwExtraInfo: 0 } } }
        })
        .collect();
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) as usize == inputs.len() }
}

/// The user clicked the Windows logo: open the Start menu.
pub fn start_menu() -> bool {
    send(&start_menu_steps())
}

/// Windows' own menu of system tools (what a right click on its Start button gives): Win+X.
pub fn power_user_menu() -> bool {
    send(&win_chord(Some(0x58)))
}

/// The user clicked the network or the volume glyph: open quick settings.
pub fn quick_settings() -> bool {
    send(&quick_settings_steps())
}

/// The user clicked the clock or the bell: open the notification centre.
pub fn notification_center() -> bool {
    send(&notification_center_steps())
}

/// Windows Task View: Win+Tab.
pub fn task_view_steps() -> Vec<KeyStep> {
    win_chord(Some(VK_TAB))
}

pub fn task_view() -> bool {
    send(&task_view_steps())
}

/// Switch to the previous virtual desktop: Win+Ctrl+Left.
pub fn previous_desktop_steps() -> Vec<KeyStep> {
    win_ctrl_chord(VK_LEFT)
}

pub fn previous_desktop() -> bool {
    send(&previous_desktop_steps())
}

/// Switch to the next virtual desktop: Win+Ctrl+Right.
pub fn next_desktop_steps() -> Vec<KeyStep> {
    win_ctrl_chord(VK_RIGHT)
}

pub fn next_desktop() -> bool {
    send(&next_desktop_steps())
}

/// Create and switch to a new virtual desktop: Win+Ctrl+D.
pub fn new_desktop_steps() -> Vec<KeyStep> {
    win_ctrl_chord(VK_D)
}

pub fn new_desktop() -> bool {
    send(&new_desktop_steps())
}

/// Close the active virtual desktop: Win+Ctrl+F4.
pub fn close_desktop_steps() -> Vec<KeyStep> {
    win_ctrl_chord(VK_F4)
}

pub fn close_desktop() -> bool {
    send(&close_desktop_steps())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(vk: u16, up: bool) -> KeyStep {
        KeyStep { vk, up }
    }

    #[test]
    fn the_start_menu_is_a_tap_of_the_windows_key() {
        assert_eq!(start_menu_steps(), vec![k(VK_LWIN, false), k(VK_LWIN, true)]);
    }

    #[test]
    fn quick_settings_and_notifications_are_win_chords_released_in_reverse() {
        assert_eq!(quick_settings_steps(), vec![k(VK_LWIN, false), k(VK_A, false), k(VK_A, true), k(VK_LWIN, true)]);
        assert_eq!(notification_center_steps_for_build(22631), vec![k(VK_LWIN, false), k(VK_N, false), k(VK_N, true), k(VK_LWIN, true)]);
    }

    #[test]
    fn windows_10_gets_win_a_for_notifications_because_win_n_does_not_exist_there() {
        let win_a = vec![k(VK_LWIN, false), k(VK_A, false), k(VK_A, true), k(VK_LWIN, true)];
        let win_n = vec![k(VK_LWIN, false), k(VK_N, false), k(VK_N, true), k(VK_LWIN, true)];
        assert_eq!(notification_center_steps_for_build(19045), win_a);
        assert_eq!(notification_center_steps_for_build(21999), win_a);
        assert_eq!(notification_center_steps_for_build(0), win_a);
        assert_eq!(notification_center_steps_for_build(22000), win_n);
    }

    #[test]
    fn every_sequence_leaves_nothing_held() {
        for s in [
            start_menu_steps(),
            quick_settings_steps(),
            notification_center_steps(),
            task_view_steps(),
            previous_desktop_steps(),
            next_desktop_steps(),
            new_desktop_steps(),
            close_desktop_steps(),
            win_chord(Some(0x41)),
        ] {
            assert!(is_balanced(&s), "{s:?}");
        }
    }

    #[test]
    fn virtual_desktop_chords_release_modifiers_in_reverse_and_mark_arrow_keys_extended() {
        assert_eq!(
            previous_desktop_steps(),
            vec![
                k(VK_LWIN, false),
                k(VK_LCONTROL, false),
                k(VK_LEFT, false),
                k(VK_LEFT, true),
                k(VK_LCONTROL, true),
                k(VK_LWIN, true),
            ]
        );
        assert_eq!(task_view_steps(), vec![k(VK_LWIN, false), k(VK_TAB, false), k(VK_TAB, true), k(VK_LWIN, true)]);
        assert!(is_extended_vk(VK_LWIN) && is_extended_vk(VK_LEFT) && is_extended_vk(VK_RIGHT));
        assert!(!is_extended_vk(VK_D) && !is_extended_vk(VK_TAB));
    }

    #[test]
    fn unbalanced_sequences_are_recognised_and_never_sent() {
        assert!(!is_balanced(&[k(VK_LWIN, false)]));
        assert!(!is_balanced(&[k(VK_LWIN, true)]));
        assert!(!is_balanced(&[k(VK_LWIN, false), k(VK_A, false), k(VK_LWIN, true)]));
        // `send` refuses before it touches the input stream, so this is safe to run
        assert!(!send(&[]));
        assert!(!send(&[k(VK_LWIN, false)]));
    }
}
