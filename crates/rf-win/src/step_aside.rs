//! A window that steps aside: it goes see-through while a tab dragged out of it looks for another window, so that the place behind it can
//! be seen, and comes back exactly as it was.
//!
//! WHY A THREAD OF ITS OWN. The drag can end in the middle of anything: its task is dropped while the app is borrowed, and a change of a
//! window's style sends that window messages, which GPUI must not get then. So the drag only says what it wants. [`StepAside`] is held as
//! long as the window should be see-through; letting go of it, in whatever way the drag ends, brings the window back. The thread starts with
//! the first such drag and sleeps between them.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HWND};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetLayeredWindowAttributes, GetWindowLongPtrW, LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, SetLayeredWindowAttributes,
    SetWindowLongPtrW, WS_EX_LAYERED,
};

use crate::dock::fade::{alpha_at, set_alpha};

/// How long the window takes to go and to come back.
const FADE: Duration = Duration::from_millis(120);
const STEP: Duration = Duration::from_millis(8);

/// The window is see-through while this is held.
pub struct StepAside {
    hwnd: isize,
    alpha: Cell<u8>,
    animate: bool,
}

/// Lets `hwnd` go see-through, down to `alpha` of 255, until the answer is dropped. Without `animate` both happen at once.
pub fn step_aside(hwnd: isize, alpha: u8, animate: bool) -> StepAside {
    order(Order { hwnd, to: Some(alpha), animate });
    StepAside { hwnd, alpha: Cell::new(alpha), animate }
}

impl StepAside {
    /// On to another strength, from the one it has now; with 0 nothing is left to see.
    pub fn to(&self, alpha: u8) {
        if self.alpha.replace(alpha) != alpha {
            order(Order { hwnd: self.hwnd, to: Some(alpha), animate: self.animate });
        }
    }
}

impl Drop for StepAside {
    fn drop(&mut self) {
        order(Order { hwnd: self.hwnd, to: None, animate: self.animate });
    }
}

struct Order {
    hwnd: isize,
    /// `None`: as it was before.
    to: Option<u8>,
    animate: bool,
}

fn order(o: Order) {
    static THREAD: OnceLock<Option<Sender<Order>>> = OnceLock::new();
    let thread = THREAD.get_or_init(|| {
        let (tx, rx) = channel();
        std::thread::Builder::new().name("rf-step-aside".into()).spawn(move || work(rx)).ok().map(|_| tx)
    });
    if let Some(tx) = thread {
        let _ = tx.send(o);
    }
}

/// How a window was drawn before it stepped aside.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Before {
    Plain,
    /// It was a layered window already (a tool that makes windows see-through): its colour key, strength and flags.
    Layered(COLORREF, u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS),
}

impl Before {
    /// `None`: it draws itself as a layered window (`UpdateLayeredWindow`), whose strength is its own affair; or it is gone.
    fn of(hwnd: isize) -> Option<Self> {
        let h = HWND(hwnd as *mut _);
        unsafe {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            if !crate::window::exists(hwnd) {
                return None;
            }
            if ex & WS_EX_LAYERED.0 == 0 {
                return Some(Self::Plain);
            }
            let (mut key, mut alpha, mut flags) = (COLORREF(0), 255u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
            GetLayeredWindowAttributes(h, Some(&mut key), Some(&mut alpha), Some(&mut flags)).ok()?;
            Some(Self::Layered(key, alpha, flags))
        }
    }

    fn strength(self) -> u8 {
        match self {
            Self::Layered(_, alpha, flags) if flags.0 & LWA_ALPHA.0 != 0 => alpha,
            _ => 255,
        }
    }

    fn put_back(self, hwnd: isize) {
        let h = HWND(hwnd as *mut _);
        match self {
            Self::Plain => unsafe {
                // (full strength first: no moment shows it otherwise, whatever Windows makes of the style)
                set_alpha(hwnd, 255);
                let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
                SetWindowLongPtrW(h, GWL_EXSTYLE, (ex & !WS_EX_LAYERED.0) as isize);
            },
            Self::Layered(key, alpha, flags) => {
                let _ = unsafe { SetLayeredWindowAttributes(h, key, alpha, flags) };
            }
        }
    }
}

struct Aside {
    before: Before,
    from: u8,
    to: u8,
    now: u8,
    back: bool,
    /// When the move under way began; none once it has arrived.
    since: Option<Instant>,
}

fn work(orders: Receiver<Order>) {
    let mut out: HashMap<isize, Aside> = HashMap::new();
    loop {
        let next = if out.values().any(|a| a.since.is_some()) { orders.recv_timeout(STEP) } else { orders.recv().map_err(|_| RecvTimeoutError::Disconnected) };
        match next {
            Ok(o) => take(&mut out, o),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let now = Instant::now();
        out.retain(|&hwnd, a| step(hwnd, a, now));
    }
}

fn take(out: &mut HashMap<isize, Aside>, o: Order) {
    if !out.contains_key(&o.hwnd) {
        // (nothing to bring back when it never went)
        let (Some(_), Some(before)) = (o.to, Before::of(o.hwnd)) else { return };
        let full = before.strength();
        out.insert(o.hwnd, Aside { before, from: full, to: full, now: full, back: false, since: None });
    }
    let Some(a) = out.get_mut(&o.hwnd) else { return };
    let full = a.before.strength();
    a.back = o.to.is_none();
    a.from = a.now;
    a.to = o.to.map_or(full, |alpha| (u32::from(full) * u32::from(alpha) / 255) as u8);
    // (a start that is already over: the next step arrives)
    let began = Instant::now();
    a.since = Some(if o.animate { began } else { began.checked_sub(FADE).unwrap_or(began) });
}

/// One step of a window's way. `false`: it is back as it was, or gone.
fn step(hwnd: isize, a: &mut Aside, now: Instant) -> bool {
    let Some(since) = a.since else { return true };
    if !crate::window::exists(hwnd) {
        return false;
    }
    let t = now.saturating_duration_since(since).as_secs_f32() / FADE.as_secs_f32();
    if t >= 1.0 && a.back {
        a.before.put_back(hwnd);
        return false;
    }
    a.now = alpha_at(a.from, a.to, t);
    set_alpha(hwnd, a.now);
    if t >= 1.0 {
        a.since = None;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, WINDOW_EX_STYLE, WS_EX_NOREDIRECTIONBITMAP, WS_OVERLAPPEDWINDOW,
    };
    use windows::core::w;

    fn ex(hwnd: isize) -> u32 {
        unsafe { GetWindowLongPtrW(HWND(hwnd as *mut _), GWL_EXSTYLE) as u32 }
    }

    fn strength(hwnd: isize) -> Option<u8> {
        match Before::of(hwnd)? {
            Before::Plain => None,
            layered => Some(layered.strength()),
        }
    }

    /// Lets the window's messages through until `done`, as the app's own thread does: a change of its style waits for them.
    fn until(what: &str, done: impl Fn() -> bool) {
        let began = Instant::now();
        while !done() {
            assert!(began.elapsed() < Duration::from_secs(10), "{what}");
            let mut m = MSG::default();
            while unsafe { PeekMessageW(&mut m, None, 0, 0, PM_REMOVE) }.as_bool() {
                unsafe { DispatchMessageW(&m) };
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// A window that is never shown, with the style GPUI's windows have.
    fn window() -> isize {
        let h = unsafe { CreateWindowExW(WINDOW_EX_STYLE(WS_EX_NOREDIRECTIONBITMAP.0), w!("STATIC"), None, WS_OVERLAPPEDWINDOW, 0, 0, 300, 200, None, None, None, None) };
        h.unwrap().0 as isize
    }

    #[test]
    fn a_window_that_stepped_aside_comes_back_as_it_was() {
        let h = window();
        let was = ex(h);
        assert_eq!(was & WS_EX_LAYERED.0, 0);
        for animate in [true, false] {
            let aside = step_aside(h, 89, animate);
            until("it goes see-through", || strength(h) == Some(89));
            aside.to(0);
            until("it goes on until nothing is left", || strength(h) == Some(0));
            aside.to(89);
            until("it is half back", || strength(h) == Some(89));
            aside.to(0);
            until("nothing is left again", || strength(h) == Some(0));
            drop(aside);
            until("it is back", || strength(h).is_none());
            assert_eq!(ex(h), was, "the very same style");
        }
        // turned round on the way, several times: the last word counts
        for _ in 0..5 {
            drop(step_aside(h, 89, true));
        }
        // (the orders are carried out in turn: once this one is, so are the ones before it)
        let aside = step_aside(h, 89, true);
        until("it goes see-through", || strength(h) == Some(89));
        drop(aside);
        until("it is back after all of them", || strength(h).is_none());
        assert_eq!(ex(h), was);
        unsafe { DestroyWindow(HWND(h as *mut _)) }.unwrap();
    }

    /// Dropped by a panic in the drag, the window comes back as well.
    #[test]
    fn a_drag_that_breaks_off_leaves_no_see_through_window() {
        let h = window();
        let _ = std::panic::catch_unwind(|| {
            let _aside = step_aside(h, 89, false);
            until("it goes see-through", || strength(h) == Some(89));
            std::panic::resume_unwind(Box::new("the drag broke off"));
        });
        until("it is back", || strength(h).is_none());
        unsafe { DestroyWindow(HWND(h as *mut _)) }.unwrap();
    }

    #[test]
    fn a_window_that_another_tool_made_see_through_keeps_its_own_strength() {
        let h = window();
        set_alpha(h, 200);
        let (was, before) = (ex(h), Before::of(h));
        let aside = step_aside(h, 89, false);
        until("it goes weaker than it was", || strength(h) == Some(69));
        drop(aside);
        until("it is back", || Before::of(h) == before);
        assert_eq!(ex(h), was);
        unsafe { DestroyWindow(HWND(h as *mut _)) }.unwrap();
    }
}
