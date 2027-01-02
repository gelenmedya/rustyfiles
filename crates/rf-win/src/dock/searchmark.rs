//! Whether HyperSearch or a marked panel of an add-on is open: what auto-hide asks when the dock is to be up with it (issue 5321,
//! discussion 8965).
//!
//! The search belongs to the file manager's process and the dock is a process of its own. The search's window carries a property
//! ([`mark`]), as the desktop's cover windows do, and the dock looks for it on the window in front only: the search takes the keyboard
//! when it opens, so no walk over all windows is needed on every look at the pointer. A preview opened from the search is in front of
//! it then, so the window that was found is remembered until it is gone. The property goes with the window.
//!
//! An add-on marks its panel with a property of its own and is found the same way. It may keep the window and only hide it, so its
//! panel counts only while it is on the screen.

use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::Foundation::{HANDLE, HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetPropW, GetWindowRect, IsIconic, IsWindowVisible, SetPropW};
use windows::core::PCWSTR;

const MARK: PCWSTR = windows::core::w!("rustyfiles.HyperSearch");
/// Set by add-ons on their own windows: the name is part of docs/addons.md.
const ADDON_MARK: PCWSTR = windows::core::w!("rustyfiles.KeepDock");

fn hwnd_of(hwnd: isize) -> HWND {
    HWND(hwnd as *mut _)
}

/// Marks HyperSearch's window for the dock.
pub fn mark(hwnd: isize) {
    if let Err(e) = unsafe { SetPropW(hwnd_of(hwnd), MARK, Some(HANDLE(std::ptr::dangling_mut()))) } {
        log::warn!("quick search: its window could not be marked for the dock: {e}");
    }
}

/// Whether `hwnd` is a window of any process that carries `mark`. A window that is gone has no properties.
fn is_marked(hwnd: isize, mark: PCWSTR) -> bool {
    hwnd != 0 && !unsafe { GetPropW(hwnd_of(hwnd), mark) }.is_invalid()
}

/// Whether the user can see `hwnd`: not hidden, not minimised, not on another virtual desktop.
fn is_on_screen(hwnd: isize) -> bool {
    let h = hwnd_of(hwnd);
    let shown = unsafe { IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() };
    shown && !crate::tasklist::cloaked(h)
}

/// The marked window: the one in `front`, or the one found before (`seen`) while it is still open. Pure.
fn pick(front: isize, seen: isize, open: impl Fn(isize) -> bool) -> isize {
    [front, seen].into_iter().find(|h| open(*h)).unwrap_or(0)
}

/// The window with `mark`, remembered in `seen` (each mark has its own).
fn find(mark: PCWSTR, seen: &AtomicIsize) -> Option<isize> {
    let front = unsafe { GetForegroundWindow() }.0 as isize;
    let found = pick(front, seen.load(Ordering::Relaxed), |h| is_marked(h, mark));
    seen.store(found, Ordering::Relaxed);
    (found != 0).then_some(found)
}

fn middle_of(hwnd: isize) -> Option<(i32, i32)> {
    let mut r = RECT::default();
    unsafe { GetWindowRect(hwnd_of(hwnd), &mut r) }.ok()?;
    Some(((r.left + r.right) / 2, (r.top + r.bottom) / 2))
}

/// The middle of the open HyperSearch window in screen device px, so that the dock of that monitor comes up; `None`: it is not open.
pub fn open_at() -> Option<(i32, i32)> {
    static SEEN: AtomicIsize = AtomicIsize::new(0);
    find(MARK, &SEEN).and_then(middle_of)
}

/// The same for the panel an add-on marked; `None` also while that panel is hidden.
pub fn addon_panel_at() -> Option<(i32, i32)> {
    static SEEN: AtomicIsize = AtomicIsize::new(0);
    find(ADDON_MARK, &SEEN).filter(|h| is_on_screen(*h)).and_then(middle_of)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_is_followed_from_the_front_until_its_window_is_gone() {
        let open = |h: isize| h == 7;
        assert_eq!(pick(3, 0, open), 0, "another program is in front");
        assert_eq!(pick(7, 0, open), 7, "the search is in front");
        assert_eq!(pick(3, 7, open), 7, "its preview is in front of it");
        assert_eq!(pick(3, 7, |_| false), 0, "the search was closed");
        assert_eq!(pick(0, 0, |h| is_marked(h, MARK)), 0, "no window in front at all");
    }

    #[test]
    fn the_mark_is_on_the_window_and_goes_with_it() {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_EX_NOACTIVATE, WS_POPUP};
        // (never shown)
        let h = unsafe { CreateWindowExW(WS_EX_NOACTIVATE, windows::core::w!("STATIC"), None, WS_POPUP, 0, 0, 10, 10, None, None, None, None) }.unwrap();
        let id = h.0 as isize;
        assert!(!is_marked(id, MARK));
        mark(id);
        assert!(is_marked(id, MARK));
        unsafe { DestroyWindow(h) }.unwrap();
        assert!(!is_marked(id, MARK));
    }

    #[test]
    fn a_hidden_add_on_panel_is_remembered_but_does_not_count() {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, GetDesktopWindow, RemovePropW, WS_EX_NOACTIVATE, WS_POPUP};
        // (never shown)
        let h = unsafe { CreateWindowExW(WS_EX_NOACTIVATE, windows::core::w!("STATIC"), None, WS_POPUP, 0, 0, 10, 10, None, None, None, None) }.unwrap();
        let id = h.0 as isize;
        let (panel, search) = (AtomicIsize::new(id), AtomicIsize::new(id));
        unsafe { SetPropW(h, ADDON_MARK, Some(HANDLE(std::ptr::dangling_mut()))) }.unwrap();
        assert_eq!(find(ADDON_MARK, &panel), Some(id), "the panel is not in front, but was found before");
        assert_ne!(find(MARK, &search), Some(id), "an add-on's panel is not HyperSearch");
        assert!(!is_on_screen(id), "the panel is hidden");
        assert!(is_on_screen(unsafe { GetDesktopWindow() }.0 as isize), "a window that is shown counts");
        unsafe { RemovePropW(h, ADDON_MARK) }.unwrap();
        assert_eq!(find(ADDON_MARK, &panel), None, "the add-on took the mark off");
        unsafe { DestroyWindow(h) }.unwrap();
    }
}
