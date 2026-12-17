//! A dedicated single-threaded-apartment thread with a message pump for shell calls
//! (known folders and `.lnk` shortcut resolution) that block or hang if called from
//! multiple worker apartments.

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::OleInitialize;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, MSG, PostMessageW, RegisterClassW,
    TranslateMessage, WM_APP, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::w;

type Job = Box<dyn FnOnce() + Send>;

struct StaThread {
    hwnd: isize,
    queue: Mutex<VecDeque<Job>>,
}

thread_local! {
    static ON_SHELL_THREAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

static THREAD: OnceLock<StaThread> = OnceLock::new();
const WM_RUN: u32 = WM_APP + 1;

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_RUN {
        drain();
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn drain() {
    let Some(t) = THREAD.get() else { return };
    loop {
        let job = t.queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
        match job {
            Some(j) => j(),
            None => break,
        }
    }
}

fn start() -> StaThread {
    let (tx, rx) = std::sync::mpsc::channel::<isize>();
    std::thread::Builder::new()
        .name("rf-startup-sta".into())
        .spawn(move || unsafe {
            ON_SHELL_THREAD.with(|c| c.set(true));
            let _ = OleInitialize(None);
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let class = w!("rf_startup.ShellOwner");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: hinst.into(),
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class,
                w!(""),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .unwrap_or_default();
            let _ = tx.send(hwnd.0 as isize);
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        })
        .expect("spawn rf-startup STA thread");
    let hwnd = rx.recv().unwrap_or(0);
    StaThread { hwnd, queue: Mutex::new(VecDeque::new()) }
}

/// Runs `f` on the STA thread and waits at most `limit` for its result.
pub(crate) fn call<R: Send + 'static>(limit: Duration, f: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    if ON_SHELL_THREAD.with(|c| c.get()) {
        return Some(f());
    }
    let t = THREAD.get_or_init(start);
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    t.queue.lock().unwrap_or_else(|e| e.into_inner()).push_back(Box::new(move || {
        let _ = tx.send(f());
    }));
    unsafe {
        let _ = PostMessageW(Some(HWND(t.hwnd as *mut _)), WM_RUN, WPARAM(0), LPARAM(0));
    }
    rx.recv_timeout(limit).ok()
}
