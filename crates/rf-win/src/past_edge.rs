//! How far the hand goes on when the pointer stands at the edge of the screen. Windows stops the pointer there and reports no more
//! moves, but a mouse hook is told the place before that: the hand's way with the pointer's speed in it. The hook has a thread of its
//! own, only looks, and lives as long as the [`PastEdge`].

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::SeqCst};

use windows::Win32::Foundation::{LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromPoint};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetCursorPos, GetMessageW, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW, PostQuitMessage, PostThreadMessageW,
    SetWindowsHookExW, UnhookWindowsHookEx, WH_MOUSE_LL, WM_MBUTTONUP, WM_MOUSEMOVE, WM_QUIT,
};

#[derive(Default)]
struct Shared {
    x: AtomicI32,
    y: AtomicI32,
    thread: AtomicU32,
    stop: AtomicBool,
    ended: AtomicBool,
}

/// Dropped, the hook goes.
pub struct PastEdge(Arc<Shared>);

thread_local! {
    static COUNT: RefCell<Option<Arc<Shared>>> = const { RefCell::new(None) };
}

impl PastEdge {
    /// Begins to count. Without the hook (Windows refuses it) the way stays zero.
    pub fn watch() -> Self {
        let shared = Arc::new(Shared::default());
        let count = shared.clone();
        let started = std::thread::Builder::new().name("past-edge".into()).spawn(move || {
            run(&count);
            count.ended.store(true, SeqCst);
        });
        if started.is_err() {
            shared.ended.store(true, SeqCst);
        }
        Self(shared)
    }

    /// The whole way past the edges so far (device px).
    pub fn way(&self) -> (i32, i32) {
        (self.0.x.load(SeqCst), self.0.y.load(SeqCst))
    }

    /// Nothing more will come: the wheel was let go, or there is no hook.
    pub fn ended(&self) -> bool {
        self.0.ended.load(SeqCst)
    }
}

impl Drop for PastEdge {
    fn drop(&mut self) {
        self.0.stop.store(true, SeqCst);
        let thread = self.0.thread.load(SeqCst);
        // (not begun yet: it sees `stop`. Ended: its number may be another thread's by now)
        if thread != 0 && !self.ended() {
            let _ = unsafe { PostThreadMessageW(thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
        }
    }
}

fn run(shared: &Arc<Shared>) {
    let mut msg = MSG::default();
    unsafe {
        // the pointer of every program waits for this thread
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        // (this makes the queue that `drop` posts to)
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        shared.thread.store(GetCurrentThreadId(), SeqCst);
        if shared.stop.load(SeqCst) {
            return;
        }
        COUNT.set(Some(shared.clone()));
        let Ok(module) = GetModuleHandleW(None) else { return };
        let hook = match SetWindowsHookExW(WH_MOUSE_LL, Some(hook), Some(module.into()), 0) {
            Ok(hook) => hook,
            Err(e) => {
                log::warn!("past-edge: no mouse hook: {e}");
                return;
            }
        };
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {}
        let _ = UnhookWindowsHookEx(hook);
    }
}

unsafe extern "system" fn hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if code >= 0 && wparam.0 as u32 == WM_MOUSEMOVE {
            let to = (*(lparam.0 as *const MSLLHOOKSTRUCT)).pt;
            let mut from = POINT::default();
            // (most moves end on a monitor and are done here)
            if monitor(to.x, to.y).is_none() && GetCursorPos(&mut from).is_ok() {
                let (x, y) = past((from.x, from.y), (to.x, to.y), monitor);
                COUNT.with_borrow(|count| {
                    if let Some(count) = count {
                        count.x.fetch_add(x, SeqCst);
                        count.y.fetch_add(y, SeqCst);
                    }
                });
            }
        } else if code >= 0 && wparam.0 as u32 == WM_MBUTTONUP {
            PostQuitMessage(0);
        }
        CallNextHookEx(None, code, wparam, lparam)
    }
}

/// Left, top, right and bottom of the whole monitor with this point: the taskbar is no edge.
fn monitor(x: i32, y: i32) -> Option<[i32; 4]> {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONULL);
        if monitor.is_invalid() || !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
    }
    let r = info.rcMonitor;
    Some([r.left, r.top, r.right, r.bottom])
}

/// The part of a move that Windows cuts off: what lies beyond an edge with no monitor behind it. Each direction by itself. Pure.
fn past(from: (i32, i32), to: (i32, i32), monitor: impl Fn(i32, i32) -> Option<[i32; 4]>) -> (i32, i32) {
    let Some([left, top, right, bottom]) = monitor(from.0, from.1) else { return (0, 0) };
    let over = |to: i32, first: i32, last: i32, free: &dyn Fn(i32) -> bool| {
        if to < first && free(first - 1) {
            to - first
        } else if to > last && free(last + 1) {
            to - last
        } else {
            0
        }
    };
    (
        over(to.0, left, right - 1, &|x| monitor(x, from.1).is_none()),
        over(to.1, top, bottom - 1, &|y| monitor(from.0, y).is_none()),
    )
}

#[cfg(test)]
mod tests {
    use super::past;

    const SCREEN: [i32; 4] = [0, 0, 1920, 1080];

    fn on(monitors: &[[i32; 4]]) -> impl Fn(i32, i32) -> Option<[i32; 4]> {
        move |x, y| monitors.iter().copied().find(|m| x >= m[0] && y >= m[1] && x < m[2] && y < m[3])
    }

    #[test]
    fn beyond_an_edge_the_rest_of_the_move_counts() {
        let one = on(&[SCREEN]);
        assert_eq!(past((500, 0), (500, -7), &one), (0, -7));
        assert_eq!(past((500, 3), (500, -7), &one), (0, -7), "the first 3 the pointer still goes itself");
        assert_eq!(past((500, 1079), (500, 1084), &one), (0, 5));
        assert_eq!(past((0, 500), (-4, 500), &one), (-4, 0));
        assert_eq!(past((1919, 500), (1925, 500), &one), (6, 0));
        assert_eq!(past((0, 0), (-4, 5), &one), (-4, 0), "in a corner the other direction is free");
        assert_eq!(past((0, 0), (-4, -5), &one), (-4, -5));
        assert_eq!(past((500, 500), (400, 510), &one), (0, 0));
    }

    #[test]
    fn a_monitor_beyond_the_edge_is_no_edge() {
        // a second one to the left, lower and shorter, so with negative places
        let two = on(&[SCREEN, [-1280, 200, 0, 920]]);
        assert_eq!(past((0, 500), (-4, 500), &two), (0, 0));
        assert_eq!(past((0, 100), (-4, 100), &two), (-4, 0), "above it there is nothing");
        assert_eq!(past((-1280, 500), (-1290, 500), &two), (-10, 0));
        assert_eq!(past((-600, 200), (-600, 195), &two), (0, -5));
        let above = on(&[SCREEN, [0, -1080, 1920, 0]]);
        assert_eq!(past((500, 0), (500, -9), &above), (0, 0));
        assert_eq!(past((500, -1080), (500, -1089), &above), (0, -9));
    }
}
