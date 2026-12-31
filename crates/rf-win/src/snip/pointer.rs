//! The pointer over the snip's overlays: a cross while an area is drawn, a text bar while its words are picked, the busy arrow while they
//! are read. Both of the first are white with a dark edge: Windows' own cross and text bar invert what is under them, and over the frozen
//! picture they did not show on white (a user, 2026-12-14). They are real pointers and not painted by the overlay: Windows moves them, so
//! they are never behind the hand.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{CreateCursor, HCURSOR, IDC_APPSTARTING, IDC_ARROW, LoadCursorW, SetCursor};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Pointer {
    /// An area is drawn.
    Cross,
    /// The words of the area are read.
    Busy,
    /// Words are picked.
    Text,
}

static NOW: AtomicU8 = AtomicU8::new(Pointer::Cross as u8);

fn now() -> Pointer {
    match NOW.load(Ordering::Relaxed) {
        1 => Pointer::Busy,
        2 => Pointer::Text,
        _ => Pointer::Cross,
    }
}

/// The overlays' pointer from now on. On the thread of their windows: the pointer changes at once, without waiting for the mouse to move.
pub fn set(p: Pointer) {
    NOW.store(p as u8, Ordering::Relaxed);
    if let Some(hwnd) = super::place::overlay_under_pointer() {
        put_up(hwnd);
    }
}

/// Shows the pointer; `hwnd` is the overlay under it.
pub(super) fn put_up(hwnd: HWND) {
    let system = |id| unsafe { LoadCursorW(None, id) }.ok();
    let p = now();
    let cursor = match p {
        Pointer::Busy => system(IDC_APPSTARTING),
        // (one that cannot be made: the arrow, never nothing)
        _ => drawn(p, unsafe { GetDpiForWindow(hwnd) }).or_else(|| system(IDC_ARROW)),
    };
    unsafe {
        SetCursor(cursor);
    }
}

/// The drawn pointer for a monitor's scale, made once.
fn drawn(p: Pointer, dpi: u32) -> Option<HCURSOR> {
    static MADE: Mutex<Vec<(Pointer, u32, isize)>> = Mutex::new(Vec::new());
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((.., c)) = made.iter().find(|(q, d, _)| (*q, *d) == (p, dpi)) {
        return Some(HCURSOR(*c as *mut _));
    }
    let (side, and, xor) = masks(p, dpi.max(96) as f32 / 96.0);
    let middle = side as i32 / 2;
    let c = unsafe { CreateCursor(None, middle, middle, side as i32, side as i32, and.as_ptr().cast(), xor.as_ptr().cast()) }.ok()?;
    made.push((p, dpi, c.0 as isize));
    Some(c)
}

/// Whether the white line of the pointer goes over the point `x`, `y` from its middle; `arm`: half its length.
fn on_line(p: Pointer, x: i32, y: i32, arm: i32, half: i32) -> bool {
    let inside = x.abs() <= arm && y.abs() <= arm;
    match p {
        Pointer::Text => (x.abs() <= half && y.abs() <= arm) || (x.abs() <= arm / 3 && (arm - y.abs()).abs() <= half),
        _ => inside && (x.abs() <= half || y.abs() <= half),
    }
}

/// The side of the pointer in pixels, and the two masks Windows makes a pointer of: what is under it stays where the first has a 1; else
/// it is white where the second has a 1, and black.
fn masks(p: Pointer, scale: f32) -> (usize, Vec<u8>, Vec<u8>) {
    let side = ((32.0 * scale).ceil() as usize).next_multiple_of(16);
    let (arm, half) = ((11.0 * scale).round() as i32, ((scale - 1.0) / 2.0).round() as i32);
    let mut and = vec![0xFF_u8; side * side / 8];
    let mut xor = vec![0_u8; side * side / 8];
    for i in 0..side * side {
        let (x, y) = ((i % side) as i32 - side as i32 / 2, (i / side) as i32 - side as i32 / 2);
        let line = |dx: i32, dy: i32| on_line(p, x + dx, y + dy, arm, half);
        let bit = 0x80 >> (i % 8);
        if (-1..=1).any(|dx| (-1..=1).any(|dy| line(dx, dy))) {
            and[i / 8] &= !bit;
        }
        if line(0, 0) {
            xor[i / 8] |= bit;
        }
    }
    (side, and, xor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pointer_is_a_white_line_with_a_dark_edge_at_every_scale() {
        for p in [Pointer::Cross, Pointer::Text] {
            for scale in [1.0, 1.25, 1.5, 2.0, 3.0] {
                let (side, and, xor) = masks(p, scale);
                assert_eq!((side % 16, and.len(), xor.len()), (0, side * side / 8, side * side / 8));
                let at = |m: &[u8], x: usize, y: usize| m[(y * side + x) / 8] & (0x80 >> (x % 8)) != 0;
                let m = side / 2;
                assert!(at(&xor, m, m) && !at(&and, m, m), "white in the middle");
                let edge = m + (((scale - 1.0) / 2.0).round() as usize) + 1;
                let y = m + 5;
                assert!(!at(&xor, edge, y) && !at(&and, edge, y), "black beside the line: {p:?} {scale}");
                assert!(at(&and, 0, 0) && !at(&xor, 0, 0), "see-through in the corner");
                let white = (0..side * side).filter(|i| at(&xor, i % side, i / side)).count();
                // (the long line at least)
                assert!(white as f32 >= 2.0 * 11.0 * scale, "{p:?} {scale}: {white}");
            }
        }
    }
}
