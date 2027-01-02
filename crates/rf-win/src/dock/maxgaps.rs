//! Screen edge gaps for maximized windows (#7245).
//!
//! Keeps `WS_MAXIMIZE` intact and never touches `rcWork` / `SPI_SETWORKAREA`. Instead, an event-driven
//! per-monitor DPI-aware background thread watches window placement (`SetWinEventHook`) and display /
//! work-area changes (`WM_DISPLAYCHANGE`, `WM_SETTINGCHANGE`), and repositions ordinary maximized
//! windows with non-blocking `SetWindowPos(..., SWP_ASYNCWINDOWPOS | SWP_NOZORDER | SWP_NOOWNERZORDER |
//! SWP_NOACTIVATE)` so their visible DWM frames sit at the configured logical-pixel gap on non-dock
//! edges.
//!
//! The pure geometry, DPI scaling, DWM overhang compensation, fight-cap, and maximize/restore cycle
//! tracking live in [`GapController`] and the free functions below so they can be stress-tested without
//! Win32 side effects.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};

use super::layout::{DockEdge, Rect};

/// Maximum configurable gap in logical pixels (#7245).
pub const MAX_GAP_LOGICAL: u8 = 32;

/// Maximum consecutive reposition attempts within [`FIGHT_WINDOW_MS`] before an HWND is marked as
/// fighting (e.g. custom-chrome apps snapping themselves back to `rcWork` on `WM_WINDOWPOSCHANGING`).
pub const MAX_FIGHT_ATTEMPTS: u8 = 3;

/// Time window (ms) during which repeated snap-backs count toward the per-HWND fight-cap.
pub const FIGHT_WINDOW_MS: u64 = 1500;

/// Pixel tolerance when comparing a window's current rect against its target rect.
pub const RECT_TOLERANCE_PX: i32 = 1;

/// Coalescing delay (ms) for bursts of placement / display events.
const COALESCE_MS: u32 = 40;

/// Minimum visible window size (px) we will ever shrink a maximized window to.
const MIN_VISIBLE_PX: i32 = 100;

/// Configuration snapshot shared between the Dock host and the watcher thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GapConfig {
    /// Whether screen edge gaps are active (false when setting is off or Dock is in desktop-only mode).
    pub enabled: bool,
    /// Gap in logical pixels, clamped to `0..=32`.
    pub gap_logical: u8,
    /// Screen edge where the Dock sits.
    pub dock_edge: DockEdge,
    /// Whether the Dock is shown on secondary monitors too (`dock_all_monitors`).
    pub dock_all_monitors: bool,
}

impl Default for GapConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            gap_logical: 8,
            dock_edge: DockEdge::Bottom,
            dock_all_monitors: true,
        }
    }
}

/// Snapshot of a monitor's geometry and DPI in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonitorSnapshot {
    pub handle: isize,
    pub work: Rect,
    pub monitor: Rect,
    pub dpi: u32,
    pub is_primary: bool,
}

/// Snapshot of an eligible maximized window's geometry in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowSnapshot {
    pub hwnd: isize,
    pub monitor: isize,
    /// Outer window rect (`GetWindowRect`), including invisible DWM resize borders.
    pub win_rect: Rect,
    /// Visible frame rect (`DWMWA_EXTENDED_FRAME_BOUNDS`), falling back to `win_rect`.
    pub ext_rect: Rect,
}

/// What [`GapController::evaluate`] decides to do for a maximized window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveAction {
    None,
    Move(Rect),
}

// ---------------------------------------------------------------- pure math & state machine

/// Which edge of a monitor hosts the Dock, or `None` when the Dock is not shown on that monitor (#7245).
pub fn dock_edge_for_monitor(cfg: &GapConfig, is_primary: bool) -> Option<DockEdge> {
    if is_primary || cfg.dock_all_monitors {
        Some(cfg.dock_edge)
    } else {
        None
    }
}

/// Converts a logical-pixel gap (`0..=32`) to physical pixels at `dpi` (0 falls back to 96).
pub fn scale_gap_px(gap_logical: u8, dpi: u32) -> i32 {
    let clamped = gap_logical.min(MAX_GAP_LOGICAL);
    if clamped == 0 {
        return 0;
    }
    let eff_dpi = if dpi == 0 { 96 } else { dpi };
    (f32::from(clamped) * (eff_dpi as f32 / 96.0)).round() as i32
}

/// Computes the outer `SetWindowPos` rectangle so the window's *visible* frame (`ext_rect`) sits
/// inset from `work` by `gap_px` on every non-dock edge, compensating for invisible DWM resize
/// border overhang (`win_rect` vs `ext_rect`). Returns `None` if the resulting visible area would
/// be too small.
pub fn compute_target_rect(
    work: Rect,
    win_rect: Rect,
    ext_rect: Rect,
    gap_px: i32,
    dock_edge: Option<DockEdge>,
    dpi: u32,
) -> Option<Rect> {
    let gap = gap_px.max(0);
    let desired_visible = Rect::new(
        work.left + if dock_edge == Some(DockEdge::Left) { 0 } else { gap },
        work.top + if dock_edge == Some(DockEdge::Top) { 0 } else { gap },
        work.right - if dock_edge == Some(DockEdge::Right) { 0 } else { gap },
        work.bottom - if dock_edge == Some(DockEdge::Bottom) { 0 } else { gap },
    );
    if desired_visible.width() < MIN_VISIBLE_PX || desired_visible.height() < MIN_VISIBLE_PX {
        return None;
    }
    let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
    let max_overhang = ((32.0 * scale).round() as i32).max(32);
    let over_left = (ext_rect.left - win_rect.left).clamp(0, max_overhang);
    let over_top = (ext_rect.top - win_rect.top).clamp(0, max_overhang);
    let over_right = (win_rect.right - ext_rect.right).clamp(0, max_overhang);
    let over_bottom = (win_rect.bottom - ext_rect.bottom).clamp(0, max_overhang);
    Some(Rect::new(
        desired_visible.left - over_left,
        desired_visible.top - over_top,
        desired_visible.right + over_right,
        desired_visible.bottom + over_bottom,
    ))
}

/// Whether two rectangles agree within `tol` pixels on every edge.
pub fn rects_close(a: Rect, b: Rect, tol: i32) -> bool {
    (a.left - b.left).abs() <= tol
        && (a.top - b.top).abs() <= tol
        && (a.right - b.right).abs() <= tol
        && (a.bottom - b.bottom).abs() <= tol
}

#[derive(Clone, Copy, Debug)]
struct WinTrack {
    monitor: isize,
    last_target: Option<Rect>,
    attempts: u8,
    first_attempt_ms: u64,
    fighting: bool,
    uipi_blocked: bool,
    gapped: bool,
}

/// Pure per-HWND controller that computes reposition actions, enforces the fight-cap against
/// custom-chrome snap-back apps, and clears state cleanly on restore/destroy/monitor-change (#7245).
#[derive(Debug, Default)]
pub struct GapController {
    tracks: HashMap<isize, WinTrack>,
}

impl GapController {
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears state when a window leaves the maximized state so the next maximize starts fresh.
    pub fn on_unmaximized(&mut self, hwnd: isize) {
        self.tracks.remove(&hwnd);
    }

    /// Clears state when a window is destroyed (handles can be recycled by Windows).
    pub fn on_destroyed(&mut self, hwnd: isize) {
        self.tracks.remove(&hwnd);
    }

    /// Marks a window as UIPI-blocked (elevated) so we stop trying `SetWindowPos` while it stays maximized.
    pub fn on_uipi_denied(&mut self, hwnd: isize) {
        if let Some(t) = self.tracks.get_mut(&hwnd) {
            t.uipi_blocked = true;
        }
    }

    /// Removes any tracked window that is no longer in the live maximized set.
    pub fn prune_except(&mut self, alive_maximized: &HashSet<isize>) {
        self.tracks.retain(|h, _| alive_maximized.contains(h));
    }

    /// Whether a location change on an already-maximized window should trigger a coalesced check
    /// (true when tracked and not parked by fight-cap or UIPI).
    pub fn should_recheck_maximized(&self, hwnd: isize) -> bool {
        match self.tracks.get(&hwnd) {
            Some(t) => !t.fighting && !t.uipi_blocked,
            None => true,
        }
    }

    /// Whether `hwnd` is currently parked by the fight-cap.
    pub fn is_fighting(&self, hwnd: isize) -> bool {
        self.tracks.get(&hwnd).is_some_and(|t| t.fighting)
    }

    /// Whether `hwnd` is currently marked as UIPI-blocked.
    pub fn is_uipi_blocked(&self, hwnd: isize) -> bool {
        self.tracks.get(&hwnd).is_some_and(|t| t.uipi_blocked)
    }

    /// Number of currently tracked maximized windows.
    pub fn tracked_len(&self) -> usize {
        self.tracks.len()
    }

    /// Decides whether to reposition `win` on `mon` under `cfg` at monotonic time `now_ms`.
    pub fn evaluate(
        &mut self,
        win: &WindowSnapshot,
        mon: &MonitorSnapshot,
        cfg: &GapConfig,
        now_ms: u64,
    ) -> MoveAction {
        if !cfg.enabled || cfg.gap_logical == 0 {
            return MoveAction::None;
        }
        let gap_px = scale_gap_px(cfg.gap_logical, mon.dpi);
        if gap_px <= 0 {
            return MoveAction::None;
        }
        let dock_edge = dock_edge_for_monitor(cfg, mon.is_primary);
        let Some(target) = compute_target_rect(mon.work, win.win_rect, win.ext_rect, gap_px, dock_edge, mon.dpi) else {
            return MoveAction::None;
        };

        let track = self.tracks.entry(win.hwnd).or_insert(WinTrack {
            monitor: win.monitor,
            last_target: None,
            attempts: 0,
            first_attempt_ms: now_ms,
            fighting: false,
            uipi_blocked: false,
            gapped: false,
        });

        // Moving a maximized window to another monitor (e.g. Win+Shift+Arrow) starts a fresh budget there.
        if track.monitor != win.monitor {
            track.monitor = win.monitor;
            track.last_target = None;
            track.attempts = 0;
            track.first_attempt_ms = now_ms;
            track.fighting = false;
        }

        if track.uipi_blocked || track.fighting {
            return MoveAction::None;
        }

        if rects_close(win.win_rect, target, RECT_TOLERANCE_PX) {
            track.gapped = true;
            // Only clear attempt count once the window has held its gapped position past the fight window,
            // so an app that accepts for one frame and snaps back 50 ms later still trips the fight-cap.
            if track.attempts > 0 && now_ms.saturating_sub(track.first_attempt_ms) >= FIGHT_WINDOW_MS {
                track.attempts = 0;
            }
            return MoveAction::None;
        }

        if track.last_target != Some(target) {
            // Target changed (gap setting, display, or work area changed): reset the attempt budget.
            track.attempts = 0;
            track.first_attempt_ms = now_ms;
            track.last_target = Some(target);
        } else if track.attempts > 0 && now_ms.saturating_sub(track.first_attempt_ms) >= FIGHT_WINDOW_MS {
            track.attempts = 0;
            track.first_attempt_ms = now_ms;
        }

        if track.attempts >= MAX_FIGHT_ATTEMPTS {
            track.fighting = true;
            return MoveAction::None;
        }

        if track.attempts == 0 {
            track.first_attempt_ms = now_ms;
        }
        track.attempts += 1;
        track.last_target = Some(target);
        track.gapped = true;
        MoveAction::Move(target)
    }

    /// Computes restore moves back to full `rcWork` for every gapped, non-fighting, non-UIPI window,
    /// then clears tracking state (called on disable, gap=0, or Dock shutdown).
    pub fn restore_plan(
        &mut self,
        windows: &[WindowSnapshot],
        monitors: &HashMap<isize, MonitorSnapshot>,
    ) -> Vec<(isize, Rect)> {
        let mut moves = Vec::new();
        for win in windows {
            let Some(track) = self.tracks.get(&win.hwnd) else { continue };
            if !track.gapped || track.fighting || track.uipi_blocked {
                continue;
            }
            let Some(mon) = monitors.get(&win.monitor) else { continue };
            if let Some(target) = compute_target_rect(mon.work, win.win_rect, win.ext_rect, 0, None, mon.dpi)
                && !rects_close(win.win_rect, target, RECT_TOLERANCE_PX)
            {
                moves.push((win.hwnd, target));
            }
        }
        self.tracks.clear();
        moves
    }
}

// ---------------------------------------------------------------- Win32 watcher

const WS_CHILD: u32 = 0x4000_0000;
const WS_MAXIMIZE: u32 = 0x0100_0000;
const TIMER_COALESCE: usize = 1;
const WM_APP_UPDATE: u32 = 0x8000 + 1;
const WM_APP_STOP: u32 = 0x8000 + 2;
const SPI_SETWORKAREA: usize = 0x002F;

struct ThreadState {
    hwnd: HWND,
    cfg: GapConfig,
    shared_cfg: Arc<Mutex<GapConfig>>,
    zoomed: super::zoomwatch::ZoomSet,
    controller: GapController,
    started: Instant,
    timer_armed: bool,
}

impl ThreadState {
    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    fn arm_coalesce(&mut self) {
        if !self.timer_armed && !self.hwnd.is_invalid() {
            use windows::Win32::UI::WindowsAndMessaging::SetTimer;
            self.timer_armed = true;
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_COALESCE, COALESCE_MS, None);
            }
        }
    }

    fn cancel_coalesce(&mut self) {
        if self.timer_armed && !self.hwnd.is_invalid() {
            use windows::Win32::UI::WindowsAndMessaging::KillTimer;
            self.timer_armed = false;
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_COALESCE);
            }
        }
    }

    fn run_apply_pass(&mut self) {
        if !self.cfg.enabled || self.cfg.gap_logical == 0 {
            return;
        }
        // Never touch windows while an exclusive D3D / mode-changed fullscreen game is active (#7245).
        if super::fullscreen::exclusive_full_screen() {
            return;
        }
        let monitors = snapshot_monitors();
        // Skip monitors where a borderless fullscreen game or video is active, while still
        // applying gaps to maximized windows on other monitors (#7245).
        let fullscreen_monitors: HashSet<isize> = monitors
            .values()
            .filter(|m| super::fullscreen::on_monitor(m.monitor))
            .map(|m| m.handle)
            .collect();
        let windows = snapshot_ordinary_maximized(&monitors);
        let alive: HashSet<isize> = windows.iter().map(|w| w.hwnd).collect();
        self.controller.prune_except(&alive);
        let now = self.now_ms();
        for win in &windows {
            if fullscreen_monitors.contains(&win.monitor) {
                continue;
            }
            let Some(mon) = monitors.get(&win.monitor) else { continue };
            if let MoveAction::Move(target) = self.controller.evaluate(win, mon, &self.cfg, now) {
                if !apply_window_rect(win.hwnd, target) {
                    self.controller.on_uipi_denied(win.hwnd);
                }
            }
        }
    }

    fn run_restore_pass(&mut self) {
        self.cancel_coalesce();
        if self.controller.tracked_len() == 0 {
            return;
        }
        let monitors = snapshot_monitors();
        let windows = snapshot_ordinary_maximized(&monitors);
        let moves = self.controller.restore_plan(&windows, &monitors);
        for (hwnd, target) in moves {
            let _ = apply_window_rect(hwnd, target);
        }
    }
}

thread_local! {
    static STATE: RefCell<Option<ThreadState>> = const { RefCell::new(None) };
}

/// Applies `target` to `hwnd` without blocking, without changing Z-order, and without activating it.
/// Returns `false` if Win32 rejects the call (e.g. UIPI `ERROR_ACCESS_DENIED` on an elevated window).
fn apply_window_rect(hwnd: isize, target: Rect) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOZORDER, SetWindowPos,
    };
    let h = HWND(hwnd as *mut c_void);
    // SAFETY: `SetWindowPos` with `SWP_ASYNCWINDOWPOS` posts the move to the target window's thread
    // without blocking our thread; an invalid or elevated window simply returns Err.
    unsafe {
        SetWindowPos(
            h,
            None,
            target.left,
            target.top,
            target.width(),
            target.height(),
            SWP_ASYNCWINDOWPOS | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE,
        )
        .is_ok()
    }
}

/// Enumerates all active monitors with their physical work area, full rect, DPI, and primary flag.
fn snapshot_monitors() -> HashMap<isize, MonitorSnapshot> {
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
    };
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
    use windows::core::BOOL;

    unsafe extern "system" fn each(hmon: HMONITOR, _hdc: HDC, _rc: *mut RECT, lparam: LPARAM) -> BOOL {
        let out = unsafe { &mut *(lparam.0 as *mut HashMap<isize, MonitorSnapshot>) };
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if unsafe { GetMonitorInfoW(hmon, &mut mi) }.as_bool() {
            let (mut dx, mut dy) = (96u32, 96u32);
            let dpi = if unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) }.is_ok() && dx > 0 {
                dx
            } else {
                96
            };
            let handle = hmon.0 as isize;
            out.insert(
                handle,
                MonitorSnapshot {
                    handle,
                    work: Rect::new(mi.rcWork.left, mi.rcWork.top, mi.rcWork.right, mi.rcWork.bottom),
                    monitor: Rect::new(mi.rcMonitor.left, mi.rcMonitor.top, mi.rcMonitor.right, mi.rcMonitor.bottom),
                    dpi,
                    is_primary: (mi.dwFlags & MONITORINFOF_PRIMARY) != 0,
                },
            );
        }
        BOOL(1)
    }

    let mut out = HashMap::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut out as *mut HashMap<isize, MonitorSnapshot> as isize));
    }
    out
}

/// Enumerates visible, non-minimized, non-cloaked, ordinary maximized top-level windows, skipping
/// fullscreen apps, immersive UWP fullscreen bands, capture overlays, shell/desktop, tool windows,
/// and our own process (#7245).
fn snapshot_ordinary_maximized(monitors: &HashMap<isize, MonitorSnapshot>) -> Vec<WindowSnapshot> {
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromWindow};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetWindow, GetWindowLongPtrW,
        GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible, WS_EX_LAYERED,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
    };
    use windows::core::BOOL;

    struct Walk<'a> {
        own_pid: u32,
        monitors: &'a HashMap<isize, MonitorSnapshot>,
        out: Vec<WindowSnapshot>,
    }

    unsafe extern "system" fn each(h: HWND, lparam: LPARAM) -> BOOL {
        let walk = unsafe { &mut *(lparam.0 as *mut Walk<'_>) };
        unsafe {
            let style = GetWindowLongPtrW(h, GWL_STYLE) as u32;
            if (style & WS_CHILD) != 0 || (style & WS_MAXIMIZE) == 0 {
                return BOOL(1);
            }
            if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
                return BOOL(1);
            }
            let owned = GetWindow(h, GW_OWNER).is_ok_and(|o| !o.0.is_null());
            if !super::fullscreen::is_ordinary_maximized(style, owned) {
                return BOOL(1);
            }
            let ex_style = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            if (ex_style & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0)) != 0 {
                return BOOL(1);
            }
            if (ex_style & WS_EX_LAYERED.0) != 0 && (ex_style & WS_EX_TRANSPARENT.0) != 0 {
                return BOOL(1);
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid == 0 || pid == walk.own_pid {
                return BOOL(1);
            }
            let mut cloaked = 0u32;
            if DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4).is_ok() && cloaked != 0 {
                return BOOL(1);
            }
            // Skip immersive full-screen Store (UWP) apps.
            if super::fullscreen::window_band(h).is_some_and(super::fullscreen::is_immersive_app_band) {
                return BOOL(1);
            }
            let mut class = [0u16; 128];
            let n = GetClassNameW(h, &mut class);
            let class = String::from_utf16_lossy(&class[..n.max(0) as usize]);
            if super::fullscreen::is_shell_class(&class)
                || crate::desktop::cover::is_cover(h.0 as isize)
                || crate::desktop::cover::is_marked_cover(h.0 as isize)
            {
                return BOOL(1);
            }
            if super::fullscreen::is_capture_overlay(h.0 as isize) {
                return BOOL(1);
            }
            let mon_handle = MonitorFromWindow(h, MONITOR_DEFAULTTONULL).0 as isize;
            let Some(mon) = walk.monitors.get(&mon_handle) else {
                return BOOL(1);
            };
            let mut r = RECT::default();
            if GetWindowRect(h, &mut r).is_err() {
                return BOOL(1);
            }
            let win_rect = Rect::new(r.left, r.top, r.right, r.bottom);
            // Skip UWP fullscreen frames that keep WS_MAXIMIZE | WS_THICKFRAME in ZBID_DESKTOP (#7245).
            if class.eq_ignore_ascii_case(super::fullscreen::UWP_FRAME_CLASS)
                && win_rect == mon.monitor
                && mon.work != mon.monitor
            {
                return BOOL(1);
            }
            let mut ext = RECT::default();
            let ext_rect = if DwmGetWindowAttribute(
                h,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut ext as *mut RECT as *mut _,
                size_of::<RECT>() as u32,
            )
            .is_ok()
            {
                Rect::new(ext.left, ext.top, ext.right, ext.bottom)
            } else {
                win_rect
            };
            walk.out.push(WindowSnapshot {
                hwnd: h.0 as isize,
                monitor: mon_handle,
                win_rect,
                ext_rect,
            });
        }
        BOOL(1)
    }

    let mut walk = Walk {
        own_pid: std::process::id(),
        monitors,
        out: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut walk as *mut Walk<'_> as isize));
    }
    walk.out
}

/// Top-level windows that currently have `WS_MAXIMIZE` set (for seeding `ZoomSet`).
fn seed_maximized_windows() -> Vec<(isize, isize)> {
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromWindow};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GWL_STYLE, GetWindowLongPtrW};
    use windows::core::BOOL;

    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        let out = unsafe { &mut *(l.0 as *mut Vec<(isize, isize)>) };
        let style = unsafe { GetWindowLongPtrW(h, GWL_STYLE) } as u32;
        if (style & WS_CHILD) == 0 && (style & WS_MAXIMIZE) != 0 {
            out.push((h.0 as isize, unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONULL) }.0 as isize));
        }
        BOOL(1)
    }

    let mut out = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut out as *mut Vec<(isize, isize)> as isize));
    }
    out
}

unsafe extern "system" fn on_win_event(
    _hook: windows::Win32::UI::Accessibility::HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromWindow};
    use windows::Win32::UI::WindowsAndMessaging::{
        EVENT_OBJECT_DESTROY, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW,
        EVENT_SYSTEM_MOVESIZEEND, GWL_STYLE, GetWindowLongPtrW,
    };

    if id_object != 0 || id_child != 0 || hwnd.is_invalid() {
        return;
    }

    STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(st) = guard.as_mut() else { return };
        let h = hwnd.0 as isize;
        match event {
            EVENT_OBJECT_DESTROY => {
                st.zoomed.destroyed(h);
                st.controller.on_destroyed(h);
            }
            EVENT_OBJECT_LOCATIONCHANGE => {
                let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
                if (style & WS_CHILD) != 0 {
                    return;
                }
                let maximized = (style & WS_MAXIMIZE) != 0;
                let monitor = if maximized {
                    unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL) }.0 as isize
                } else {
                    0
                };
                let changed = st.zoomed.moved(h, maximized, monitor);
                if !maximized {
                    if changed {
                        st.controller.on_unmaximized(h);
                    }
                    return;
                }
                if st.cfg.enabled && st.cfg.gap_logical > 0 && (changed || st.controller.should_recheck_maximized(h)) {
                    st.arm_coalesce();
                }
            }
            EVENT_SYSTEM_MOVESIZEEND | EVENT_OBJECT_SHOW => {
                let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
                if (style & WS_CHILD) != 0 {
                    return;
                }
                let maximized = (style & WS_MAXIMIZE) != 0;
                let monitor = if maximized {
                    unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL) }.0 as isize
                } else {
                    0
                };
                let changed = st.zoomed.moved(h, maximized, monitor);
                if !maximized {
                    if changed {
                        st.controller.on_unmaximized(h);
                    }
                    return;
                }
                if st.cfg.enabled && st.cfg.gap_logical > 0 && st.controller.should_recheck_maximized(h) {
                    st.arm_coalesce();
                }
            }
            _ => {}
        }
    });
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{
        DefWindowProcW, DestroyWindow, PostQuitMessage, WM_DISPLAYCHANGE, WM_SETTINGCHANGE, WM_TIMER,
    };

    match msg {
        WM_TIMER if wp.0 == TIMER_COALESCE => {
            STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    st.cancel_coalesce();
                    st.run_apply_pass();
                }
            });
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut()
                    && st.cfg.enabled
                    && st.cfg.gap_logical > 0
                {
                    st.arm_coalesce();
                }
            });
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            let work_or_metrics = wp.0 == SPI_SETWORKAREA
                || (wp.0 == 0 && lp.0 != 0 && {
                    let name = unsafe { windows::core::PCWSTR(lp.0 as *const u16).to_string() }.unwrap_or_default();
                    matches!(name.as_str(), "TraySettings" | "WindowMetrics")
                });
            if work_or_metrics {
                STATE.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut()
                        && st.cfg.enabled
                        && st.cfg.gap_logical > 0
                    {
                        st.arm_coalesce();
                    }
                });
            }
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        WM_APP_UPDATE => {
            STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    let new_cfg = *st.shared_cfg.lock().unwrap_or_else(|e| e.into_inner());
                    st.cfg = new_cfg;
                    if !new_cfg.enabled || new_cfg.gap_logical == 0 {
                        st.run_restore_pass();
                    } else {
                        st.cancel_coalesce();
                        st.run_apply_pass();
                    }
                }
            });
            LRESULT(0)
        }
        WM_APP_STOP => {
            STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    st.run_restore_pass();
                }
            });
            unsafe {
                let _ = DestroyWindow(hwnd);
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// Shared handle between the Dock host and the watcher thread.
struct Shared {
    hwnd: AtomicIsize,
    stop: AtomicBool,
    cfg: Arc<Mutex<GapConfig>>,
}

impl Shared {
    fn post(&self, msg: u32) {
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
        let h = self.hwnd.load(Ordering::SeqCst);
        if h != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(h as *mut c_void)), msg, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Background watcher that applies screen edge gaps to ordinary maximized windows while the Dock
/// runs, and restores them to full `rcWork` on disable or shutdown (#7245).
pub struct MaxGapsWatch {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl MaxGapsWatch {
    /// Starts the per-monitor DPI-aware watcher thread and returns immediately (never blocks UI thread).
    pub fn start(cfg: GapConfig) -> anyhow::Result<Self> {
        let shared = Arc::new(Shared {
            hwnd: AtomicIsize::new(0),
            stop: AtomicBool::new(false),
            cfg: Arc::new(Mutex::new(cfg)),
        });
        let bg = shared.clone();
        let thread = std::thread::Builder::new()
            .name("rf-maxgaps".into())
            .spawn(move || run_thread(bg, cfg))?;
        Ok(Self { shared, thread: Some(thread) })
    }

    /// Updates the active configuration (non-blocking). Turning gaps off or setting gap to 0
    /// restores currently gapped maximized windows back to full `rcWork`.
    pub fn update(&self, cfg: GapConfig) {
        *self.shared.cfg.lock().unwrap_or_else(|e| e.into_inner()) = cfg;
        self.shared.post(WM_APP_UPDATE);
    }

    /// Signals the watcher to restore maximized windows, unhook `SetWinEventHook`, and exit.
    /// Waits briefly for the thread so restore moves are queued before process exit.
    pub fn stop(mut self) {
        self.signal_stop();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }

    fn signal_stop(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.post(WM_APP_STOP);
    }
}

impl Drop for MaxGapsWatch {
    fn drop(&mut self) {
        self.signal_stop();
    }
}

fn run_thread(shared: Arc<Shared>, initial_cfg: GapConfig) {
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent};
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DispatchMessageW, EVENT_OBJECT_DESTROY, EVENT_OBJECT_LOCATIONCHANGE,
        EVENT_OBJECT_SHOW, EVENT_SYSTEM_MOVESIZEEND, GetMessageW, MSG, RegisterClassW,
        TranslateMessage, WINDOW_EX_STYLE, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
        WNDCLASSW, WS_OVERLAPPED,
    };
    use windows::core::w;

    unsafe {
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    // Hidden top-level window (not HWND_MESSAGE) so we receive WM_DISPLAYCHANGE and WM_SETTINGCHANGE (#7245).
    let class_name = w!("RustyFilesMaxGapsWatcher");
    let hinstance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance.into(),
        lpszClassName: class_name,
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&wc);
    }
    let hwnd = match unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            w!(""),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
    } {
        Ok(h) if !h.is_invalid() => h,
        _ => {
            log::warn!("dock: maxgaps watcher could not create its message window");
            return;
        }
    };

    let mut zoomed = super::zoomwatch::ZoomSet::default();
    zoomed.seed(seed_maximized_windows());

    STATE.with(|cell| {
        *cell.borrow_mut() = Some(ThreadState {
            hwnd,
            cfg: initial_cfg,
            shared_cfg: shared.cfg.clone(),
            zoomed,
            controller: GapController::new(),
            started: Instant::now(),
            timer_armed: false,
        });
    });

    let events = [
        EVENT_OBJECT_LOCATIONCHANGE,
        EVENT_SYSTEM_MOVESIZEEND,
        EVENT_OBJECT_SHOW,
        EVENT_OBJECT_DESTROY,
    ];
    let hooks: Vec<_> = events
        .iter()
        .map(|&ev| unsafe {
            SetWinEventHook(
                ev,
                ev,
                None,
                Some(on_win_event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        })
        .collect();
    if hooks.iter().any(|h| h.is_invalid()) {
        log::warn!("dock: maxgaps could not install all window event hooks");
    }

    // Publish HWND after hooks and state are ready.
    shared.hwnd.store(hwnd.0 as isize, Ordering::SeqCst);

    // Honour an early stop or config update that raced with thread startup.
    if shared.stop.load(Ordering::SeqCst) {
        shared.post(WM_APP_STOP);
    } else {
        shared.post(WM_APP_UPDATE);
    }

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        for hook in hooks {
            if !hook.is_invalid() {
                let _ = UnhookWinEvent(hook);
            }
        }
    }

    shared.hwnd.store(0, Ordering::SeqCst);
    STATE.with(|cell| {
        *cell.borrow_mut() = None;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn mon(handle: isize, work: Rect, dpi: u32, is_primary: bool) -> MonitorSnapshot {
        MonitorSnapshot {
            handle,
            work,
            monitor: Rect::new(work.left, work.top, work.right, work.bottom + 60),
            dpi,
            is_primary,
        }
    }

    fn cfg(gap_logical: u8, dock_edge: DockEdge, dock_all_monitors: bool) -> GapConfig {
        GapConfig { enabled: true, gap_logical, dock_edge, dock_all_monitors }
    }

    // ---- non-dock-edge inset math, DPI scaling, and DWM overhang

    #[test]
    fn non_dock_edges_get_gap_for_all_four_dock_positions() {
        let work = Rect::new(0, 0, 1920, 1020);
        // No DWM overhang (win_rect == ext_rect)
        let r = work;
        assert_eq!(
            compute_target_rect(work, r, r, 10, Some(DockEdge::Bottom), 96),
            Some(Rect::new(10, 10, 1910, 1020)),
            "bottom dock leaves bottom edge flush with rcWork"
        );
        assert_eq!(
            compute_target_rect(work, r, r, 10, Some(DockEdge::Top), 96),
            Some(Rect::new(10, 0, 1910, 1010)),
            "top dock leaves top edge flush with rcWork"
        );
        assert_eq!(
            compute_target_rect(work, r, r, 10, Some(DockEdge::Left), 96),
            Some(Rect::new(0, 10, 1910, 1010)),
            "left dock leaves left edge flush with rcWork"
        );
        assert_eq!(
            compute_target_rect(work, r, r, 10, Some(DockEdge::Right), 96),
            Some(Rect::new(10, 10, 1920, 1010)),
            "right dock leaves right edge flush with rcWork"
        );
        assert_eq!(
            compute_target_rect(work, r, r, 10, None, 96),
            Some(Rect::new(10, 10, 1910, 1010)),
            "monitor without a dock insets all four edges"
        );
    }

    #[test]
    fn secondary_monitor_has_no_dock_edge_when_dock_all_monitors_is_off() {
        let c_single = cfg(8, DockEdge::Bottom, false);
        assert_eq!(dock_edge_for_monitor(&c_single, true), Some(DockEdge::Bottom));
        assert_eq!(dock_edge_for_monitor(&c_single, false), None);

        let c_all = cfg(8, DockEdge::Left, true);
        assert_eq!(dock_edge_for_monitor(&c_all, true), Some(DockEdge::Left));
        assert_eq!(dock_edge_for_monitor(&c_all, false), Some(DockEdge::Left));
    }

    #[test]
    fn logical_gap_scales_by_monitor_dpi_and_clamps_to_32() {
        assert_eq!(scale_gap_px(0, 96), 0);
        assert_eq!(scale_gap_px(8, 96), 8);   // 100%
        assert_eq!(scale_gap_px(8, 120), 10); // 125%
        assert_eq!(scale_gap_px(8, 144), 12); // 150%
        assert_eq!(scale_gap_px(8, 192), 16); // 200%
        assert_eq!(scale_gap_px(8, 0), 8, "0 dpi falls back to 96");
        // Clamping above 32 logical px
        assert_eq!(scale_gap_px(32, 96), 32);
        assert_eq!(scale_gap_px(64, 96), 32);
        assert_eq!(scale_gap_px(255, 192), 64);
    }

    #[test]
    fn dwm_invisible_frame_overhang_is_compensated_so_visible_frame_hits_gap() {
        let work = Rect::new(0, 0, 1920, 1020);
        // Standard Win11 maximized window has 8 px invisible resize border on all 4 sides.
        let win_rect = Rect::new(-8, -8, 1928, 1028);
        let ext_rect = Rect::new(0, 0, 1920, 1020);
        let target = compute_target_rect(work, win_rect, ext_rect, 12, Some(DockEdge::Bottom), 96).unwrap();
        // Outer rect must sit 8 px outside the desired visible rect [12, 12, 1908, 1020].
        assert_eq!(target, Rect::new(4, 4, 1916, 1028));
        // Visible frame after SetWindowPos(target) has the same 8 px overhang -> [12, 12, 1908, 1020].
        let resulting_visible = Rect::new(target.left + 8, target.top + 8, target.right - 8, target.bottom - 8);
        assert_eq!(resulting_visible, Rect::new(12, 12, 1908, 1020));

        // Restoring to gap=0 returns the exact original maximized outer rect [-8, -8, 1928, 1028].
        let restored = compute_target_rect(work, target, resulting_visible, 0, None, 96).unwrap();
        assert_eq!(restored, win_rect);
    }

    // ---- fight-cap & custom-chrome snap-back simulation (Chrome / Discord / Office)

    #[test]
    fn custom_chrome_snap_back_trips_fight_cap_with_bounded_attempts_and_zero_oscillation() {
        let mut ctrl = GapController::new();
        let m = mon(1, Rect::new(0, 0, 1920, 1020), 96, true);
        let c = cfg(12, DockEdge::Bottom, true);
        let snapped_back = WindowSnapshot {
            hwnd: 0x1001,
            monitor: 1,
            win_rect: Rect::new(-8, -8, 1928, 1028),
            ext_rect: Rect::new(0, 0, 1920, 1020),
        };
        let expected_target = Rect::new(4, 4, 1916, 1028);

        let mut moves = 0usize;
        // Simulate 20 events over 1 second where the app's WM_WINDOWPOSCHANGING always snaps back to rcWork.
        for step in 0..20u64 {
            let t = step * 50;
            match ctrl.evaluate(&snapped_back, &m, &c, t) {
                MoveAction::Move(r) => {
                    assert_eq!(r, expected_target);
                    moves += 1;
                }
                MoveAction::None => {}
            }
        }
        assert_eq!(moves, usize::from(MAX_FIGHT_ATTEMPTS), "must stop after exactly MAX_FIGHT_ATTEMPTS");
        assert!(ctrl.is_fighting(0x1001), "window must be parked in fighting state");
        assert!(!ctrl.should_recheck_maximized(0x1001), "hook must stop arming checks for a fighting window");

        // Even much later while still maximized on the same monitor, it must stay parked with zero oscillation.
        assert_eq!(ctrl.evaluate(&snapped_back, &m, &c, 60_000), MoveAction::None);
    }

    #[test]
    fn app_that_accepts_briefly_then_snaps_back_still_trips_fight_cap() {
        let mut ctrl = GapController::new();
        let m = mon(1, Rect::new(0, 0, 1920, 1020), 96, true);
        let c = cfg(10, DockEdge::Bottom, true);
        let at_work = WindowSnapshot {
            hwnd: 0x2002,
            monitor: 1,
            win_rect: Rect::new(0, 0, 1920, 1020),
            ext_rect: Rect::new(0, 0, 1920, 1020),
        };
        let at_target = WindowSnapshot {
            hwnd: 0x2002,
            monitor: 1,
            win_rect: Rect::new(10, 10, 1910, 1020),
            ext_rect: Rect::new(10, 10, 1910, 1020),
        };

        let mut moves = 0usize;
        for cycle in 0..10u64 {
            let base = cycle * 80;
            // App starts at rcWork -> we move it
            if matches!(ctrl.evaluate(&at_work, &m, &c, base), MoveAction::Move(_)) {
                moves += 1;
            }
            // App briefly reports target 20 ms later -> no move, but attempt count must NOT reset yet
            assert_eq!(ctrl.evaluate(&at_target, &m, &c, base + 20), MoveAction::None);
            // 60 ms later it snaps back to rcWork
        }
        assert_eq!(moves, usize::from(MAX_FIGHT_ATTEMPTS));
        assert!(ctrl.is_fighting(0x2002));
    }

    // ---- rapid maximize -> restore -> maximize stress tests

    #[test]
    fn rapid_maximize_restore_maximize_cycles_stay_clean_and_never_trip_fight_cap() {
        let mut ctrl = GapController::new();
        let m = mon(1, Rect::new(0, 0, 2560, 1380), 144, true); // 150% DPI -> 8 logical = 12 px
        let c = cfg(8, DockEdge::Bottom, true);
        let at_work = WindowSnapshot {
            hwnd: 0x3003,
            monitor: 1,
            win_rect: Rect::new(-12, -12, 2572, 1392),
            ext_rect: Rect::new(0, 0, 2560, 1380),
        };
        let expected_target = Rect::new(0, 0, 2560, 1392);
        let at_target = WindowSnapshot {
            hwnd: 0x3003,
            monitor: 1,
            win_rect: expected_target,
            ext_rect: Rect::new(12, 12, 2548, 1380),
        };

        for cycle in 0..30u64 {
            let t = cycle * 40;
            // Maximize
            assert_eq!(
                ctrl.evaluate(&at_work, &m, &c, t),
                MoveAction::Move(expected_target),
                "cycle {cycle} must apply gap"
            );
            // Settle at target
            assert_eq!(ctrl.evaluate(&at_target, &m, &c, t + 10), MoveAction::None);
            // Restore clears tracking
            ctrl.on_unmaximized(0x3003);
            assert_eq!(ctrl.tracked_len(), 0, "restore must leave no stale state");
        }
        assert!(!ctrl.is_fighting(0x3003));
    }

    #[test]
    fn fighting_window_clears_state_on_restore_and_monitor_move() {
        let mut ctrl = GapController::new();
        let m1 = mon(1, Rect::new(0, 0, 1920, 1020), 96, true);
        let m2 = mon(2, Rect::new(1920, 0, 3840, 1080), 96, false);
        let c = cfg(10, DockEdge::Bottom, false);
        let win_m1 = WindowSnapshot {
            hwnd: 0x4004,
            monitor: 1,
            win_rect: Rect::new(0, 0, 1920, 1020),
            ext_rect: Rect::new(0, 0, 1920, 1020),
        };

        // Trip fight-cap on monitor 1
        for i in 0..5u64 {
            let _ = ctrl.evaluate(&win_m1, &m1, &c, i * 40);
        }
        assert!(ctrl.is_fighting(0x4004));

        // Moving maximized window to monitor 2 resets fight-cap and applies all-4-edges gap (no dock on m2)
        let win_m2 = WindowSnapshot {
            hwnd: 0x4004,
            monitor: 2,
            win_rect: Rect::new(1920, 0, 3840, 1080),
            ext_rect: Rect::new(1920, 0, 3840, 1080),
        };
        assert_eq!(
            ctrl.evaluate(&win_m2, &m2, &c, 300),
            MoveAction::Move(Rect::new(1930, 10, 3830, 1070))
        );
        assert!(!ctrl.is_fighting(0x4004));

        // Trip fight-cap again on monitor 2, then restore -> next maximize starts fresh
        for i in 0..5u64 {
            let _ = ctrl.evaluate(&win_m2, &m2, &c, 350 + i * 40);
        }
        assert!(ctrl.is_fighting(0x4004));
        ctrl.on_unmaximized(0x4004);
        assert!(!ctrl.is_fighting(0x4004));
        assert_eq!(
            ctrl.evaluate(&win_m1, &m1, &c, 700),
            MoveAction::Move(Rect::new(10, 10, 1910, 1020))
        );
    }

    #[test]
    fn elevated_uipi_denied_window_is_skipped_without_retrying() {
        let mut ctrl = GapController::new();
        let m = mon(1, Rect::new(0, 0, 1920, 1020), 96, true);
        let c = cfg(8, DockEdge::Bottom, true);
        let win = WindowSnapshot {
            hwnd: 0x5005,
            monitor: 1,
            win_rect: Rect::new(0, 0, 1920, 1020),
            ext_rect: Rect::new(0, 0, 1920, 1020),
        };
        assert!(matches!(ctrl.evaluate(&win, &m, &c, 0), MoveAction::Move(_)));
        ctrl.on_uipi_denied(0x5005);
        assert!(ctrl.is_uipi_blocked(0x5005));
        assert_eq!(ctrl.evaluate(&win, &m, &c, 100), MoveAction::None);
        assert_eq!(ctrl.evaluate(&win, &m, &c, 5000), MoveAction::None);
    }

    #[test]
    fn restore_plan_refits_gapped_windows_to_full_rcwork_and_skips_fighting_or_uipi() {
        let mut ctrl = GapController::new();
        let m = mon(1, Rect::new(0, 0, 1920, 1020), 96, true);
        let mut monitors = HashMap::new();
        monitors.insert(1, m);
        let c = cfg(12, DockEdge::Bottom, true);

        let w_ok = WindowSnapshot {
            hwnd: 1,
            monitor: 1,
            win_rect: Rect::new(-8, -8, 1928, 1028),
            ext_rect: Rect::new(0, 0, 1920, 1020),
        };
        let target = match ctrl.evaluate(&w_ok, &m, &c, 0) {
            MoveAction::Move(r) => r,
            MoveAction::None => panic!("expected move"),
        };
        let w_ok_gapped = WindowSnapshot {
            hwnd: 1,
            monitor: 1,
            win_rect: target,
            ext_rect: Rect::new(12, 12, 1908, 1020),
        };

        let w_uipi = WindowSnapshot {
            hwnd: 2,
            monitor: 1,
            win_rect: Rect::new(0, 0, 1920, 1020),
            ext_rect: Rect::new(0, 0, 1920, 1020),
        };
        let _ = ctrl.evaluate(&w_uipi, &m, &c, 0);
        ctrl.on_uipi_denied(2);

        let plan = ctrl.restore_plan(&[w_ok_gapped, w_uipi], &monitors);
        assert_eq!(plan, vec![(1, Rect::new(-8, -8, 1928, 1028))]);
        assert_eq!(ctrl.tracked_len(), 0);
    }

    #[test]
    fn live_gap_size_and_dock_edge_changes_refit_without_tripping_fight_cap() {
        let mut ctrl = GapController::new();
        let m = mon(1, Rect::new(0, 0, 1920, 1020), 96, true);
        let mut win = WindowSnapshot {
            hwnd: 0x6006,
            monitor: 1,
            win_rect: Rect::new(0, 0, 1920, 1020),
            ext_rect: Rect::new(0, 0, 1920, 1020),
        };
        let steps = [
            (4, DockEdge::Bottom, Rect::new(4, 4, 1916, 1020)),
            (8, DockEdge::Bottom, Rect::new(8, 8, 1912, 1020)),
            (16, DockEdge::Bottom, Rect::new(16, 16, 1904, 1020)),
            (32, DockEdge::Bottom, Rect::new(32, 32, 1888, 1020)),
            (12, DockEdge::Left, Rect::new(0, 12, 1908, 1008)),
            (12, DockEdge::Top, Rect::new(12, 0, 1908, 1008)),
            (12, DockEdge::Right, Rect::new(12, 12, 1920, 1008)),
        ];
        for (i, &(gap, edge, expected)) in steps.iter().enumerate() {
            let t = (i as u64) * 50;
            let c = cfg(gap, edge, true);
            assert_eq!(ctrl.evaluate(&win, &m, &c, t), MoveAction::Move(expected), "step {i} must refit");
            assert!(!ctrl.is_fighting(0x6006), "live config change at step {i} must not trip fight-cap");
            win.win_rect = expected;
            win.ext_rect = expected;
            assert_eq!(ctrl.evaluate(&win, &m, &c, t + 10), MoveAction::None);
        }
    }

    #[test]
    fn watcher_starts_non_blocking_and_stops_cleanly() {
        let t = Instant::now();
        let w = MaxGapsWatch::start(GapConfig::default()).unwrap();
        assert!(t.elapsed() < Duration::from_millis(500), "start must not block UI thread");
        w.stop();
        assert!(t.elapsed() < Duration::from_secs(2), "stop must complete quickly");
    }
}
