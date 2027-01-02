//! A window that is dragged by its title, and its glass, at the same place in the same frame.
//!
//! WHY. The window is moved by the system the moment the pointer moves, and its glass was drawn afterwards, for the place the engine had
//! last read. On a 165 Hz screen the backdrop in the glass was about 15 ms behind, another amount in every frame, so it shook.
//!
//! HOW. The window asks first: before it takes its next place (`WM_WINDOWPOSCHANGING` while the user drags it) the engine draws the glass
//! for that place, waits until the card is done and presents it; only then does the window move. Both happen right after a tick of the
//! compositor's clock, so the same composition takes both. That is fast enough for one step in nearly every refresh because
//! - the monitor is blurred as a whole once (`Wide`), and a step is only the last pass over the window's own pixels;
//! - the interface hears where its window is when the drag is over. It drew itself again at every step (about 3 ms), though nothing in
//!   it had changed.
//!
//! The engine never holds the window for long: an answer that takes more than `ANSWER` is not waited for, and after `MISSES` of them in a
//! row the rest of the drag goes on as if this file did not exist.

use std::cell::Cell;
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{ClientToScreen, MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_STYLE, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, SWP_NOMOVE, SWP_NOREDRAW, SWP_NOSIZE, WINDOWPOS, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_MOVE,
    WM_NCDESTROY, WM_WINDOWPOSCHANGING, WS_THICKFRAME,
};

use super::capture::AdapterId;
use super::gpu::{self, Geometry, Glance, Gpu, Look, Region, Renderer, Source};
use super::{Cmd, GlassState};

/// The longest the window waits for its glass. A step takes 2 to 4 ms.
const ANSWER: Duration = Duration::from_millis(24);
/// This many late answers in a row and the window is not held up any more until the next drag.
const MISSES: u8 = 3;

// ---------------------------------------------------------------------------------------------------------------------------------
// The window's side (its own thread)
// ---------------------------------------------------------------------------------------------------------------------------------

/// The drag that is going on on this thread.
#[derive(Clone, Copy)]
struct Held {
    hwnd: isize,
    /// Late answers in a row.
    misses: u8,
    /// The last step was drawn ahead: the `WM_MOVE` that follows is not passed on.
    led: bool,
    /// The monitor the interface knows the window on, and the `WM_MOVE` it has not been told of.
    monitor: isize,
    untold: Option<isize>,
}

thread_local! { static HELD: Cell<Option<Held>> = const { Cell::new(None) }; }

const SUBCLASS: usize = 0x7266_6472;

/// Listens to the drags of a window that gets glass. Only windows with a sizing border: the others are not dragged by a title.
pub(super) fn follow(hwnd: isize) {
    let h = HWND(hwnd as *mut _);
    unsafe {
        if GetWindowThreadProcessId(h, None) == GetCurrentThreadId() && GetWindowLongPtrW(h, GWL_STYLE) as u32 & WS_THICKFRAME.0 != 0 {
            // (the same window again only replaces the entry)
            let _ = SetWindowSubclass(h, Some(proc), SUBCLASS, 0);
        }
    }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    let hwnd = h.0 as isize;
    let held = HELD.get().filter(|d| d.hwnd == hwnd);
    match (msg, held) {
        (WM_ENTERSIZEMOVE, _) if matches!(super::states().get(&hwnd), Some(GlassState::Running)) => {
            HELD.set(Some(Held { hwnd, misses: 0, led: false, monitor: monitor_of(h), untold: None }));
            // the monitor is blurred now, while the window still stands
            super::send_if_running(Cmd::DragStart { hwnd });
        }
        (WM_MOVE, Some(d)) if d.led && d.monitor == monitor_of(h) => {
            HELD.set(Some(Held { untold: Some(l.0), ..d }));
            return LRESULT(0);
        }
        (WM_MOVE, Some(d)) => HELD.set(Some(Held { untold: None, monitor: monitor_of(h), ..d })),
        (WM_EXITSIZEMOVE, Some(d)) => {
            HELD.set(None);
            super::send_if_running(Cmd::DragEnd { hwnd });
            if let Some(at) = d.untold {
                unsafe { DefSubclassProc(h, WM_MOVE, WPARAM(0), LPARAM(at)) };
            }
        }
        (WM_NCDESTROY, _) => {
            if held.is_some() {
                HELD.set(None);
            }
            let _ = unsafe { RemoveWindowSubclass(h, Some(proc), SUBCLASS) };
        }
        _ => {}
    }
    // (the program may correct the place first)
    let r = unsafe { DefSubclassProc(h, msg, w, l) };
    if msg == WM_WINDOWPOSCHANGING
        && let Some(d) = HELD.get().filter(|d| d.hwnd == hwnd)
        && l.0 != 0
    {
        let p = unsafe { &mut *(l.0 as *mut WINDOWPOS) };
        let d = unsafe { step(h, d, p) };
        if d.led {
            // (nothing in the window changed: without this the system has its frame painted at every step)
            p.flags |= SWP_NOREDRAW;
        }
        HELD.set(Some(d));
    }
    r
}

fn monitor_of(h: HWND) -> isize {
    unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) }.0 as isize
}

/// The window is about to take the place in `p`: has its glass drawn for it.
unsafe fn step(h: HWND, d: Held, p: &WINDOWPOS) -> Held {
    let (mut now, mut client) = (RECT::default(), POINT::default());
    let d = Held { led: false, ..d };
    if d.misses >= MISSES || GetWindowRect(h, &mut now).is_err() || !ClientToScreen(h, &mut client).as_bool() {
        return d;
    }
    let Some((dx, dy)) = moves_by(p, &now) else { return d };
    clock_tick();
    let (done, drawn) = crossbeam_channel::bounded(1);
    if !super::send_if_running(Cmd::MoveTo { hwnd: d.hwnd, at: (client.x + dx, client.y + dy), done }) {
        return d;
    }
    match drawn.recv_timeout(ANSWER) {
        Ok(()) => Held { misses: 0, led: true, ..d },
        Err(_) => Held { misses: d.misses + 1, ..d },
    }
}

/// How far a window that stands at `now` is about to go; `None` when it stays, or changes its size (its glass then follows it as ever).
fn moves_by(p: &WINDOWPOS, now: &RECT) -> Option<(i32, i32)> {
    let same_size = p.flags.contains(SWP_NOSIZE) || (p.cx, p.cy) == (now.right - now.left, now.bottom - now.top);
    let by = (p.x - now.left, p.y - now.top);
    (!p.flags.contains(SWP_NOMOVE) && same_size && by != (0, 0)).then_some(by)
}

/// Waits for the next tick of the compositor's clock. Windows 10 has none: there it waits for the next composition.
fn clock_tick() {
    type Wait = unsafe extern "system" fn(u32, *const isize, u32) -> u32;
    static WAIT: std::sync::OnceLock<Option<Wait>> = std::sync::OnceLock::new();
    let wait = WAIT.get_or_init(|| unsafe {
        // (looked up, not linked: a program that names it does not start on Windows 10. The engine's own dcomp.dll is loaded by now)
        let dll = GetModuleHandleW(windows::core::w!("dcomp.dll")).ok()?;
        GetProcAddress(dll, windows::core::s!("DCompositionWaitForCompositorClock")).map(|f| std::mem::transmute::<unsafe extern "system" fn() -> isize, Wait>(f))
    });
    unsafe {
        match wait {
            Some(wait) => {
                wait(0, std::ptr::null(), 20);
            }
            None => {
                let _ = DwmFlush();
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------------------
// The engine's side
// ---------------------------------------------------------------------------------------------------------------------------------

/// A window that is being dragged, from its `Cmd::DragStart` to its `Cmd::DragEnd`.
#[derive(Default)]
pub(super) struct Drag {
    /// Where the window is about to stand, and until when that is believed over what the system says.
    pub ahead: Option<((i32, i32), Instant)>,
    /// Who waits for the draw at that place.
    pub asked: Option<Sender<()>>,
    /// When the last step was asked for.
    stepped: Option<Instant>,
    pub wide: Option<Wide>,
    /// There was no memory for `wide`: the steps are drawn from the window's own region.
    pub no_wide: bool,
}

impl Drag {
    pub(super) fn step(&mut self, at: (i32, i32), done: Sender<()>, now: Instant) {
        self.ahead = Some((at, now + Duration::from_millis(40)));
        self.asked = Some(done);
        self.stepped = Some(now);
    }

    /// The next step is expected any moment. Until then nothing is drawn: a frame for the place the window is just leaving would be seen
    /// at the next one.
    pub(super) fn stepping(&self, now: Instant) -> bool {
        self.stepped.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(30))
    }

    /// The window moved a moment ago: its glass comes from `wide`.
    pub(super) fn recent(&self, now: Instant) -> bool {
        self.stepped.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(250))
    }

    /// The place to draw for, when the system still says `at` (the window's client area, screen px).
    pub(super) fn place(&mut self, at: (i32, i32), now: Instant) -> (i32, i32) {
        match self.ahead {
            Some((to, until)) if to != at && now <= until => to,
            _ => {
                self.ahead = None;
                at
            }
        }
    }
}

/// A whole monitor, blurred: what the glass of a dragged window is drawn from, wherever on the monitor the window is.
pub(super) struct Wide {
    pub region: Region,
    pub monitor: isize,
    /// The graphics card the picture lies on: the device of another card cannot draw from it.
    pub adapter: AdapterId,
    /// When the monitor was last blurred; `None`: the next draw does it.
    filled: Option<Instant>,
    /// Every place the window takes brings a new picture of the screen that says "changed here", though the window itself is not in it.
    /// Whether anything really changed is seen in a small copy of the picture.
    glance: Glance,
    seen: Option<u64>,
    /// A picture has come since the last glance.
    pub fresh: bool,
}

/// How often the monitor is blurred again at most while something on it moves.
const REFILL: Duration = Duration::from_millis(33);

impl Wide {
    pub(super) unsafe fn new(g: &Gpu, monitor: isize, adapter: AdapterId, size: (u32, u32), pad: u32) -> windows::core::Result<Wide> {
        Ok(Wide { region: Region::new(g, size.0, size.1, pad)?, monitor, adapter, filled: None, glance: Glance::new(g)?, seen: None, fresh: false })
    }

    pub(super) fn is_for(&self, monitor: isize, adapter: AdapterId, size: (u32, u32), pad: u32) -> bool {
        (self.monitor, self.adapter) == (monitor, adapter) && self.region.fits(size.0, size.1, pad)
    }

    /// Blurs the monitor unless that was done for this drag already.
    pub(super) unsafe fn fill_once(&mut self, r: &Renderer, mirror: &Source, scale: f32, look: &Look) {
        if self.filled.is_none() {
            self.fill(r, mirror, scale, look);
        }
    }

    unsafe fn fill(&mut self, r: &Renderer, mirror: &Source, scale: f32, look: &Look) {
        let (w, h) = mirror.desktop_size();
        let whole = Geometry { w, h, origin: (0, 0), scale, radius_px: 0.0, cut_corners: false, shape: None, shadow: None, notch_ear: None };
        gpu::prep(r, &self.region, mirror, &whole, look, false);
        self.glance.ask(r, mirror);
        (self.filled, self.seen, self.fresh) = (Some(Instant::now()), None, false);
    }

    /// Between two steps: blurs the monitor again if something on it changed.
    pub(super) unsafe fn keep_up(&mut self, r: &Renderer, mirror: &Source, scale: f32, look: &Look) {
        let Some(filled) = self.filled else { return };
        if let Some(now) = self.glance.answer(&r.g) {
            if self.seen.is_some_and(|before| before != now) {
                if filled.elapsed() >= REFILL {
                    self.fill(r, mirror, scale, look);
                    return;
                }
                // (too soon: the next glance compares with the picture that is blurred)
                self.fresh = true;
            } else {
                self.seen = Some(now);
            }
        }
        if self.fresh && !self.glance.waiting() {
            self.fresh = false;
            self.glance.ask(r, mirror);
        }
    }

    /// The window rests: what comes meanwhile is not followed, so the next step blurs the monitor anew.
    pub(super) fn rest(&mut self) {
        if self.fresh {
            self.filled = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::LookParams;
    use super::super::tests::{can_draw, drivers, picture, with_renderer};
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS;

    #[test]
    fn only_a_window_that_moves_and_keeps_its_size_is_drawn_ahead() {
        let now = RECT { left: 100, top: 50, right: 900, bottom: 650 };
        let to = |x, y, cx, cy, flags| moves_by(&WINDOWPOS { x, y, cx, cy, flags, ..Default::default() }, &now);
        let none = SET_WINDOW_POS_FLAGS(0);
        assert_eq!(to(110, 45, 800, 600, none), Some((10, -5)));
        assert_eq!(to(110, 45, 0, 0, SWP_NOSIZE), Some((10, -5)), "its size is not in the message then");
        assert_eq!(to(100, 50, 800, 600, none), None, "it stays");
        assert_eq!(to(110, 50, 790, 600, none), None, "its left edge is dragged");
        assert_eq!(to(0, 0, 800, 600, SWP_NOMOVE), None, "its place is not in the message");
    }

    #[test]
    fn the_glass_is_drawn_for_the_next_place_until_the_window_is_there() {
        let (mut d, now) = (Drag::default(), Instant::now());
        assert_eq!(d.place((1, 1), now), (1, 1));
        d.step((9, 9), crossbeam_channel::bounded(1).0, now);
        assert!(d.stepping(now));
        assert_eq!(d.place((1, 1), now), (9, 9), "not there yet");
        assert_eq!(d.place((9, 9), now), (9, 9));
        assert_eq!(d.place((12, 12), now), (12, 12), "it was there: from now on the system is believed");
        d.step((20, 20), crossbeam_channel::bounded(1).0, now);
        let later = now + Duration::from_millis(60);
        assert_eq!(d.place((12, 12), later), (12, 12), "it never went there");
        assert!(!d.stepping(later));
    }

    /// The glass of a dragged window comes from the blurred monitor, that of a window at rest from its own region: the picture must not
    /// change when a drag begins or ends.
    #[test]
    fn a_window_drawn_from_the_blurred_monitor_looks_as_from_its_own_backdrop() {
        if !can_draw() {
            return;
        }
        let (sw, sh) = (1400u32, 1000u32);
        let src = picture(sw, sh, |x, y| [((x / 40 + y / 60) % 2 * 160 + x % 60) as u8, (y * 255 / 1000) as u8, (x * 255 / 1400) as u8]);
        let look = Look::regular(true, &LookParams::DEFAULT);
        // (both blurs start at a multiple of their coarsest texel here, so they are the same blur)
        let g = Geometry { w: 600, h: 400, origin: (512, 256), scale: 1.0, radius_px: 8.0, cut_corners: false, shape: None, shadow: None, notch_ear: None };
        for warp in drivers() {
            let own = with_renderer(warp, |r| unsafe { gpu::render_on(r, &src, sw, sh, &g, &look) }).expect("render");
            let wide = with_renderer(warp, |r| unsafe { gpu::render_within(r, &src, sw, sh, &g, &look) }).expect("render");
            assert_eq!(own.len(), wide.len());
            let worst = own.iter().zip(&wide).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0);
            assert!(worst <= 2, "differs by {worst} of 255 (warp {warp})");
        }
    }

    /// A screen can be driven by another graphics card from one moment to the next, and a picture on one card cannot be drawn from by
    /// the device of another one.
    #[test]
    fn a_blurred_monitor_serves_only_the_card_it_was_made_on() {
        if !can_draw() {
            return;
        }
        let (one, other) = (AdapterId { low: 1, high: 0 }, AdapterId { low: 2, high: 0 });
        with_renderer(true, |r| unsafe {
            let wide = Wide::new(&r.g, 10, one, (1400, 1000), 32).expect("wide");
            assert!(wide.is_for(10, one, (1400, 1000), 32));
            assert!(!wide.is_for(10, other, (1400, 1000), 32), "the same screen on another card");
            assert!(!wide.is_for(20, one, (1400, 1000), 32), "another screen on the same card");
        });
    }

    #[test]
    fn a_glance_tells_a_changed_screen_from_the_same_one() {
        if !can_draw() {
            return;
        }
        let (sw, sh) = (1400u32, 1000u32);
        let still = picture(sw, sh, |x, y| [(x % 251) as u8, (y % 241) as u8, 90]);
        let moved = picture(sw, sh, |x, y| if (600..660).contains(&x) && (400..460).contains(&y) { [255, 0, 0] } else { [(x % 251) as u8, (y % 241) as u8, 90] });
        with_renderer(true, |r| unsafe {
            let mut glance = Glance::new(&r.g).expect("glance");
            assert_eq!(glance.answer(&r.g), None, "nothing was asked");
            let mut look_at = |data: &[u8]| {
                glance.ask(r, &Source::new(&r.g, sw, sh, Some(data)).expect("source"));
                let start = Instant::now();
                loop {
                    if let Some(h) = glance.answer(&r.g) {
                        break h;
                    }
                    assert!(start.elapsed() < Duration::from_secs(5), "never done");
                    std::thread::yield_now();
                }
            };
            let first = look_at(&still);
            assert_eq!(first, look_at(&still));
            assert_ne!(first, look_at(&moved));
        });
    }
}
