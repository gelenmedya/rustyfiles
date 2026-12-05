//! Full-edge backdrop behind the Dock's floating islands when space is reserved and a maximised window is on that monitor, plus the
//! pure motion/clip helpers for progressive island wiping in [`Style::MergeBar`].
//!
//! BACKDROP MODES ([`Style`]):
//! * [`Style::MergeBar`]: liquid HyperGlass bar that starts from the middle island's exact rounded, bordered glass, stretches smoothly
//!   outward past the left and right islands (dissolving their facing inner borders and wiping their individual glasses pixel-by-pixel)
//!   until its rounded ends glide off the screen edges, while expanding vertically to the exact top and bottom pixels of the reserved
//!   band and dissolving its top/bottom borders to zero — leaving a completely gapless, borderless glass bar.
//! * [`Style::Blur`]: hardware-accelerated Windows DWM Acrylic (`SetWindowCompositionAttribute`) with a subtle theme tint.
//! * [`Style::Solid`]: near-opaque theme-matched bar with a crisp 1 px edge hairline and zero-copy hardware alpha fade.
//!
//! RIGHT-CLICK: all backdrop windows accept right-clicks (`WM_RBUTTONUP`) without activating (`WS_EX_NOACTIVATE`, `MA_NOACTIVATE`) and
//! forward `(mon, screen_x, screen_y)` to [`on_right_click`] so right-clicking the Dock's backdrop opens the Dock's own menu (just like
//! Shift+Right-click on an island) instead of clicking through to the desktop. Left clicks are quietly absorbed without stealing focus.
//!
//! Z-ORDER: placed strictly BEHIND the monitor's lowest Dock island window (`SetWindowPos` after `behind_hwnd`), so it stays in the
//! topmost band above maximised application windows while never covering any island, panel, or corner hit-target.

use std::ffi::c_void;
use std::sync::{Mutex, MutexGuard, Once};
use std::time::Duration;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMNCRP_DISABLED, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_EXCLUDED_FROM_PEEK, DWMWA_NCRENDERING_POLICY,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DwmExtendFrameIntoClientArea, DwmFlush, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLACK_BRUSH, BLENDFUNCTION, CreateCompatibleDC, CreateDIBSection,
    CreateRectRgn, CreateRoundRectRgn, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetStockObject, HBRUSH, HGDIOBJ, SelectObject,
    SetWindowRgn,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, HWND_TOPMOST, IDC_ARROW, LoadCursorW, RegisterClassExW,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SetWindowPos, ShowWindow, ULW_ALPHA,
    UpdateLayeredWindow, WM_ERASEBKGND, WM_MOUSEACTIVATE, WM_NCDESTROY, WM_RBUTTONUP, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCSTR, PCWSTR, w};

use crate::glass::{GlassEffects, GlassOptions, GlassState};

use super::island;
use super::layout::{DockEdge, Rect};

const MA_NOACTIVATE: isize = 3;

const CLASS_BLUR: PCWSTR = w!("rustyfiles.DockBackdropBlur");
const CLASS_LAYERED: PCWSTR = w!("rustyfiles.DockBackdropLayered");
const CLASS_GLASS: PCWSTR = w!("rustyfiles.DockBackdropGlass");

const WCA_ACCENT_POLICY: u32 = 19;
const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;

/// Visual style of the backdrop behind the Dock when a window is maximised.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    /// Liquid HyperGlass bar stretching from the middle island's bordered capsule to fill the entire reserved band borderlessly.
    MergeBar,
    /// Hardware-accelerated DWM Acrylic blur with a subtle dark/light tint.
    Blur,
    /// Near-opaque seamless bar matching the theme with a subtle 1 px edge hairline and smooth hardware fade.
    Solid,
}

impl Style {
    fn surface_kind(self, use_glass: bool) -> SurfaceKind {
        match self {
            Style::MergeBar if use_glass => SurfaceKind::Glass,
            Style::Blur => SurfaceKind::Blur,
            _ => SurfaceKind::Layered,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SurfaceKind {
    Glass,
    Blur,
    Layered,
}

/// Desired backdrop strip on one monitor for one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spec {
    pub mon: u32,
    pub rect: Rect,
    pub edge: DockEdge,
    pub style: Style,
    pub dark: bool,
    /// Whether HyperGlass should be used for [`Style::MergeBar`] (false when "Solid background" is on).
    pub use_glass: bool,
    /// Local shape `[x, y, w, h]` inside `rect` (device px) for [`Style::MergeBar`].
    pub shape: [f32; 4],
    /// Corner radius in device px for [`Style::MergeBar`].
    pub radius_px: f32,
    /// Per-edge rim intensity `[left, top, right, bottom]` in `0.0..=1.0` for [`Style::MergeBar`].
    pub rim_edges: [f32; 4],
    /// Hardware opacity `0.0..=1.0` for [`Style::Solid`] (and solid fallback).
    pub alpha: f32,
    /// Lowest Dock island HWND on this monitor, so the backdrop sits strictly behind all islands while remaining above maximised windows.
    pub behind_hwnd: isize,
}

/// Pure decision: whether a maximised-window effect (backdrop or island gather) should be active on a monitor right now.
pub fn wanted(reserve: bool, autohide: bool, fullscreen: bool, tucked: bool, maximized: bool) -> bool {
    reserve && !autohide && !fullscreen && !tucked && maximized
}

/// Smooth S-curve cubic ease-in-out (`0.0..=1.0` -> `0.0..=1.0`).
#[inline]
pub fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

/// Waits for one hardware DWM display VBlank (`DwmFlush`) so animations run locked to the monitor's exact refresh rate (60/120/144/240 Hz)
/// instead of Windows' jittery 15.6 ms timer granularity. Falls back to an 8 ms sleep if DWM is unavailable.
pub fn wait_vsync() {
    if unsafe { DwmFlush() }.is_err() {
        std::thread::sleep(Duration::from_millis(8));
    }
}

/// Pure geometry: screen rectangle (device px) of the reserved band on `monitor`.
pub fn band_rect(monitor: Rect, work: Rect, edge: DockEdge, fallback_thickness: i32) -> Rect {
    match edge {
        DockEdge::Bottom => {
            if work.bottom < monitor.bottom && work.bottom > monitor.top {
                Rect::new(monitor.left, work.bottom, monitor.right, monitor.bottom)
            } else {
                let t = fallback_thickness.clamp(1, monitor.height().max(1));
                Rect::new(monitor.left, monitor.bottom - t, monitor.right, monitor.bottom)
            }
        }
        DockEdge::Right => {
            if work.right < monitor.right && work.right > monitor.left {
                Rect::new(work.right, monitor.top, monitor.right, monitor.bottom)
            } else {
                let t = fallback_thickness.clamp(1, monitor.width().max(1));
                Rect::new(monitor.right - t, monitor.top, monitor.right, monitor.bottom)
            }
        }
    }
}

/// Bounding union of non-empty rectangles (screen coordinates).
pub fn union_rects(rects: &[Rect]) -> Option<Rect> {
    let mut iter = rects.iter().copied().filter(|r| r.width() > 0 && r.height() > 0);
    let first = iter.next()?;
    Some(iter.fold(first, |acc, r| Rect::new(acc.left.min(r.left), acc.top.min(r.top), acc.right.max(r.right), acc.bottom.max(r.bottom))))
}

/// Pure progressive pixel-by-pixel clip rectangles `(left_clip, middle_clip, right_clip)` for [`Style::MergeBar`]:
/// as the expanding borderless glass bar (`bar_ltrb` in screen px) sweeps outward across the left and right islands, each island's own
/// glass is clipped away ONLY on the portion already covered by the bar — leaving the uncovered portion 100% intact until the bar wave
/// actually reaches it! Returns window-local `[x0, y0, x1, y1]` (or `None` when unclipped; `[0,0,0,0]` when completely covered).
pub fn progressive_wipe_clips(
    active: bool,
    bar_ltrb: [f32; 4],
    left_win: Option<Rect>,
    middle_win: Option<Rect>,
    right_win: Option<Rect>,
    edge: DockEdge,
) -> (Option<[f32; 4]>, Option<[f32; 4]>, Option<[f32; 4]>) {
    if !active {
        return (None, None, None);
    }
    // Middle island sits inside the starting rectangle of the bar: cleanly clipped once active
    let mid_clip = middle_win.map(|_| [0.0; 4]);

    let left_clip = left_win.and_then(|w| match edge {
        DockEdge::Bottom => {
            let bar_l = bar_ltrb[0];
            if bar_l >= w.right as f32 {
                None
            } else if bar_l <= w.left as f32 {
                Some([0.0; 4])
            } else {
                Some([0.0, 0.0, (bar_l - w.left as f32).max(0.0), w.height().max(0) as f32])
            }
        }
        DockEdge::Right => {
            let bar_t = bar_ltrb[1];
            if bar_t >= w.bottom as f32 {
                None
            } else if bar_t <= w.top as f32 {
                Some([0.0; 4])
            } else {
                Some([0.0, 0.0, w.width().max(0) as f32, (bar_t - w.top as f32).max(0.0)])
            }
        }
    });

    let right_clip = right_win.and_then(|w| match edge {
        DockEdge::Bottom => {
            let bar_r = bar_ltrb[2];
            if bar_r <= w.left as f32 {
                None
            } else if bar_r >= w.right as f32 {
                Some([0.0; 4])
            } else {
                Some([(bar_r - w.left as f32).max(0.0), 0.0, w.width().max(0) as f32, w.height().max(0) as f32])
            }
        }
        DockEdge::Right => {
            let bar_b = bar_ltrb[3];
            if bar_b <= w.top as f32 {
                None
            } else if bar_b >= w.bottom as f32 {
                Some([0.0; 4])
            } else {
                Some([0.0, (bar_b - w.top as f32).max(0.0), w.width().max(0) as f32, w.height().max(0) as f32])
            }
        }
    });

    (left_clip, mid_clip, right_clip)
}

/// Pure per-island [`GlassEffects`] `(left, middle, right)` for [`Style::MergePill`]:
/// * Hides the middle island's own glass once active (the identical rounded, bordered pill behind it stretches outward seamlessly).
/// * Smoothly dissolves the left and right islands' facing inner borders (`rim_edges`) as the stretching pill approaches so their
///   edges never clash or double-up.
/// * Progressively clips each side island's glass from its inner edge to its exact outer glass edge in lockstep with the pill's
///   rounded front, clearing it completely once the pill reaches the island's outer edge.
pub fn pill_wipe_effects(
    active: bool,
    bar_ltrb: [f32; 4],
    radius_px: f32,
    left: Option<(Rect, Rect)>,
    middle_win: Option<Rect>,
    right: Option<(Rect, Rect)>,
    edge: DockEdge,
) -> (GlassEffects, GlassEffects, GlassEffects) {
    if !active {
        return (GlassEffects::default(), GlassEffects::default(), GlassEffects::default());
    }

    let mut mid_fx = GlassEffects::default();
    mid_fx.clip_rect = middle_win.map(|_| [0.0; 4]);

    let fade_dist = (radius_px * 2.0).max(32.0);

    let mut left_fx = GlassEffects::default();
    if let Some((g, w)) = left {
        let (bar_edge, g_outer, g_inner, w_origin, inner_rim_idx) = match edge {
            DockEdge::Bottom => (bar_ltrb[0], g.left as f32, g.right as f32, w.left as f32, 2usize),
            DockEdge::Right => (bar_ltrb[1], g.top as f32, g.bottom as f32, w.top as f32, 3usize),
        };
        left_fx.rim_edges[inner_rim_idx] = ((bar_edge - g_inner) / fade_dist).clamp(0.0, 1.0);
        let span = (g_inner - g_outer).max(1.0);
        let u = ((bar_edge - g_outer) / span).clamp(0.0, 1.0);
        let cut = bar_edge + radius_px.max(0.0).min(span * 0.5) * u;
        left_fx.clip_rect = if bar_edge <= g_outer + 0.5 || cut <= g_outer {
            Some([0.0; 4])
        } else if cut >= g_inner {
            None
        } else {
            let extent = (cut - w_origin).max(0.0);
            Some(match edge {
                DockEdge::Bottom => [0.0, 0.0, extent, w.height().max(0) as f32],
                DockEdge::Right => [0.0, 0.0, w.width().max(0) as f32, extent],
            })
        };
    }

    let mut right_fx = GlassEffects::default();
    if let Some((g, w)) = right {
        let (bar_edge, g_inner, g_outer, w_origin, inner_rim_idx) = match edge {
            DockEdge::Bottom => (bar_ltrb[2], g.left as f32, g.right as f32, w.left as f32, 0usize),
            DockEdge::Right => (bar_ltrb[3], g.top as f32, g.bottom as f32, w.top as f32, 1usize),
        };
        right_fx.rim_edges[inner_rim_idx] = ((g_inner - bar_edge) / fade_dist).clamp(0.0, 1.0);
        let span = (g_outer - g_inner).max(1.0);
        let u = ((g_outer - bar_edge) / span).clamp(0.0, 1.0);
        let cut = bar_edge - radius_px.max(0.0).min(span * 0.5) * u;
        right_fx.clip_rect = if bar_edge >= g_outer - 0.5 || cut >= g_outer {
            Some([0.0; 4])
        } else if cut <= g_inner {
            None
        } else {
            let start = (cut - w_origin).max(0.0);
            Some(match edge {
                DockEdge::Bottom => [start, 0.0, w.width().max(0) as f32, w.height().max(0) as f32],
                DockEdge::Right => [0.0, start, w.width().max(0) as f32, w.height().max(0) as f32],
            })
        };
    }

    (left_fx, mid_fx, right_fx)
}

/// Pure morph geometry for one frame of [`Style::MergeBar`]:
/// returns `(screen_rect_as_f32 [left, top, right, bottom], corner_radius_px)` interpolated smoothly with an S-curve from `start`
/// (middle island's glass) to `end` (the full-width bar).
pub fn morph_rect(start: Rect, end: Rect, start_radius: f32, end_radius: f32, t: f32) -> ([f32; 4], f32) {
    let e = ease_in_out_cubic(t);
    let lerp = |a: f32, b: f32| a + (b - a) * e;
    let l = lerp(start.left as f32, end.left as f32);
    let top = lerp(start.top as f32, end.top as f32);
    let r = lerp(start.right as f32, end.right as f32);
    let b = lerp(start.bottom as f32, end.bottom as f32);
    let rad = lerp(start_radius, end_radius).max(0.0);
    ([l, top, r, b], rad)
}

#[inline]
fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let u = ((x - a) / (b - a)).clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

/// Pure full-band liquid stretch frame for [`Style::MergeBar`]:
/// starts at the middle island's exact rounded, bordered glass (`start`, `start_radius`, `rim_edges = [1; 4]`), stretches smoothly
/// outward until the rounded ends exit past the screen edges (`band`), expands vertically to the exact top and bottom pixels of
/// `band` (zero gaps), and smoothly dissolves all 4 borders and corner radius to `0.0` at `t = 1.0`.
pub fn merge_bar_frame(start: Rect, band: Rect, start_radius: f32, edge: DockEdge, t: f32) -> ([f32; 4], f32, [f32; 4]) {
    let t = t.clamp(0.0, 1.0);
    let r0 = start_radius.max(0.0);
    if t <= 0.0 {
        return ([start.left as f32, start.top as f32, start.right as f32, start.bottom as f32], r0, [1.0; 4]);
    }
    if t >= 1.0 {
        return ([band.left as f32, band.top as f32, band.right as f32, band.bottom as f32], 0.0, [0.0; 4]);
    }
    let e = ease_in_out_cubic(t);
    let v_e = ease_in_out_cubic(((t - 0.12) / 0.80).clamp(0.0, 1.0));
    let lerp = |a: f32, b: f32, u: f32| a + (b - a) * u;
    let overshoot = r0.max(24.0) * 1.4;
    let exit_span = (overshoot + r0.max(1.0)).max(1.0);
    let cross_rim = 1.0 - smoothstep(0.25, 0.92, t);

    match edge {
        DockEdge::Bottom => {
            let raw_l = lerp(start.left as f32, band.left as f32 - overshoot, e);
            let raw_r = lerp(start.right as f32, band.right as f32 + overshoot, e);
            let l = raw_l.clamp(band.left as f32, band.right as f32);
            let r = raw_r.clamp(band.left as f32, band.right as f32);
            let top = lerp(start.top as f32, band.top as f32, v_e).clamp(band.top as f32, band.bottom as f32);
            let bottom = lerp(start.bottom as f32, band.bottom as f32, v_e).clamp(band.top as f32, band.bottom as f32);

            let l_rem = ((raw_l - (band.left as f32 - overshoot)) / exit_span).clamp(0.0, 1.0);
            let r_rem = (((band.right as f32 + overshoot) - raw_r) / exit_span).clamp(0.0, 1.0);
            let radius = r0 * l_rem.max(r_rem);
            let rim = [smoothstep(0.0, 1.0, l_rem), cross_rim, smoothstep(0.0, 1.0, r_rem), cross_rim];
            ([l, top, r, bottom], radius, rim)
        }
        DockEdge::Right => {
            let raw_t = lerp(start.top as f32, band.top as f32 - overshoot, e);
            let raw_b = lerp(start.bottom as f32, band.bottom as f32 + overshoot, e);
            let top = raw_t.clamp(band.top as f32, band.bottom as f32);
            let bottom = raw_b.clamp(band.top as f32, band.bottom as f32);
            let l = lerp(start.left as f32, band.left as f32, v_e).clamp(band.left as f32, band.right as f32);
            let r = lerp(start.right as f32, band.right as f32, v_e).clamp(band.left as f32, band.right as f32);

            let t_rem = ((raw_t - (band.top as f32 - overshoot)) / exit_span).clamp(0.0, 1.0);
            let b_rem = (((band.bottom as f32 + overshoot) - raw_b) / exit_span).clamp(0.0, 1.0);
            let radius = r0 * t_rem.max(b_rem);
            let rim = [cross_rim, smoothstep(0.0, 1.0, t_rem), cross_rim, smoothstep(0.0, 1.0, b_rem)];
            ([l, top, r, bottom], radius, rim)
        }
    }
}

/// Converts a screen-space `[left, top, right, bottom]` rectangle into window-local `[x, y, w, h]` relative to `win`.
pub fn to_local_shape(screen_ltrb: [f32; 4], win: Rect) -> [f32; 4] {
    let x = (screen_ltrb[0] - win.left as f32).max(0.0);
    let y = (screen_ltrb[1] - win.top as f32).max(0.0);
    let w = (screen_ltrb[2] - screen_ltrb[0]).max(0.0);
    let h = (screen_ltrb[3] - screen_ltrb[1]).max(0.0);
    [x, y, w, h]
}

/// Returns the lowest (furthest back in z-order) valid island HWND from `hwnds`, or `0` if none are valid.
pub fn lowest_island(hwnds: &[isize]) -> isize {
    let mut lowest = 0isize;
    for &h in hwnds {
        if h == 0 || !crate::window::exists(h) {
            continue;
        }
        if lowest == 0 || island::is_above(lowest, h) {
            lowest = h;
        }
    }
    lowest
}

/// Returns whether the HyperGlass backdrop window on `mon` is attached and has presented its first frame (`GlassState::Running`),
/// or `true` when it already failed (so fallback can proceed without hanging).
pub fn glass_ready(mon: u32) -> bool {
    let hwnd = list().iter().find(|w| w.mon == mon && w.kind == SurfaceKind::Glass).map(|w| w.hwnd);
    match hwnd {
        Some(h) => matches!(crate::glass::state(h), GlassState::Running | GlassState::Failed(_)),
        None => false,
    }
}

/// Acrylic ABGR tint (`0xAABBGGRR`) for [`Style::Blur`] scaled by `alpha` (`0.0..=1.0`). Alpha byte stays `>= 1` so DWM keeps
/// Acrylic active without flashing opaque black.
pub fn acrylic_color(dark: bool, alpha: f32) -> u32 {
    let base: u32 = if dark { 0x70_16_12_10 } else { 0x7A_FA_F7_F4 };
    let max_a = (base >> 24) as f32;
    let a = ((max_a * alpha.clamp(0.0, 1.0)).round() as u32).clamp(1, 0xFF);
    (base & 0x00FF_FFFF) | (a << 24)
}

#[inline]
fn premul_bgra(r: u8, g: u8, b: u8, a: u8) -> u32 {
    let af = u32::from(a);
    let pr = (u32::from(r) * af + 127) / 255;
    let pg = (u32::from(g) * af + 127) / 255;
    let pb = (u32::from(b) * af + 127) / 255;
    (af << 24) | (pr << 16) | (pg << 8) | pb
}

#[inline]
fn lerp_u8(a: u8, b: u8, num: usize, den: usize) -> u8 {
    if den == 0 {
        return a;
    }
    let a = i32::from(a);
    let b = i32::from(b);
    (a + ((b - a) * num as i32) / den as i32).clamp(0, 255) as u8
}

/// Pure pixel renderer for [`Style::Solid`] (painted ONCE at full opacity; fully opaque top hairline prevents any 1 px desktop slit).
pub fn render_solid_pixels(width: usize, height: usize, edge: DockEdge, dark: bool) -> Vec<u32> {
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let (border, start, end) = if dark {
        ((38, 40, 48, 255), (18, 19, 24, 255), (14, 15, 19, 255))
    } else {
        ((212, 214, 220, 255), (243, 244, 247, 255), (236, 238, 242, 255))
    };
    let border_px = premul_bgra(border.0, border.1, border.2, border.3);
    let mut pixels = vec![0u32; width * height];
    match edge {
        DockEdge::Bottom => {
            let span = height.saturating_sub(1);
            for y in 0..height {
                let px = if y == 0 && height > 1 {
                    border_px
                } else {
                    let t = y.saturating_sub(1);
                    let den = span.saturating_sub(1);
                    premul_bgra(lerp_u8(start.0, end.0, t, den), lerp_u8(start.1, end.1, t, den), lerp_u8(start.2, end.2, t, den), lerp_u8(start.3, end.3, t, den))
                };
                pixels[y * width..(y + 1) * width].fill(px);
            }
        }
        DockEdge::Right => {
            let span = width.saturating_sub(1);
            let mut row_colors = vec![0u32; width];
            for (x, slot) in row_colors.iter_mut().enumerate() {
                *slot = if x == 0 && width > 1 {
                    border_px
                } else {
                    let t = x.saturating_sub(1);
                    let den = span.saturating_sub(1);
                    premul_bgra(lerp_u8(start.0, end.0, t, den), lerp_u8(start.1, end.1, t, den), lerp_u8(start.2, end.2, t, den), lerp_u8(start.3, end.3, t, den))
                };
            }
            for y in 0..height {
                pixels[y * width..(y + 1) * width].copy_from_slice(&row_colors);
            }
        }
    }
    pixels
}

// ---------------------------------------------------------------- right-click callback & native Win32 backdrop windows

type RightClickHandler = Box<dyn Fn(u32, i32, i32) + Send>;

static ON_RIGHT_CLICK: Mutex<Option<RightClickHandler>> = Mutex::new(None);

/// Registers a callback invoked on `WM_RBUTTONUP` over any backdrop window with `(mon_id, screen_x, screen_y)`.
pub fn on_right_click(handler: impl Fn(u32, i32, i32) + Send + 'static) {
    *ON_RIGHT_CLICK.lock().unwrap_or_else(|p| p.into_inner()) = Some(Box::new(handler));
}

#[repr(C)]
struct AccentPolicy {
    accent_state: u32,
    accent_flags: u32,
    gradient_color: u32,
    animation_id: u32,
}

#[repr(C)]
struct WindowCompositionAttribData {
    attrib: u32,
    pv_data: *mut c_void,
    cb_data: usize,
}

type SetWindowCompositionAttributeFn = unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> i32;

fn apply_acrylic(hwnd: HWND, dark: bool, alpha: f32) -> bool {
    unsafe {
        let Ok(user32) = GetModuleHandleW(w!("user32.dll")) else {
            return false;
        };
        let Some(proc) = GetProcAddress(user32, PCSTR(c"SetWindowCompositionAttribute".as_ptr().cast())) else {
            return false;
        };
        let func: SetWindowCompositionAttributeFn = std::mem::transmute(proc);
        let mut policy = AccentPolicy {
            accent_state: ACCENT_ENABLE_ACRYLICBLURBEHIND,
            accent_flags: 0,
            gradient_color: acrylic_color(dark, alpha),
            animation_id: 0,
        };
        let mut data = WindowCompositionAttribData {
            attrib: WCA_ACCENT_POLICY,
            pv_data: (&mut policy as *mut AccentPolicy).cast(),
            cb_data: size_of::<AccentPolicy>(),
        };
        func(hwnd, &mut data) != 0
    }
}

#[derive(Clone, Copy)]
struct Win {
    mon: u32,
    hwnd: isize,
    kind: SurfaceKind,
    spec: Spec,
}

static WINDOWS: Mutex<Vec<Win>> = Mutex::new(Vec::new());

fn list() -> MutexGuard<'static, Vec<Win>> {
    WINDOWS.lock().unwrap_or_else(|p| p.into_inner())
}

fn hwnd_of(h: isize) -> HWND {
    HWND(h as *mut _)
}

fn insert_after(behind_hwnd: isize) -> HWND {
    if behind_hwnd != 0 && crate::window::exists(behind_hwnd) {
        hwnd_of(behind_hwnd)
    } else {
        HWND_TOPMOST
    }
}

fn glass_options_for(spec: Spec) -> GlassOptions {
    GlassOptions {
        dark: spec.dark,
        radius_px: Some(spec.radius_px.max(0.0)),
        cut_corners: true,
        shape: Some(spec.shape),
        shadow: None,
    }
}

fn glass_effects_for(spec: Spec) -> GlassEffects {
    GlassEffects { rim_edges: spec.rim_edges, clip_rect: None }
}

fn destroy_win(w: Win) {
    if w.kind == SurfaceKind::Glass {
        crate::glass::detach(w.hwnd);
    }
    let _ = unsafe { DestroyWindow(hwnd_of(w.hwnd)) };
}

/// Synchronises the native backdrop windows to match `want` (at most one per monitor). Cheap no-op when nothing changed.
pub fn sync(want: &[Spec]) {
    let have: Vec<Win> = list().clone();

    let mut keep = Vec::new();
    for w in have {
        let still = want.iter().find(|s| s.mon == w.mon);
        let same_kind = still.is_some_and(|s| s.style.surface_kind(s.use_glass) == w.kind);
        let glass_failed = w.kind == SurfaceKind::Glass && matches!(crate::glass::state(w.hwnd), GlassState::Failed(_));
        if same_kind && !glass_failed && crate::window::exists(w.hwnd) {
            keep.push(w);
        } else {
            destroy_win(w);
        }
    }

    for &spec in want {
        if spec.rect.width() <= 0 || spec.rect.height() <= 0 {
            continue;
        }
        if let Some(existing) = keep.iter().find(|w| w.mon == spec.mon).copied() {
            update_existing(existing, spec);
        } else if let Some(win) = create(spec) {
            list().push(win);
        }
    }
}

/// Destroys all backdrop windows immediately (detaching any HyperGlass targets cleanly).
pub fn clear() {
    sync(&[]);
}

fn update_existing(existing: Win, spec: Spec) {
    let h = hwnd_of(existing.hwnd);
    let rect_changed = existing.spec.rect != spec.rect;
    let z_changed = existing.spec.behind_hwnd != spec.behind_hwnd
        || (spec.behind_hwnd != 0 && island::is_above(existing.hwnd, spec.behind_hwnd));

    match existing.kind {
        SurfaceKind::Glass => {
            if rect_changed || z_changed {
                let after = insert_after(spec.behind_hwnd);
                let flags = if rect_changed {
                    SWP_NOACTIVATE | SWP_NOOWNERZORDER
                } else {
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER
                };
                unsafe {
                    let _ = SetWindowPos(h, Some(after), spec.rect.left, spec.rect.top, spec.rect.width(), spec.rect.height(), flags);
                }
            }
            let opts_changed = existing.spec.dark != spec.dark
                || existing.spec.style != spec.style
                || existing.spec.shape != spec.shape
                || (existing.spec.radius_px - spec.radius_px).abs() > 0.05;
            let rim_changed = existing.spec.rim_edges.iter().zip(spec.rim_edges).any(|(a, b)| (a - b).abs() > 0.004);
            if rim_changed || existing.spec.style != spec.style {
                crate::glass::set_effects(existing.hwnd, glass_effects_for(spec));
            }
            if opts_changed || rect_changed {
                crate::glass::set_options(existing.hwnd, glass_options_for(spec));
            }
        }
        SurfaceKind::Layered => {
            let content_changed = rect_changed
                || existing.spec.edge != spec.edge
                || existing.spec.style != spec.style
                || existing.spec.dark != spec.dark;
            let alpha_changed = (existing.spec.alpha - spec.alpha).abs() > 0.002;
            let shape_changed = existing.spec.shape != spec.shape || (existing.spec.radius_px - spec.radius_px).abs() > 0.05;
            if content_changed {
                paint_layered_full(h, spec);
            } else if alpha_changed {
                // Zero-copy hardware DWM alpha update: no DIB allocation, no pixel copy!
                update_layered_alpha(h, spec.alpha);
            }
            if shape_changed || rect_changed {
                apply_shape_region(h, spec);
            }
            if z_changed || content_changed {
                let after = insert_after(spec.behind_hwnd);
                unsafe {
                    let _ = SetWindowPos(h, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
                }
            }
        }
        SurfaceKind::Blur => {
            if existing.spec.dark != spec.dark || (existing.spec.alpha - spec.alpha).abs() > 0.015 {
                let _ = apply_acrylic(h, spec.dark, spec.alpha);
            }
            if rect_changed || z_changed {
                let after = insert_after(spec.behind_hwnd);
                let flags = if rect_changed {
                    SWP_NOACTIVATE | SWP_NOOWNERZORDER
                } else {
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER
                };
                unsafe {
                    let _ = SetWindowPos(h, Some(after), spec.rect.left, spec.rect.top, spec.rect.width(), spec.rect.height(), flags);
                }
            }
        }
    }

    if let Some(w) = list().iter_mut().find(|w| w.hwnd == existing.hwnd) {
        w.spec = spec;
    }
}

fn create(spec: Spec) -> Option<Win> {
    match spec.style.surface_kind(spec.use_glass) {
        SurfaceKind::Glass => create_glass(spec).or_else(|| create_layered(spec)),
        SurfaceKind::Blur => create_blur(spec).or_else(|| create_layered(spec)),
        SurfaceKind::Layered => create_layered(spec),
    }
}

fn register_class(once: &Once, name: PCWSTR, layered: bool) -> Option<windows::Win32::Foundation::HMODULE> {
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        once.call_once(|| {
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(if layered { layered_proc } else { blur_proc }),
                hInstance: hinst.into(),
                lpszClassName: name,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                ..Default::default()
            };
            RegisterClassExW(&wc);
        });
        Some(hinst)
    }
}

fn configure_dwm(h: HWND, extend_frame: bool) {
    unsafe {
        let set = |attr, value: u32| {
            let _ = DwmSetWindowAttribute(h, attr, &value as *const u32 as *const _, size_of::<u32>() as u32);
        };
        set(DWMWA_EXCLUDED_FROM_PEEK, 1);
        set(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND.0 as u32);
        set(DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE);
        if extend_frame {
            let margins = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
            let _ = DwmExtendFrameIntoClientArea(h, &margins);
        } else {
            set(DWMWA_NCRENDERING_POLICY, DWMNCRP_DISABLED.0 as u32);
        }
    }
}

fn create_glass(spec: Spec) -> Option<Win> {
    static CLASS_ONCE: Once = Once::new();
    let hinst = register_class(&CLASS_ONCE, CLASS_GLASS, true)?;
    let r = spec.rect;
    unsafe {
        // No WS_EX_TRANSPARENT so right-clicking the merged glass bar opens the Dock menu instead of desktop menu
        let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let h = CreateWindowExW(ex, CLASS_GLASS, w!(""), WS_POPUP, r.left, r.top, r.width(), r.height(), None, None, Some(hinst.into()), None).ok()?;
        configure_dwm(h, false);
        let hwnd = h.0 as isize;
        let after = insert_after(spec.behind_hwnd);
        let _ = SetWindowPos(h, Some(after), r.left, r.top, r.width(), r.height(), SWP_NOACTIVATE | SWP_NOOWNERZORDER);
        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(h, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
        if !crate::glass::attach_with(hwnd, glass_options_for(spec)) {
            let _ = DestroyWindow(h);
            return None;
        }
        crate::glass::set_effects(hwnd, glass_effects_for(spec));
        Some(Win { mon: spec.mon, hwnd, kind: SurfaceKind::Glass, spec })
    }
}

fn create_blur(spec: Spec) -> Option<Win> {
    static CLASS_ONCE: Once = Once::new();
    let hinst = register_class(&CLASS_ONCE, CLASS_BLUR, false)?;
    let r = spec.rect;
    unsafe {
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let h = CreateWindowExW(ex, CLASS_BLUR, w!(""), WS_POPUP, r.left, r.top, r.width(), r.height(), None, None, Some(hinst.into()), None).ok()?;
        configure_dwm(h, true);
        if !apply_acrylic(h, spec.dark, spec.alpha) {
            let _ = DestroyWindow(h);
            return None;
        }
        let after = insert_after(spec.behind_hwnd);
        let _ = SetWindowPos(h, Some(after), r.left, r.top, r.width(), r.height(), SWP_NOACTIVATE | SWP_NOOWNERZORDER);
        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(h, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
        Some(Win { mon: spec.mon, hwnd: h.0 as isize, kind: SurfaceKind::Blur, spec })
    }
}

fn create_layered(spec: Spec) -> Option<Win> {
    static CLASS_ONCE: Once = Once::new();
    let hinst = register_class(&CLASS_ONCE, CLASS_LAYERED, true)?;
    let r = spec.rect;
    unsafe {
        let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let h = CreateWindowExW(ex, CLASS_LAYERED, w!(""), WS_POPUP, r.left, r.top, r.width(), r.height(), None, None, Some(hinst.into()), None).ok()?;
        configure_dwm(h, false);
        paint_layered_full(h, spec);
        apply_shape_region(h, spec);
        let after = insert_after(spec.behind_hwnd);
        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(h, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
        Some(Win { mon: spec.mon, hwnd: h.0 as isize, kind: SurfaceKind::Layered, spec })
    }
}

/// Clips a `Blur` or `Solid` backdrop window to `spec.shape` + `spec.radius_px` via `SetWindowRgn` so it expands smoothly from the
/// middle island to full width without resizing the HWND or reallocating its surface. Clears the region once settled at full width.
fn apply_shape_region(h: HWND, spec: Spec) {
    let w = spec.rect.width().max(0) as f32;
    let ht = spec.rect.height().max(0) as f32;
    let full = spec.radius_px < 0.5
        && spec.shape[0] <= 0.5
        && spec.shape[1] <= 0.5
        && spec.shape[2] >= w - 0.5
        && spec.shape[3] >= ht - 0.5;
    unsafe {
        if full {
            let _ = SetWindowRgn(h, None, true);
            return;
        }
        let x0 = spec.shape[0].round() as i32;
        let y0 = spec.shape[1].round() as i32;
        let x1 = (spec.shape[0] + spec.shape[2]).round() as i32;
        let y1 = (spec.shape[1] + spec.shape[3]).round() as i32;
        let d = (spec.radius_px.max(0.0) * 2.0).round() as i32;
        let hrgn = if d > 1 {
            CreateRoundRectRgn(x0, y0, x1 + 1, y1 + 1, d, d)
        } else {
            CreateRectRgn(x0, y0, x1, y1)
        };
        if !hrgn.is_invalid() && SetWindowRgn(h, Some(hrgn), true) == 0 {
            let _ = DeleteObject(HGDIOBJ(hrgn.0));
        }
    }
}

fn alpha_byte(alpha: f32) -> u8 {
    // Keep at least 1 when barely visible so right-clicks are still hit-tested while fading, 0 when completely gone
    (alpha.clamp(0.0, 1.0) * 255.0).round().clamp(0.0, 255.0) as u8
}

fn update_layered_alpha(h: HWND, alpha: f32) {
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: alpha_byte(alpha),
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    unsafe {
        let _ = UpdateLayeredWindow(h, None, None, None, None, None, COLORREF(0), Some(&blend), ULW_ALPHA);
    }
}

fn paint_layered_full(h: HWND, spec: Spec) {
    let w = spec.rect.width().max(1) as usize;
    let ht = spec.rect.height().max(1) as usize;
    let pixels = render_solid_pixels(w, ht, spec.edge, spec.dark);
    if pixels.is_empty() {
        return;
    }
    unsafe {
        let mem_dc = CreateCompatibleDC(None);
        if mem_dc.is_invalid() {
            return;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(ht as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        if let Ok(hbmp) = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            if !bits.is_null() {
                std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u32>(), pixels.len());
                let old = SelectObject(mem_dc, HGDIOBJ(hbmp.0));
                let pt_dst = POINT { x: spec.rect.left, y: spec.rect.top };
                let size = SIZE { cx: w as i32, cy: ht as i32 };
                let pt_src = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: alpha_byte(spec.alpha),
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let _ = UpdateLayeredWindow(h, None, Some(&pt_dst), Some(&size), Some(mem_dc), Some(&pt_src), COLORREF(0), Some(&blend), ULW_ALPHA);
                let _ = SelectObject(mem_dc, old);
            }
            let _ = DeleteObject(HGDIOBJ(hbmp.0));
        }
        let _ = DeleteDC(mem_dc);
    }
}

fn dispatch_right_click(hwnd: HWND) {
    let key = hwnd.0 as isize;
    let mon = list().iter().find(|w| w.hwnd == key).map(|w| w.mon);
    let Some(mon) = mon else { return };
    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_err() {
        return;
    }
    if let Some(handler) = ON_RIGHT_CLICK.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
        handler(mon, pt.x, pt.y);
    }
}

unsafe extern "system" fn blur_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE),
        WM_RBUTTONUP => {
            dispatch_right_click(hwnd);
            return LRESULT(0);
        }
        WM_NCDESTROY => list().retain(|w| w.hwnd != hwnd.0 as isize),
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

unsafe extern "system" fn layered_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE),
        WM_RBUTTONUP => {
            dispatch_right_click(hwnd);
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_NCDESTROY => list().retain(|w| w.hwnd != hwnd.0 as isize),
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON: Rect = Rect::new(0, 0, 2560, 1440);

    #[test]
    fn wanted_requires_reserve_visible_and_maximized() {
        assert!(wanted(true, false, false, false, true));
        assert!(!wanted(false, false, false, false, true));
        assert!(!wanted(true, true, false, false, true));
        assert!(!wanted(true, false, true, false, true));
        assert!(!wanted(true, false, false, true, true));
        assert!(!wanted(true, false, false, false, false));
    }

    #[test]
    fn progressive_wipe_clips_islands_pixel_by_pixel_as_bar_sweeps() {
        let lw = Rect::new(10, 1380, 310, 1440);
        let mw = Rect::new(900, 1380, 1660, 1440);
        let rw = Rect::new(2250, 1380, 2550, 1440);

        // Before bar reaches left or right: left & right completely unclipped
        let (lc, mc, rc) = progressive_wipe_clips(true, [500.0, 1380.0, 2000.0, 1440.0], Some(lw), Some(mw), Some(rw), DockEdge::Bottom);
        assert_eq!(lc, None);
        assert_eq!(mc, Some([0.0; 4]));
        assert_eq!(rc, None);

        // Halfway through left (bar_l = 210 -> 200 px left of left_win remains visible) and right (bar_r = 2350 -> x0=100..300 remains visible)
        let (lc, _, rc) = progressive_wipe_clips(true, [210.0, 1380.0, 2350.0, 1440.0], Some(lw), Some(mw), Some(rw), DockEdge::Bottom);
        assert_eq!(lc, Some([0.0, 0.0, 200.0, 60.0]));
        assert_eq!(rc, Some([100.0, 0.0, 300.0, 60.0]));

        // Fully covered: both clipped to empty
        let (lc, _, rc) = progressive_wipe_clips(true, [0.0, 1380.0, 2560.0, 1440.0], Some(lw), Some(mw), Some(rw), DockEdge::Bottom);
        assert_eq!(lc, Some([0.0; 4]));
        assert_eq!(rc, Some([0.0; 4]));
    }

    #[test]
    fn solid_pixels_are_valid_premultiplied_bgra() {
        for edge in [DockEdge::Bottom, DockEdge::Right] {
            for dark in [true, false] {
                let pixels = render_solid_pixels(16, 12, edge, dark);
                assert_eq!(pixels.len(), 16 * 12);
                for &p in &pixels {
                    let a = (p >> 24) & 0xff;
                    let r = (p >> 16) & 0xff;
                    let g = (p >> 8) & 0xff;
                    let b = p & 0xff;
                    assert!(r <= a && g <= a && b <= a);
                }
            }
        }
    }

    #[test]
    fn pill_wipe_dissolves_facing_inner_rims_and_clips_at_exact_outer_edges() {
        let lg = Rect::new(12, 1388, 312, 1436);
        let lw = Rect::new(8, 1384, 316, 1440);
        let mw = Rect::new(896, 1360, 1664, 1440);
        let rg = Rect::new(2248, 1388, 2548, 1436);
        let rw = Rect::new(2244, 1384, 2552, 1440);

        // Far from sides: middle clipped, sides keep full rims and no clip
        let (l, m, r) = pill_wipe_effects(true, [900.0, 1364.0, 1660.0, 1436.0], 24.0, Some((lg, lw)), Some(mw), Some((rg, rw)), DockEdge::Bottom);
        assert_eq!(m.clip_rect, Some([0.0; 4]));
        assert_eq!(l.rim_edges, [1.0; 4]);
        assert_eq!(l.clip_rect, None);
        assert_eq!(r.rim_edges, [1.0; 4]);
        assert_eq!(r.clip_rect, None);

        // Approaching halfway through fade distance (24 px before contact): facing inner rims fade to 0.5 while outer rims stay 1.0
        let (l, _, r) = pill_wipe_effects(true, [336.0, 1364.0, 2224.0, 1436.0], 24.0, Some((lg, lw)), Some(mw), Some((rg, rw)), DockEdge::Bottom);
        assert!((l.rim_edges[2] - 0.5).abs() < 0.01);
        assert_eq!(l.rim_edges[0], 1.0);
        assert!((r.rim_edges[0] - 0.5).abs() < 0.01);
        assert_eq!(r.rim_edges[2], 1.0);
        assert_eq!(l.clip_rect, None);
        assert_eq!(r.clip_rect, None);

        // Sweeping across sides: facing inner rims are 0.0 and progressive clip narrows each island
        let (l, _, r) = pill_wipe_effects(true, [162.0, 1364.0, 2398.0, 1436.0], 24.0, Some((lg, lw)), Some(mw), Some((rg, rw)), DockEdge::Bottom);
        assert_eq!(l.rim_edges[2], 0.0);
        assert_eq!(r.rim_edges[0], 0.0);
        assert!(l.clip_rect.is_some_and(|c| c[2] > 0.0 && c[2] < lw.width() as f32));
        assert!(r.clip_rect.is_some_and(|c| c[0] > 0.0 && c[0] < rw.width() as f32));

        // Settled at exact outer glass edges (even though lw.left < lg.left): both side islands completely wiped
        let (l, _, r) = pill_wipe_effects(true, [12.0, 1364.0, 2548.0, 1436.0], 24.0, Some((lg, lw)), Some(mw), Some((rg, rw)), DockEdge::Bottom);
        assert_eq!(l.clip_rect, Some([0.0; 4]));
        assert_eq!(r.clip_rect, Some([0.0; 4]));
    }

    #[test]
    fn merge_bar_frame_starts_as_bordered_middle_and_ends_gapless_borderless() {
        let band = Rect::new(0, 1360, 2560, 1440);
        let mid = Rect::new(900, 1364, 1660, 1436);

        // t = 0: exact middle island glass with full rounded corners and all 4 borders intact
        let (rect0, rad0, rim0) = merge_bar_frame(mid, band, 24.0, DockEdge::Bottom, 0.0);
        assert_eq!(rect0, [900.0, 1364.0, 1660.0, 1436.0]);
        assert!((rad0 - 24.0).abs() < 0.01);
        assert_eq!(rim0, [1.0; 4]);

        // Mid-sweep: left/right ends stay rounded with visible side rims while expanding outward
        let (rect_mid, rad_mid, rim_mid) = merge_bar_frame(mid, band, 24.0, DockEdge::Bottom, 0.5);
        assert!(rect_mid[0] < 900.0 && rect_mid[2] > 1660.0);
        assert!((rad_mid - 24.0).abs() < 0.01);
        assert_eq!(rim_mid[0], 1.0);
        assert_eq!(rim_mid[2], 1.0);
        assert!(rim_mid[1] > 0.0 && rim_mid[1] < 1.0);

        // t = 1: fills band edge-to-edge and pixel-0 to last-pixel with zero radius and zero borders
        let (rect1, rad1, rim1) = merge_bar_frame(mid, band, 24.0, DockEdge::Bottom, 1.0);
        assert_eq!(rect1, [0.0, 1360.0, 2560.0, 1440.0]);
        assert_eq!(rad1, 0.0);
        assert_eq!(rim1, [0.0; 4]);

        // Right-edge vertical dock symmetry
        let rband = Rect::new(2480, 0, 2560, 1440);
        let rmid = Rect::new(2484, 500, 2556, 940);
        let (rr1, rrad1, rrim1) = merge_bar_frame(rmid, rband, 24.0, DockEdge::Right, 1.0);
        assert_eq!(rr1, [2480.0, 0.0, 2560.0, 1440.0]);
        assert_eq!(rrad1, 0.0);
        assert_eq!(rrim1, [0.0; 4]);
    }

    #[test]
    fn band_rect_handles_bottom_and_right_edges() {
        assert_eq!(band_rect(MON, Rect::new(0, 0, 2560, 1380), DockEdge::Bottom, 80), Rect::new(0, 1380, 2560, 1440));
        assert_eq!(band_rect(MON, Rect::new(0, 0, 2480, 1440), DockEdge::Right, 60), Rect::new(2480, 0, 2560, 1440));
    }
}
