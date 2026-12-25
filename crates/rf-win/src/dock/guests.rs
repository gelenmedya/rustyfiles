//! Taskbar widgets of other programs, shown on the right island (issue 3863; the setting `dock_taskbar_widgets`, off by default).
//!
//! HOW SUCH A WIDGET WORKS. A program that wants a widget on Windows' taskbar (prayer times, network speed...) makes a small window and
//! puts it INTO the taskbar: `SetParent(widget, FindWindow("Shell_TrayWnd"))`. While the tray host runs, the first `Shell_TrayWnd` is
//! ours, and ours is never shown, so the widget is nowhere: it lives, inside a hidden window.
//!
//! WHAT THIS DOES. It looks for windows of other programs directly inside our tray window, says how wide they are, and shows them over
//! the place the right island leaves free for them (the island tells it where with [`seat`]). A widget inside an island's window would
//! not be seen (GPUI's picture covers its window's children), so it is taken out of the tray window and stands as a small topmost window
//! of its own exactly over the island. Its program keeps drawing it and gets its clicks; nothing is loaded into that program and no
//! picture is taken of it.
//!
//! NEVER ON THE UI THREAD. Some of these calls (`SetParent`, the window region) wait for the program that owns the widget, and that
//! program may hang. So everything here runs on one thread of its own, which exists only while the setting is on; the dock's thread
//! only leaves a rectangle ([`seat`]) and a wake-up ([`nudge`]).
//!
//! WHEN IT ENDS (the setting goes off, the tray host stops) every widget is put back into the tray window the way it was found, before
//! that window goes: its program then sees what it always saw when a taskbar went away, and puts its widget into the next one.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded};
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{ClientToScreen, CreateRoundRectRgn, DeleteObject, SetWindowRgn};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GA_PARENT, GW_CHILD, GW_HWNDNEXT, GWL_EXSTYLE, GWL_STYLE, GetAncestor, GetLayeredWindowAttributes, GetWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, HWND_TOPMOST, IsWindow, IsWindowVisible, LWA_ALPHA, SET_WINDOW_POS_FLAGS, SW_HIDE, SWP_ASYNCWINDOWPOS, SWP_HIDEWINDOW, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetLayeredWindowAttributes, SetParent, SetWindowLongPtrW, SetWindowPos, ShowWindowAsync,
    WS_CHILD, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

use super::layout::Rect;

/// How often the thread looks by itself: for a widget that came or went, or that changed its own width. (The island's own moves wake it
/// at once, [`nudge`].)
const LOOK_EVERY: Duration = Duration::from_millis(250);
/// The longest [`Guests::finish`] waits for the widgets to be back in the tray window. A program that hangs is not waited for longer.
const STOP_WAIT: Duration = Duration::from_millis(500);
/// A widget narrower than this (device px) is one its program has not laid out yet.
const MIN_WIDTH: i32 = 8;
/// A widget lower than this (device px) has no height of its own: it gets the lane's. (Some take their height from a child of
/// Explorer's taskbar that ours does not have, and end up with none.)
const MIN_HEIGHT: i32 = 8;

/// Where the widgets go: the free place on the right island.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seat {
    /// The island's window.
    pub island: isize,
    /// The free place, device px from the island's client corner.
    pub lane: Rect,
    /// The room between two widgets, device px.
    pub gap: i32,
    /// The corner radius of the widgets' shape, device px: a widget at the island's round end must not stick out of the glass (one
    /// that fills itself with a colour for a moment would).
    pub radius: i32,
}

/// How many of the widgets fit a place at most `limit` px wide, and how wide a place those take. In their order, and only from the
/// front: one that does not fit ends the row.
pub fn fitting(widths: &[i32], gap: i32, limit: i32) -> (usize, i32) {
    let (mut n, mut total) = (0, 0);
    for w in widths {
        let next = total + if n == 0 { 0 } else { gap } + w;
        if next > limit {
            break;
        }
        (n, total) = (n + 1, next);
    }
    (n, total)
}

/// The rectangle of each widget (`(width, own height)`, device px) in `lane`: side by side from its left end, centred in its height;
/// `None` for one that does not fit. A widget keeps its own height when it has one that fits, and is as high as the lane otherwise.
pub fn places(sizes: &[(i32, i32)], lane: Rect, gap: i32) -> Vec<Option<Rect>> {
    let widths: Vec<i32> = sizes.iter().map(|s| s.0).collect();
    let (n, _) = fitting(&widths, gap, lane.width());
    let mut x = lane.left;
    sizes
        .iter()
        .enumerate()
        .map(|(i, (w, own))| {
            (i < n && lane.height() > 0).then(|| {
                let h = if (MIN_HEIGHT..=lane.height()).contains(own) { *own } else { lane.height() };
                let r = Rect::from_xywh(x, lane.top + (lane.height() - h) / 2, *w, h);
                x += w + gap;
                r
            })
        })
        .collect()
}

/// The style of a widget outside the tray window: a child window cannot stand alone, so a child becomes a pop-up.
fn free_style(style: u32) -> u32 {
    if style & WS_CHILD.0 != 0 { (style & !WS_CHILD.0) | WS_POPUP.0 } else { style }
}

// ---------------------------------------------------------------- what the two threads share

static SEAT: Mutex<Option<Seat>> = Mutex::new(None);
/// The island of the seat, for [`nudge`]: 0 while there is no seat.
static ISLAND: AtomicIsize = AtomicIsize::new(0);
static HELD: AtomicBool = AtomicBool::new(false);
static WIDTHS: Mutex<Vec<i32>> = Mutex::new(Vec::new());
static WAKE: Mutex<Option<Sender<()>>> = Mutex::new(None);

fn lock<T>(m: &'static Mutex<T>) -> MutexGuard<'static, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn wake() {
    if let Some(tx) = lock(&WAKE).as_ref() {
        // (full: a wake-up is waiting already)
        let _ = tx.try_send(());
    }
}

/// Tells where the widgets go now, `None` for nowhere (they are hidden). Cheap when nothing changed; safe to call from a render.
pub fn seat(new: Option<Seat>) {
    {
        let mut s = lock(&SEAT);
        if *s == new {
            return;
        }
        *s = new;
    }
    ISLAND.store(new.map_or(0, |s| s.island), Ordering::Relaxed);
    wake();
}

/// The dock placed, raised or hid this island window: the widgets over it follow. Nothing for any other window.
pub fn nudge(hwnd: isize) {
    if hwnd != 0 && ISLAND.load(Ordering::Relaxed) == hwnd {
        wake();
    }
}

/// While `on` the widgets are hidden: the island is sliding over the screen's edge. (They are other programs' windows and follow a
/// moment late, which on a moving island is seen.)
pub fn hold(on: bool) {
    if HELD.swap(on, Ordering::Relaxed) != on {
        wake();
    }
}

/// The widths of the widgets there are now (device px), in the order they stand.
pub fn widths() -> Vec<i32> {
    lock(&WIDTHS).clone()
}

/// The running thread. Dropping it puts every widget back, without waiting for that.
pub struct Guests {
    ended: Receiver<()>,
}

impl Guests {
    /// Starts looking. `changed` is called on the thread whenever [`widths`] changed.
    pub fn start(changed: impl Fn() + Send + 'static) -> std::io::Result<Guests> {
        let (tx, rx) = bounded::<()>(1);
        let (end_tx, ended) = bounded::<()>(0);
        std::thread::Builder::new().name("rf-dock-guests".into()).spawn(move || {
            run(&rx, &changed);
            drop(end_tx);
        })?;
        // (one that still ran loses its sender here, and ends)
        *lock(&WAKE) = Some(tx);
        Ok(Guests { ended })
    }

    /// Puts every widget back and waits until that is done, but not long (`STOP_WAIT`): for when the tray window goes next.
    pub fn finish(self) {
        let ended = self.ended.clone();
        drop(self);
        if ended.recv_timeout(STOP_WAIT) == Err(RecvTimeoutError::Timeout) {
            log::warn!("dock: a taskbar widget's program does not answer; not waiting for it");
        }
    }
}

impl Drop for Guests {
    fn drop(&mut self) {
        // (a channel without a sender is the signal to end)
        *lock(&WAKE) = None;
        seat(None);
        hold(false);
        lock(&WIDTHS).clear();
    }
}

// ---------------------------------------------------------------- the thread

/// One widget.
struct Guest {
    hwnd: HWND,
    pid: u32,
    /// Its styles as its program made them, once it was taken out of the tray window.
    found: Option<(isize, isize)>,
    /// Its own height, and the one we gave it: a height that is neither was given by its program.
    own_height: i32,
    given_height: Option<i32>,
    /// We hid it (and not its program).
    hidden: bool,
    /// The size its region was made for.
    shaped: Option<(i32, i32, i32)>,
}

fn run(rx: &Receiver<()>, changed: &dyn Fn()) {
    let mut guests: Vec<Guest> = Vec::new();
    loop {
        look(&mut guests, changed);
        if let Err(RecvTimeoutError::Disconnected) = rx.recv_timeout(LOOK_EVERY) {
            break;
        }
    }
    let tray = our_tray();
    for g in &guests {
        g.give_back(tray);
    }
}

fn look(guests: &mut Vec<Guest>, changed: &dyn Fn()) {
    let tray = our_tray();
    guests.retain(|g| pid_of(g.hwnd) == Some(g.pid));
    if let Some(tray) = tray {
        for h in inside(tray) {
            if !guests.iter().any(|g| g.hwnd == h)
                && let Some(pid) = pid_of(h)
            {
                // (a count and a size, never the program's name)
                log::info!("dock: a taskbar widget came ({} before it)", guests.len());
                guests.push(Guest { hwnd: h, pid, found: None, own_height: 0, given_height: None, hidden: false, shaped: None });
            }
        }
    }
    // the ones there is something to show of: laid out by their program, and not hidden by it
    let mut shown: Vec<(&mut Guest, (i32, i32))> = Vec::new();
    for g in guests.iter_mut() {
        let Some(r) = rect_of(g.hwnd) else { continue };
        if g.given_height != Some(r.height()) {
            g.own_height = r.height();
        }
        let visible = unsafe { GetWindowLongPtrW(g.hwnd, GWL_STYLE) } as u32 & WS_VISIBLE.0 != 0;
        if r.width() >= MIN_WIDTH && (visible || g.hidden) {
            let size = (r.width(), g.own_height);
            shown.push((g, size));
        }
    }
    let sizes: Vec<(i32, i32)> = shown.iter().map(|(_, s)| *s).collect();
    let now: Vec<i32> = sizes.iter().map(|s| s.0).collect();
    let news = {
        let mut w = lock(&WIDTHS);
        let news = *w != now;
        if news {
            *w = now;
        }
        news
    };
    if news {
        changed();
    }
    let seat = *lock(&SEAT);
    let on_screen = seat.filter(|_| !HELD.load(Ordering::Relaxed)).and_then(|s| Some((s, lane_on_screen(&s)?)));
    let spots = match &on_screen {
        Some((s, lane)) => places(&sizes, *lane, s.gap),
        None => vec![None; sizes.len()],
    };
    for ((g, _), spot) in shown.into_iter().zip(spots) {
        match (spot, &on_screen) {
            (Some(r), Some((s, _))) => g.show(r, s, tray),
            _ => g.hide(),
        }
    }
}

/// The seat's lane in screen coordinates, `None` while its island is not shown.
fn lane_on_screen(s: &Seat) -> Option<Rect> {
    let island = hwnd_of(s.island);
    let mut at = POINT::default();
    let shown = unsafe { IsWindowVisible(island).as_bool() && ClientToScreen(island, &mut at).as_bool() };
    shown.then(|| Rect::from_xywh(at.x + s.lane.left, at.y + s.lane.top, s.lane.width(), s.lane.height()))
}

impl Guest {
    fn show(&mut self, r: Rect, seat: &Seat, tray: Option<HWND>) {
        // (also one its program put back into the tray window)
        let inside = tray.is_some_and(|t| unsafe { GetAncestor(self.hwnd, GA_PARENT) } == t);
        if (inside || self.found.is_none()) && !self.take_out() {
            return;
        }
        self.shape(r.width(), r.height(), seat.radius);
        self.given_height = Some(r.height());
        let visible = unsafe { IsWindowVisible(self.hwnd) }.as_bool();
        if visible && rect_of(self.hwnd) == Some(r) && super::island::is_above(self.hwnd.0 as isize, seat.island) {
            return;
        }
        // (asynchronous: the program places its window when it gets to it, and we do not wait)
        let show = if visible { SET_WINDOW_POS_FLAGS(0) } else { SWP_SHOWWINDOW };
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), r.left, r.top, r.width(), r.height(), SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS | show);
        }
        self.hidden = false;
    }

    fn hide(&mut self) {
        // (one still inside the tray window is not seen anyway, and stays as its program made it)
        if self.found.is_none() || self.hidden {
            return;
        }
        self.hidden = true;
        unsafe {
            let _ = SetWindowPos(self.hwnd, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS | SWP_HIDEWINDOW);
        }
    }

    /// Takes the widget out of the tray window. False when Windows does not let us (a program running as administrator).
    fn take_out(&mut self) -> bool {
        let h = self.hwnd;
        unsafe {
            let (style, ex) = (GetWindowLongPtrW(h, GWL_STYLE), GetWindowLongPtrW(h, GWL_EXSTYLE));
            if let Err(e) = SetParent(h, None) {
                log::debug!("dock: a taskbar widget stays where it is: {e}");
                return false;
            }
            self.found.get_or_insert((style, ex));
            self.shaped = None;
            let free = free_style(style as u32) as isize;
            if free != style {
                SetWindowLongPtrW(h, GWL_STYLE, free);
            }
            // (no button in the dock and no place in Alt+Tab)
            SetWindowLongPtrW(h, GWL_EXSTYLE, ex | WS_EX_TOOLWINDOW.0 as isize);
            // A layered window that was never told how opaque it is lets every click through to the island once it stands alone. One that
            // draws itself with `UpdateLayeredWindow` looks the same from outside and must not be told (its drawing would fail from then
            // on), but such a window shows no child windows, so one that has a child is not of that kind.
            if ex as u32 & WS_EX_LAYERED.0 != 0 && GetLayeredWindowAttributes(h, None, None, None).is_err() && GetWindow(h, GW_CHILD).is_ok() {
                let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
            }
            // (Windows 11 gives a window that stands alone a border and round corners)
            for (attr, value) in [(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND.0 as u32), (DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE)] {
                let _ = DwmSetWindowAttribute(h, attr, &value as *const u32 as *const _, size_of::<u32>() as u32);
            }
        }
        true
    }

    fn shape(&mut self, w: i32, h: i32, radius: i32) {
        if self.shaped == Some((w, h, radius)) {
            return;
        }
        self.shaped = Some((w, h, radius));
        let d = (radius * 2).clamp(0, w.min(h));
        unsafe {
            let region = CreateRoundRectRgn(0, 0, w + 1, h + 1, d, d);
            // (a region that was taken belongs to the system from then on)
            if SetWindowRgn(self.hwnd, Some(region), true) == 0 {
                let _ = DeleteObject(region.into());
            }
        }
    }

    /// Puts the widget back the way it was found. Without a tray window it is hidden, so that nothing is left on the screen.
    fn give_back(&self, tray: Option<HWND>) {
        let Some((style, ex)) = self.found else { return };
        let h = self.hwnd;
        unsafe {
            let _ = SetWindowRgn(h, None, false);
            let back = tray.is_some_and(|t| {
                // (its program's own visibility, not the one we gave it; a child's style goes on before it gets its parent)
                SetWindowLongPtrW(h, GWL_STYLE, style);
                SetWindowLongPtrW(h, GWL_EXSTYLE, ex);
                SetParent(h, Some(t)).is_ok()
            });
            if !back {
                let _ = ShowWindowAsync(h, SW_HIDE);
            }
        }
    }
}

fn hwnd_of(h: isize) -> HWND {
    HWND(h as *mut _)
}

fn rect_of(h: HWND) -> Option<Rect> {
    let mut r = RECT::default();
    unsafe { GetWindowRect(h, &mut r) }.ok()?;
    Some(Rect::new(r.left, r.top, r.right, r.bottom))
}

/// The program a window belongs to, `None` for a window that is gone.
fn pid_of(h: HWND) -> Option<u32> {
    let mut pid = 0;
    unsafe {
        if !IsWindow(Some(h)).as_bool() {
            return None;
        }
        GetWindowThreadProcessId(h, Some(&mut pid));
    }
    (pid != 0).then_some(pid)
}

/// The tray host's window: the `Shell_TrayWnd` of this process (Explorer may have one too).
fn our_tray() -> Option<HWND> {
    let me = std::process::id();
    let mut last = None;
    // (a bound, in case the list changes under us)
    for _ in 0..16 {
        let h = unsafe { FindWindowExW(None, last, w!("Shell_TrayWnd"), PCWSTR::null()) }.ok()?;
        if pid_of(h) == Some(me) {
            return Some(h);
        }
        last = Some(h);
    }
    None
}

/// The windows of other programs directly inside the tray window.
fn inside(tray: HWND) -> Vec<HWND> {
    let me = std::process::id();
    let mut out = Vec::new();
    let mut cur = unsafe { GetWindow(tray, GW_CHILD) };
    for _ in 0..64 {
        let Ok(h) = cur else { break };
        if pid_of(h).is_some_and(|p| p != me) {
            out.push(h);
        }
        cur = unsafe { GetWindow(h, GW_HWNDNEXT) };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const LANE: Rect = Rect::new(100, 10, 300, 50);

    #[test]
    fn widgets_fit_from_the_front_with_a_gap_between_two() {
        assert_eq!(fitting(&[], 8, 240), (0, 0));
        assert_eq!(fitting(&[126], 8, 240), (1, 126), "no gap around a single one");
        assert_eq!(fitting(&[126, 70], 8, 240), (2, 204));
        assert_eq!(fitting(&[126, 107], 8, 240), (1, 126), "one px too many");
        assert_eq!(fitting(&[126, 106], 8, 240), (2, 240), "exactly full");
        assert_eq!(fitting(&[300, 20], 8, 240), (0, 0), "one that does not fit ends the row: no later one jumps ahead");
    }

    #[test]
    fn a_widget_without_a_height_of_its_own_is_as_high_as_the_lane() {
        // (Awqat Salaat in our tray window: 126 wide, 0 high)
        assert_eq!(places(&[(126, 0)], LANE, 8), [Some(Rect::new(100, 10, 226, 50))]);
        assert_eq!(places(&[(126, 90)], LANE, 8), [Some(Rect::new(100, 10, 226, 50))], "and so is one that is too high");
        assert_eq!(places(&[(126, 30)], LANE, 8), [Some(Rect::new(100, 15, 226, 45))], "one with a height that fits keeps it, centred");
    }

    #[test]
    fn widgets_stand_side_by_side_and_what_does_not_fit_is_not_shown() {
        let p = places(&[(100, 0), (60, 0), (60, 0)], LANE, 8);
        assert_eq!(p, [Some(Rect::new(100, 10, 200, 50)), Some(Rect::new(208, 10, 268, 50)), None]);
        assert_eq!(places(&[(100, 0)], Rect::new(100, 10, 150, 50), 8), [None], "a lane from before the widget grew: hidden until the island has made room");
        assert_eq!(places(&[(10, 0)], Rect::new(100, 10, 150, 10), 8), [None], "no height, no widget");
    }

    #[test]
    fn a_child_becomes_a_pop_up_and_a_pop_up_stays_as_it_is() {
        let child = WS_CHILD.0 | WS_VISIBLE.0;
        assert_eq!(free_style(child), WS_POPUP.0 | WS_VISIBLE.0);
        let popup = WS_POPUP.0 | WS_VISIBLE.0;
        assert_eq!(free_style(popup), popup);
    }

    #[test]
    fn only_the_seats_own_island_wakes_the_thread() {
        // (the thread is not started: a channel stands in for it)
        let (tx, rx) = bounded::<()>(1);
        *lock(&WAKE) = Some(tx);
        seat(Some(Seat { island: 7, lane: LANE, gap: 8, radius: 20 }));
        assert!(rx.try_recv().is_ok(), "a new seat is news");
        seat(Some(Seat { island: 7, lane: LANE, gap: 8, radius: 20 }));
        nudge(8);
        nudge(0);
        assert!(rx.try_recv().is_err(), "the same seat and other windows are not");
        nudge(7);
        nudge(7);
        assert!(rx.try_recv().is_ok());
        assert!(rx.try_recv().is_err(), "a burst is one wake-up");
        seat(None);
        let _ = rx.try_recv();
        nudge(7);
        assert!(rx.try_recv().is_err(), "no seat, nobody to wake");
        *lock(&WAKE) = None;
    }
}
