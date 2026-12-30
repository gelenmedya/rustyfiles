//! The window both of the dock's icon pop-ups (the app menu and the hover preview) are shown in: a transparent GPUI pop-up made hidden,
//! kept after its first use and shown, moved and hidden by `rf_win::dock::panel::{show_at, hide}`. It is made WHEN FIRST NEEDED (a
//! right click, a pointer that has rested on an icon), never at the dock's start: a hidden window costs memory and a swap chain for
//! nothing until someone asks for it.

use gpui::*;
use rf_win::dock::layout::Rect;

/// Wayland has no XID. A negative, process-local key keeps GPUI windows distinct from both
/// X11 windows and the compositor's positive foreign-toplevel ids (#4875).
pub fn hwnd_of(window: &Window) -> isize {
    let hwnd = crate::look::window::hwnd_of(window);
    #[cfg(target_os = "linux")]
    if hwnd == 0 && super::linux::wayland() {
        return -(window.window_handle().window_id().as_u64() as isize);
    }
    hwnd
}

pub fn show_at(hwnd: isize, rect: Rect, _cx: &mut AsyncApp) {
    #[cfg(target_os = "linux")]
    if hwnd < 0 {
        _cx.update(|cx| super::linux::resize_popup(hwnd, rect, cx));
        return;
    }
    rf_win::dock::panel::show_at(hwnd, rect);
}

pub fn hide(hwnd: isize, _cx: &mut AsyncApp) {
    #[cfg(target_os = "linux")]
    if hwnd < 0 {
        _cx.update(|cx| super::linux::remove_popup(hwnd, cx));
        return;
    }
    rf_win::dock::panel::hide(hwnd);
}

/// An XDG popup needs both its parent island and the position along the
/// island at creation. Other backends can place the popup later (#4875).
pub enum Origin {
    Island(Rect),
    Item(Rect, f32),
}

impl From<Rect> for Origin {
    fn from(glass: Rect) -> Self { Self::Island(glass) }
}

/// Makes a hidden pop-up window of `initial` logical px near the requested origin (device px). `on_close` is
/// what Alt+F4 does in it: the window is never destroyed by the user (a destroyed window is never opened again), only put away.
#[allow(clippy::too_many_arguments)]
pub fn open_hidden<V: Render + 'static>(
    _grab: bool,
    initial: (f32, f32),
    display: Option<DisplayId>,
    origin: impl Into<Origin>,
    scale: f32,
    on_close: fn(&mut App),
    build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
    cx: &mut App,
) -> Option<WindowHandle<V>> {
    let (near, _at) = match origin.into() {
        Origin::Island(glass) => (glass, None),
        Origin::Item(glass, at) => (glass, Some(at)),
    };
    let (x, y, _, _) = super::plan::logical(near, scale);
    #[cfg(target_os = "linux")]
    let (display, kind) = if let Some((target, layer)) = super::linux::shortcut_layer(near, initial, scale, cx) {
        (Some(target), layer)
    } else if super::linux::wayland() {
        (display, super::linux::popup(near, _at, scale, _grab, cx)?)
    } else {
        (display, WindowKind::PopUp)
    };
    #[cfg(not(target_os = "linux"))]
    let kind = WindowKind::PopUp;
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(point(px(x), px(y)), size(px(initial.0), px(initial.1))))),
        display_id: display,
        titlebar: None,
        focus: false,
        show: false,
        kind,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        // GPUI draws a window that is not the active one at 30 frames a second at most unless the pointer moves over it. A panel
        // put away by a click elsewhere, or by another window taking the foreground, is not active any more while its closing
        // motion runs, so that motion ran in a few steps (issue 2119, and a report on 2026-12-13: the notifications panel closed at a
        // low rate, the control centre sometimes). A pop-up draws only while it is shown and something in it moves.
        inactive_frame_interval: None,
        ..Default::default()
    };
    match cx.open_window_sync(opts, move |window, cx| cx.new(|cx| build(window, cx))) {
        Ok(h) => {
            let _ = h.update(cx, |_, window, cx| {
                window.on_window_should_close(cx, move |_, cx| {
                    cx.defer(on_close);
                    false
                });
            });
            Some(h)
        }
        Err(e) => {
            log::error!("dock: cannot make a pop-up window: {e:#}");
            None
        }
    }
}

/// The primary monitor's scale, its work area and the dock's middle glass (device px): what a pop-up above an icon is placed from.
/// `None` before the dock has a layout.
pub fn anchor_basis(cx: &App) -> Option<(f32, Rect, Rect)> {
    let (scale, work) = super::host::monitor_work(cx)?;
    let glass = super::host::popup_glass_rect_on(super::host::active(cx), cx)?;
    Some((scale, work, glass))
}
