//! App icon clicks have the same meaning on Windows and Linux (#4875).

/// What a click does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClickAction {
    /// Not running: start it.
    Start,
    /// Running but not in front: bring this window (its last used one) to the front, restoring it if minimised.
    Raise(isize),
    /// In front: minimise this window.
    Minimize(isize),
}

/// What a middle click on an app's icon does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconMiddleClick {
    /// Ask the window used last to close.
    CloseLast,
    /// Start another instance.
    NewInstance,
}

/// The decision for a click on an app whose task windows are `windows` (last used first) while `foreground` is in front.
/// `foreground_minimized` is whether that window is minimised: a minimised window can still be the foreground one, so being in front
/// alone does not make a click a minimise. (Measured on WPS Office: its document window stays the foreground window after another
/// process minimises it - its home window gives the foreground up. A second minimise was a no-op, so the app could not be restored
/// by clicking its icon again.) With `next_window` (Settings › Dock) an app in front with other windows shows the next of them instead:
/// the one used longest ago, so that clicking on goes through all of them and not back and forth between two.
pub fn click_action(windows: &[isize], foreground: isize, foreground_minimized: bool, next_window: bool) -> ClickAction {
    match windows.first() {
        None => ClickAction::Start,
        Some(&first) => {
            if windows.contains(&foreground) && !foreground_minimized {
                match windows.iter().rev().find(|&&w| w != foreground) {
                    Some(&next) if next_window => ClickAction::Raise(next),
                    _ => ClickAction::Minimize(foreground),
                }
            } else if windows.contains(&foreground) {
                // a minimised window that is still in front: the click restores it, as Windows' own taskbar does
                ClickAction::Raise(foreground)
            } else {
                ClickAction::Raise(first)
            }
        }
    }
}

/// A middle click: another instance, whether or not one is running.
pub fn middle_click_action() -> ClickAction {
    ClickAction::Start
}

/// The decision for a middle click on an app's icon: `close` is Settings › Dock's switch, `running` whether the app has a window
/// now. With nothing running there is nothing to close, so another instance starts as before.
pub fn icon_middle_click(running: bool, close: bool) -> IconMiddleClick {
    if running && close {
        IconMiddleClick::CloseLast
    } else {
        IconMiddleClick::NewInstance
    }
}
