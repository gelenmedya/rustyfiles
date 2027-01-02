//! Temporary full-size previews for the Dock (#3557). Windows composes the
//! preview without moving, restoring or activating any of the user's windows.
use super::{layout::Rect, panel, winops::WinRef};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::WindowsAndMessaging::WindowFromPoint;
use windows::core::{HRESULT, PCSTR, w};

type Activate = unsafe extern "system" fn(i32, HWND, HWND, u32, usize) -> HRESULT;
const WINDOW_PEEK: u32 = 3;

fn supported(arch: &str, version: Option<&str>) -> bool {
    // Windows 11 build 26300. Use the fixed file version, since the text
    // still says 26100.1 after servicing. Without a compatibility manifest
    // Windows reports 6.2 for the same DLL, keeping the build and revision.
    arch == "x64" && matches!(version, Some("10.0.26100.10068" | "6.2.26100.10068"))
}

fn activate() -> Option<Activate> {
    // DwmpActivateLivePreview has neither a public contract nor an export
    // name. Check the actual DLL loaded for thumbnails before using its ordinal.
    unsafe {
        let module = GetModuleHandleW(w!("dwmapi.dll")).ok()?;
        let mut path = [0u16; 1024];
        let n = GetModuleFileNameW(Some(module), &mut path) as usize;
        if n == 0 || n >= path.len() {
            return None;
        }
        let name = String::from_utf16(&path[..n]).ok()?;
        let dll = crate::pe::info(std::path::Path::new(&name))?;
        if !supported(dll.arch, dll.version.as_deref()) {
            return None;
        }
        let proc = GetProcAddress(module, PCSTR(113usize as *const u8))?;
        Some(std::mem::transmute::<_, Activate>(proc))
    }
}

struct Popup {
    hwnd: isize,
    rect: Rect,
    pictures: Vec<(WinRef, Rect)>,
    delay: Duration,
}

impl Popup {
    fn picture_at(&self, x: i32, y: i32) -> Option<WinRef> {
        self.pictures.iter().find(|(_, r)| r.contains(x - self.rect.left, y - self.rect.top)).map(|p| p.0)
    }

    fn target(&self) -> Option<WinRef> {
        let (x, y) = panel::cursor()?;
        let win = self.picture_at(x, y)?;
        // A menu covering the thumbnail should end the preview too.
        (unsafe { WindowFromPoint(POINT { x, y }) }.0 as isize == self.hwnd).then_some(win)
    }
}

/// One worker keeps DWM calls ordered and version checks off the UI thread.
/// It sleeps between popups. Dropping the host disconnects it.
#[derive(Default)]
pub struct Peek {
    tx: Option<Sender<Option<Popup>>>,
    watching: bool,
}

impl Peek {
    pub fn show(&mut self, hwnd: isize, rect: Rect, pictures: Vec<(WinRef, Rect)>, delay: Duration) {
        if self.tx.is_none() {
            let (tx, rx) = mpsc::channel();
            if std::thread::Builder::new().name("dock-peek".into()).spawn(move || watch(rx)).is_err() {
                return;
            }
            self.tx = Some(tx);
        }
        let popup = Popup { hwnd, rect, pictures, delay };
        self.watching = self.tx.as_ref().is_some_and(|tx| tx.send(Some(popup)).is_ok());
    }

    pub fn stop(&mut self) {
        if self.watching {
            self.watching = false;
            if let Some(tx) = &self.tx {
                let _ = tx.send(None);
            }
        }
    }
}

fn watch(rx: Receiver<Option<Popup>>) {
    let Some(call) = activate() else { return };
    let mut current: Option<Popup> = None;
    let mut hover = Hover::default();
    loop {
        // Hover events alone miss the pointer leaving the popup between moves.
        // Only sample the pointer while a preview is actually open.
        let command = if let Some(popup) = &current {
            match rx.recv_timeout(Duration::from_millis(25)) {
                Ok(command) => command,
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {
                    hover.track(popup.target(), popup.hwnd, popup.delay, Instant::now(), call);
                    continue;
                }
            }
        } else {
            let Ok(command) = rx.recv() else { return };
            command
        };
        // Release any live preview before watching the next set of cards.
        hover = Hover::default();
        current = command;
    }
}

struct Live(Activate);

impl Drop for Live {
    fn drop(&mut self) {
        unsafe { let _ = (self.0)(0, HWND::default(), HWND::default(), WINDOW_PEEK, 0); }
    }
}

#[derive(Default)]
struct Hover {
    candidate: Option<(WinRef, Instant)>,
    attempted: bool,
    live: Option<Live>,
}

impl Hover {
    fn track(&mut self, win: Option<WinRef>, popup: isize, delay: Duration, now: Instant, call: Activate) {
        if self.candidate.map(|(w, _)| w) != win {
            self.live = None;
            self.candidate = win.map(|w| (w, now));
            self.attempted = false;
        }
        let Some((w, since)) = self.candidate else { return };
        if self.attempted || now.duration_since(since) < delay {
            return;
        }
        // Never pass a null target (desktop Peek), or a handle that changed
        // owners during the delay. Retry a rejection only on a fresh hover.
        self.attempted = true;
        if popup != 0 && w.hwnd != 0 && w.hwnd != popup && w.is_still() {
            let result = unsafe { call(1, HWND(w.hwnd as _), HWND(popup as _), WINDOW_PEEK, 0) };
            if result.0 == 0 {
                self.live = Some(Live(call));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_checked_dll_qualifies() {
        assert!(supported("x64", Some("10.0.26100.10068")));
        assert!(supported("x64", Some("6.2.26100.10068")));
        assert!(!supported("x64", Some("10.0.26100.1")));
        assert!(!supported("x64", None));
        assert!(!supported("x64", Some("10.0.26100.10069")));
        assert!(!supported("ARM64", Some("10.0.26100.10068")));
    }

    #[test]
    fn picture_excludes_title_edges_and_space_below_on_a_left_monitor() {
        let win = WinRef { hwnd: 1, pid: 1 };
        let popup = Popup {
            hwnd: 2, rect: Rect::new(-500, 300, -200, 500),
            pictures: vec![(win, Rect::new(8, 40, 292, 168))], delay: Duration::ZERO,
        };
        assert_eq!(popup.picture_at(-492, 340), Some(win));
        assert_eq!(popup.picture_at(-492, 339), None);
        assert_eq!(popup.picture_at(-208, 400), None);
        assert_eq!(popup.picture_at(-300, 468), None);
    }

    #[test]
    fn delay_restarts_on_another_picture_and_cancels_on_leave() {
        unsafe extern "system" fn unused(_: i32, _: HWND, _: HWND, _: u32, _: usize) -> HRESULT { HRESULT(-1) }
        let start = Instant::now();
        let delay = Duration::from_millis(300);
        let a = Some(WinRef { hwnd: 1, pid: 1 });
        let b = Some(WinRef { hwnd: 2, pid: 1 });
        let mut h = Hover::default();
        h.track(a, 0, delay, start, unused);
        h.track(b, 0, delay, start + delay, unused);
        assert!(!h.attempted);
        h.track(b, 0, delay, start + delay * 2, unused);
        assert!(h.attempted && h.live.is_none());
        h.track(None, 0, delay, start + delay * 2, unused);
        assert!(!h.attempted && h.candidate.is_none());
        h.track(a, 0, Duration::ZERO, start + delay * 2, unused);
        assert!(h.attempted);
    }
}
