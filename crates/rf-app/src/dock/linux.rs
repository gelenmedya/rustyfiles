//! The compositor controls placement and stacking on Wayland. Keep the changing size of each
//! island separate from its fixed anchor, and reserve the edge only once per monitor (#4875).

use gpui::{App, AppContext, Bounds, DisplayId, Pixels, Window, WindowKind, point, px, size};
use gpui::popup::{PopupAnchor as A, PopupGravity as G};
use gpui::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
use rf_win::dock::{Rect, hit, layout::DockEdge};
use super::host::Kind;

pub(super) fn wayland() -> bool {
    rf_win::tasklist::wayland_session()
}

pub(super) fn watch_icons(cx: &mut App) {
    use futures::StreamExt;
    let (tx, mut rx) = futures::channel::mpsc::unbounded();
    let watches = cx.background_executor().spawn(async move {
        rf_win::dock::iconload::watch_icons(move || { let _ = tx.unbounded_send(()); })
    });
    cx.spawn(async move |cx| {
        let _watches = watches.await;
        while rx.next().await.is_some() {
            while rx.try_recv().is_ok() {}
            super::icons::forget_all_shared();
            cx.update(|cx| {
                super::linux_tray::refresh(cx);
                for (_, middle) in super::host::middle_islands(cx) {
                    middle.update(cx, |me, cx| me.theme_changed(cx));
                }
                if let Some(start) = super::panel::view(cx) {
                    start.update(cx, |me, cx| me.theme_changed(cx));
                }
                // A newly installed desktop file can identify an already open window.
                super::task_feed::window_changed_monitor();
            });
        }
    }).detach();
}

// XWayland keeps returning its last pointer position when the pointer moves
// to a native window. Both Wayland backends need enter/leave events instead.
pub(super) fn local_pointer() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

// Wayland has no global pointer. An empty island leaves a narrow input
// region at its outer edge so it can receive the next enter (#4875).
fn reveal_strip(edge: DockEdge, w: f32, h: f32) -> [f32; 4] {
    let (x, y) = (w.min(2.), h.min(2.));
    match edge {
        DockEdge::Top => [0., 0., w, y],
        DockEdge::Bottom => [0., h - y, w, y],
        DockEdge::Left => [0., 0., x, h],
        DockEdge::Right => [w - x, 0., x, h],
    }
}

pub(super) fn hide(window: &Window, edge: DockEdge, reveal: bool) {
    let view = window.viewport_size();
    let [x, y, w, h] = reveal_strip(edge, view.width.into(), view.height.into());
    let strip = [Bounds::new(point(px(x), px(y)), size(px(w), px(h)))];
    window.set_input_region(Some(if reveal { &strip } else { &[] }));
}

// An island can only receive enter events inside its own surface. A thin,
// transparent surface spans the gaps while auto-hide is on. It has no
// keyboard focus, exclusive zone or content to redraw (#4875).
pub(super) struct EdgeStrip {
    pub handle: gpui::AnyWindowHandle,
    pub monitor: rf_win::dock::MonitorInfo,
    pub edge: DockEdge,
}

struct EmptyStrip;

impl gpui::Render for EmptyStrip {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        use gpui::Styled;
        gpui::div().size_full()
    }
}

fn strip_rect(screen: Rect, edge: DockEdge) -> Rect {
    let [x, y, w, h] = reveal_strip(edge, screen.width() as f32, screen.height() as f32);
    Rect::from_xywh(screen.left + x as i32, screen.top + y as i32, w as i32, h as i32)
}

impl EdgeStrip {
    pub fn open(name: Option<&str>, monitor: rf_win::dock::MonitorInfo, edge: DockEdge, cx: &mut App) -> Option<Self> {
        let rect = strip_rect(monitor.rect, edge);
        let scale = monitor.scale();
        let (x, y, w, h) = super::plan::logical(rect, scale);
        let opts = gpui::WindowOptions {
            display_id: if wayland() { Some(display_for(name, cx)?) } else { None },
            window_bounds: Some(gpui::WindowBounds::Windowed(Bounds::new(point(px(x), px(y)), size(px(w), px(h))))),
            window_min_size: Some(size(px(1.), px(1.))),
            titlebar: None,
            focus: false,
            kind: island(Kind::Middle, rect, monitor.rect, edge, scale, false),
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_decorations: Some(gpui::WindowDecorations::Client),
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };
        let handle = cx.open_window_sync(opts, |_, cx| cx.new(|_| EmptyStrip)).ok()?;
        if !wayland() {
            let hwnd = handle.update(cx, |_, window, _| super::popup_win::hwnd_of(window)).ok()?;
            cx.background_spawn(async move {
                let _ = rf_win::dock::island::make_island(hwnd);
                rf_win::dock::island::place(hwnd, rect);
            }).detach();
        }
        Some(Self { monitor, edge, handle: handle.into() })
    }

    pub fn close(self, cx: &mut App) {
        let _ = self.handle.update(cx, |_, w, _| {
            rf_win::dock::island::forget(super::popup_win::hwnd_of(w));
            w.remove_window();
        });
    }
}

// The task list uses another Wayland connection. GPUI's UUID, unlike a
// proxy id, names the same output on both connections and after a replug.
pub(super) fn display_name(display: &dyn gpui::PlatformDisplay) -> String {
    if wayland() && let Ok(id) = display.uuid() {
        return format!("wayland-{}", id.simple());
    }
    format!("display-{}", u64::from(display.id()))
}

pub(super) fn display_for(name: Option<&str>, cx: &App) -> Option<DisplayId> {
    let monitors = rf_win::dock::monitors::displays();
    let outputs = cx.displays().into_iter().map(|d| (display_name(d.as_ref()), d.id()));
    island_display(name, &monitors, outputs)
}

// KWin can place both sets of islands on the same screen without a target. Match the output by name even
// when two screens have the same size and the primary is listed last (#4875).
fn island_display(name: Option<&str>, monitors: &[rf_win::dock::monitors::Display], mut outputs: impl Iterator<Item = (String, DisplayId)>) -> Option<DisplayId> {
    let name = name.or_else(|| monitors.iter().find(|m| m.primary).map(|m| m.name.as_str()))?;
    outputs.find_map(|(n, id)| (n == name).then_some(id))
}

pub(super) fn rect_of(b: Bounds<Pixels>) -> Rect {
    let (x, y) = (f32::from(b.origin.x), f32::from(b.origin.y));
    let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
    Rect::new(x.round() as i32, y.round() as i32, (x + w).round() as i32, (y + h).round() as i32)
}

fn anchor(kind: Kind, edge: DockEdge) -> Anchor {
    let normal = match edge {
        DockEdge::Top => Anchor::TOP,
        DockEdge::Bottom => Anchor::BOTTOM,
        DockEdge::Left => Anchor::LEFT,
        DockEdge::Right => Anchor::RIGHT,
    };
    // A single edge both centres the middle island and allows an exclusive zone even on
    // compositors without layer-shell v5's set_exclusive_edge request.
    normal | match kind {
        Kind::Middle => Anchor::empty(),
        Kind::Left if edge.is_vertical() => Anchor::TOP,
        Kind::Right if edge.is_vertical() => Anchor::BOTTOM,
        Kind::Left => Anchor::LEFT,
        Kind::Right => Anchor::RIGHT,
    }
}

// Layer-shell positions a surface by its anchors. GPUI can resize it but
// cannot move its anchors as icons come and go (#4875). Keep the visible
// rectangles from the layout and extend only the transparent margins.
// The middle must keep its single edge for its exclusive zone.
pub(super) fn layer_windows(placements: &mut rf_win::dock::layout::Placements, screen: Rect, edge: DockEdge) {
    use rf_win::dock::layout::{edge_axes, edge_axes_back};
    let screen = edge_axes(screen, edge);
    for (kind, p) in [(Kind::Left, &mut placements.left), (Kind::Middle, &mut placements.middle), (Kind::Right, &mut placements.right)] {
        if p.window.width() <= 0 || p.window.height() <= 0 { continue; }
        let mut area = edge_axes(p.window, edge);
        area.bottom = screen.bottom;
        match kind {
            Kind::Left => area.left = screen.left,
            Kind::Right => area.right = screen.right,
            Kind::Middle => {
                let gap = (area.left - screen.left).min(screen.right - area.right).max(0);
                area.left = screen.left + gap;
                area.right = screen.right - gap;
            }
        }
        p.window = edge_axes_back(area, edge);
    }
}

fn keyboard(kind: Kind, merged: bool) -> KeyboardInteractivity {
    // A popup needs a focusable parent. Only a separate app strip can
    // leave focus entirely on the window its click toggles (#4875).
    match kind {
        Kind::Middle if !merged => KeyboardInteractivity::None,
        _ => KeyboardInteractivity::OnDemand,
    }
}

pub(super) fn island(kind: Kind, rect: Rect, monitor: Rect, edge: DockEdge, scale: f32, merged: bool) -> WindowKind {
    if !wayland() {
        return WindowKind::Normal;
    }
    WindowKind::LayerShell(LayerShellOptions {
        keyboard_interactivity: keyboard(kind, merged),
        ..layer_at(kind, rect, monitor, edge, scale)
    })
}

fn layer_at(kind: Kind, rect: Rect, monitor: Rect, edge: DockEdge, scale: f32) -> LayerShellOptions {
    let anchor = anchor(kind, edge);
    let gap = |side, margin: i32| px(if anchor.contains(side) { margin as f32 / scale } else { 0. });
    LayerShellOptions {
        namespace: "rustyfiles-dock".into(),
        // The compositor keeps Top panels over ordinary windows but below a
        // full-screen client on that output. Overlay would cover games too.
        layer: Layer::Top,
        anchor,
        // The centre gets the actual band when the settings and monitor layout are ready.
        exclusive_zone: Some(px(-1.)),
        exclusive_edge: None,
        margin: Some((
            gap(Anchor::TOP, rect.top - monitor.top), gap(Anchor::RIGHT, monitor.right - rect.right),
            gap(Anchor::BOTTOM, monitor.bottom - rect.bottom), gap(Anchor::LEFT, rect.left - monitor.left),
        )),
        keyboard_interactivity: KeyboardInteractivity::None,
    }
}

/// Leave the empty area above the app icons available to the window behind the Dock.
pub(super) fn input_region(window: &Window, parts: &[hit::Part], scale: f32, (dx, dy): (f32, f32)) {
    let regions: Vec<_> = parts.iter().map(|p| {
        let r = match p { hit::Part::Round(round) => round.rect, hit::Part::Rect(r) => *r };
        let (x, y, w, h) = super::plan::logical(r, scale);
        Bounds::new(point(px(x + dx), px(y + dy)), size(px(w), px(h)))
    }).collect();
    window.set_input_region(Some(&regions));
}

fn popup_placement(edge: DockEdge, kind: Kind) -> (A, G, f32, f32) {
    match (edge, kind) {
        (DockEdge::Bottom, Kind::Left) => (A::TopLeft, G::TopRight, 0., -6.),
        (DockEdge::Bottom, Kind::Right) => (A::TopRight, G::TopLeft, 0., -6.),
        (DockEdge::Bottom, Kind::Middle) => (A::Top, G::Top, 0., -6.),
        (DockEdge::Top, Kind::Left) => (A::BottomLeft, G::BottomRight, 0., 6.),
        (DockEdge::Top, Kind::Right) => (A::BottomRight, G::BottomLeft, 0., 6.),
        (DockEdge::Top, Kind::Middle) => (A::Bottom, G::Bottom, 0., 6.),
        (DockEdge::Right, Kind::Left) => (A::TopLeft, G::BottomLeft, -6., 0.),
        (DockEdge::Right, Kind::Right) => (A::BottomLeft, G::TopLeft, -6., 0.),
        (DockEdge::Right, Kind::Middle) => (A::Left, G::Left, -6., 0.),
        (DockEdge::Left, Kind::Left) => (A::TopRight, G::BottomRight, 6., 0.),
        (DockEdge::Left, Kind::Right) => (A::BottomRight, G::TopRight, 6., 0.),
        (DockEdge::Left, Kind::Middle) => (A::Right, G::Right, 6., 0.),
    }
}

fn popup_at(edge: DockEdge, kind: Kind, near: Rect, at: Option<f32>, scale: f32) -> (A, G, f32, f32) {
    let Some(at) = at else { return popup_placement(edge, kind) };
    // The click can lie in the gap beside the glass on a continuous
    // bar. Keep the anchor rectangle inside the parent and offset the
    // popup along the edge. The compositor slides it back at a corner.
    let (anchor, gravity, dx, dy) = popup_placement(edge, Kind::Middle);
    if edge.is_vertical() {
        let centre = near.top as f32 + near.height() as f32 * 0.5;
        (anchor, gravity, dx, (at - centre) / scale)
    } else {
        let centre = near.left as f32 + near.width() as f32 * 0.5;
        (anchor, gravity, (at - centre) / scale, dy)
    }
}

// Native Wayland has no global pointer. Follow the focused window in
// the cached task list, keeping the last dock for an empty workspace.
pub(super) fn shortcut_monitor(cx: &App) -> super::host::MonId {
    use super::host;
    if !wayland() {
        return host::monitor_at_pointer(cx);
    }
    let focused = rf_win::dock::monitors::monitor_of_window(rf_win::dock::foreground_root());
    let docks = host::dock_monitors(cx).into_iter().map(|(id, m)| (id, m.handle));
    shortcut_target(focused, host::active(cx), docks)
}

fn shortcut_target(focused: Option<isize>, last: super::host::MonId, mut docks: impl Iterator<Item = (super::host::MonId, isize)>) -> super::host::MonId {
    docks.find(|(_, handle)| Some(*handle) == focused).map_or(last, |(id, _)| id)
}

// A desktop shortcut gives us no press serial for a popup grab. Let the
// panel itself take focus, on the same layer as the dock (#4875).
struct ShortcutPanel {
    outside: Vec<gpui::AnyWindowHandle>,
    display: DisplayId,
    screen: Rect,
    window: Option<gpui::WindowId>,
    closing: bool,
}

impl gpui::Global for ShortcutPanel {}

struct Outside;

impl gpui::Render for Outside {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        use gpui::{InteractiveElement, Styled};
        gpui::div().size_full().capture_any_mouse_down(|_, _, cx| {
            super::panel::close(rf_win::dock::panel::CloseCause::ClickOutside, cx);
        })
    }
}

pub(super) fn shortcut_layer(near: Rect, size: (f32, f32), scale: f32, cx: &App) -> Option<(DisplayId, WindowKind)> {
    use rf_win::dock::panel::{Side, place_on_edge};
    let s = cx.try_global::<ShortcutPanel>().filter(|s| s.window.is_none())?;
    let (_, kind, _) = super::host::popup_parent(near, cx)?;
    let edge = super::host::dock_edge(cx);
    let side = if kind == Kind::Right { Side::Right } else { Side::Left };
    let rect = place_on_edge(near, size, scale, side, s.screen, edge);
    Some((s.display, WindowKind::LayerShell(LayerShellOptions {
        namespace: "rustyfiles-dock-panel".into(),
        keyboard_interactivity: KeyboardInteractivity::Exclusive,
        ..layer_at(kind, rect, s.screen, edge, scale)
    })))
}

pub(super) fn end_shortcut(cx: &mut App) {
    if cx.has_global::<ShortcutPanel>() {
        for layer in cx.remove_global::<ShortcutPanel>().outside {
            let _ = layer.update(cx, |_, w, _| w.remove_window());
        }
    }
}

fn outside_layer(display: DisplayId, m: rf_win::dock::MonitorInfo, cx: &mut App) -> Option<gpui::AnyWindowHandle> {
    let (x, y, w, h) = super::plan::logical(m.rect, m.scale());
    let options = gpui::WindowOptions {
        display_id: Some(display),
        window_bounds: Some(gpui::WindowBounds::Windowed(Bounds::new(point(px(x), px(y)), size(px(w), px(h))))),
        titlebar: None,
        kind: WindowKind::LayerShell(LayerShellOptions {
            namespace: "rustyfiles-dock-panel".into(),
            layer: Layer::Top,
            anchor: Anchor::TOP | Anchor::LEFT,
            exclusive_zone: Some(px(-1.)),
            keyboard_interactivity: KeyboardInteractivity::None,
            ..Default::default()
        }),
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_decorations: Some(gpui::WindowDecorations::Client),
        window_background: gpui::WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    cx.open_window_sync(options, |_, cx| cx.new(|_| Outside)).ok().map(Into::into)
}

pub(super) fn with_shortcut_layer(mon: super::host::MonId, cx: &mut App, show: impl FnOnce(&mut App)) {
    use super::host;
    end_shortcut(cx);
    let Some(display) = display_for(host::monitor_name_on(mon, cx).as_deref(), cx) else { return };
    let Some((_, m)) = host::dock_monitors(cx).into_iter().find(|(id, _)| *id == mon) else { return };
    // Without a grab a click on another output would leave the keyboard
    // with the panel. These layers go away with the first outside click.
    let outside = rf_win::dock::monitors::displays().into_iter().filter_map(|d| {
        outside_layer(display_for(Some(&d.name), cx)?, d.info, cx)
    }).collect();
    cx.set_global(ShortcutPanel { outside, display, screen: m.rect, window: None, closing: false });
    show(cx);
    if let Some(id) = super::panel::open_window_id(cx) {
        cx.global_mut::<ShortcutPanel>().window = Some(id);
    } else {
        end_shortcut(cx);
    }
}

/// Use a native child of the clicked island. A regular Wayland top-level becomes a tile
/// and does not follow the panel when the compositor moves it to another output.
pub(super) fn popup(near: Rect, at: Option<f32>, scale: f32, grab: bool, cx: &App) -> Option<WindowKind> {
    use gpui::popup::{PopupConstraintAdjustment as C, PopupOptions};
    let (parent, kind, rect) = super::host::popup_parent(near, cx)?;
    let (x, y, w, h) = super::plan::logical(rect, scale);
    let (anchor, gravity, mut dx, mut dy) = popup_at(super::host::dock_edge(cx), kind, near, at, scale);
    // A tip and the hidden icons are siblings of the same layer. Wayland
    // positions both from that layer, so clear the grid as well (#4875).
    if !grab && at.is_none() && kind == Kind::Right && let Some(grid) = super::panel::overflow_rect(cx) {
        if dx != 0. { dx += dx.signum() * (grid.width() as f32 / scale + 6.); }
        if dy != 0. { dy += dy.signum() * (grid.height() as f32 / scale + 6.); }
    }
    Some(WindowKind::AnchoredPopup(PopupOptions {
        parent,
        anchor_rect: Bounds::new(point(px(x), px(y)), size(px(w.max(1.)), px(h.max(1.)))),
        anchor, gravity, grab, offset: point(px(dx), px(dy)),
        constraint_adjustment: C::SLIDE_X | C::SLIDE_Y,
    }))
}

// Capture before the controls start their drag watches. During Wayland's
// implicit grab, motion outside the layer still uses its local origin.
pub(super) fn follow_pointer(rect: Rect, window: &mut Window) {
    use gpui::{DispatchPhase, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent, Point};
    use rf_win::dock::panel;
    let id = window.window_handle().window_id().as_u64();
    let report = move |point: Point<Pixels>, down| {
        let at = (f32::from(point.x).floor() as i32, f32::from(point.y).floor() as i32);
        panel::island_pointer(id, (rect.left, rect.top), at, down);
    };
    window.on_mouse_event(move |e: &MouseDownEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture {
            super::tray_strip::cancel_pointer(cx);
            report(e.position, true);
        }
    });
    window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture {
            report(e.position, e.pressed_button.is_some());
            super::tray_strip::pointer_event(true, cx);
        }
    });
    window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture {
            report(e.position, false);
            super::tray_strip::pointer_event(false, cx);
        }
    });
    window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture && panel::left_island(id) {
            super::tray_tip::dismiss(cx);
        }
    });
}

// A click on another surface of the same client or a desktop shortcut need not
// send popup_done. Close the old menu before another panel takes the keyboard.
pub(super) fn dismiss_menus(cx: &mut App) {
    use super::{app_menu, hover_preview, island_menu, sys_menu};
    if app_menu::is_open(cx) {
        app_menu::shutdown(cx);
        hover_preview::block(false, cx);
    }
    if sys_menu::is_open(cx) {
        sys_menu::shutdown(cx);
    }
    if island_menu::is_open(cx) {
        island_menu::shutdown(cx);
    }
}

pub(super) fn island_press(mon: super::host::MonId, kind: Kind, button: gpui::MouseButton, cx: &mut App) {
    use super::{host, panel};
    dismiss_menus(cx);
    let same = host::active(cx) == mon && button == gpui::MouseButton::Left;
    panel::leave_other_island(same.then_some(kind), cx);
    host::set_active(mon, cx);
}

pub(super) fn has_popup(cx: &App) -> bool {
    super::app_menu::is_open(cx) || super::sys_menu::is_open(cx)
        || super::island_menu::is_open(cx) || super::panel::is_open(cx)
}

// On XWayland the extension's PointerLeft clears the in-window point.
// The backend can keep the hover flag set until the next X11 event.
pub(super) fn pointer_over(window: &Window) -> bool {
    let p = window.mouse_position();
    window.is_window_hovered() && p.x >= px(0.) && p.y >= px(0.)
}

// GPUI keeps the last in-window point on MouseExited. A redraw can then
// mark the icon as hovered again while the pointer is on its preview,
// so returning straight to that icon gives no new enter (#4875).
pub(super) fn clear_pointer(window: &mut Window, cx: &mut App) {
    let event = gpui::MouseMoveEvent { position: point(px(-1.), px(-1.)), modifiers: window.modifiers(), pressed_button: None };
    window.dispatch_event(gpui::PlatformInput::MouseMove(event), cx);
}

// Wayland reports enter/leave on each surface, but has no global cursor position.
pub(super) fn hovering(kind: Kind, cx: &mut App) -> bool {
    use super::host;
    host::island_window_on(host::active(cx), kind, cx)
        .is_some_and(|(handle, _)| handle.update(cx, |_, window, _| pointer_over(window)).unwrap_or(false))
}

pub(super) fn popup_key(key: gpui::Keystroke, cx: &mut App) {
    use super::{app_menu, island_menu, panel, sys_menu};
    let target = if app_menu::is_open(cx) {
        app_menu::window_ids(cx).first().copied()
    } else if sys_menu::is_open(cx) {
        sys_menu::window_ids(cx).first().copied()
    } else if island_menu::is_open(cx) {
        island_menu::window_ids(cx).first().copied()
    } else {
        panel::open_window_id(cx)
    };
    let Some(id) = target else { return };
    cx.stop_propagation();
    cx.defer(move |cx| {
        if let Some(handle) = cx.windows().into_iter().find(|w| w.window_id() == id) {
            let _ = handle.update(cx, |_, window, cx| window.dispatch_keystroke(key, cx));
        }
    });
}

pub(super) fn resize_popup(hwnd: isize, rect: Rect, cx: &mut App) {
    let Some(handle) = cx.windows().into_iter().find(|w| w.window_id().as_u64() == (-hwnd) as u64) else { return };
    let _ = handle.update(cx, |_, window, _| {
        let wanted = size(px(rect.width().max(1) as f32), px(rect.height().max(1) as f32));
        // XDG reposition is valid only after the initial configure.
        window.on_next_frame(move |w, _| {
            if w.viewport_size() != wanted {
                w.resize(wanted);
            }
        });
        window.refresh();
    });
}

pub(super) fn remove_popup(hwnd: isize, cx: &mut App) {
    if hwnd < 0 && let Some(handle) = cx.windows().into_iter().find(|w| w.window_id().as_u64() == (-hwnd) as u64) {
        // Sway 1.10 can keep the focused layer until a workspace returns.
        // Destroying it with no outputs leaves Sway unable to restore focus
        // on wake. Wait for the compositor to close it or report an output.
        if cx.displays().is_empty() && cx.try_global::<ShortcutPanel>().is_some_and(|s| s.window == Some(handle.window_id())) {
            cx.global_mut::<ShortcutPanel>().closing = true;
            return;
        }
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}

pub(super) fn outputs_changed(cx: &mut App) {
    if let Some(id) = cx.try_global::<ShortcutPanel>().filter(|s| s.closing).and_then(|s| s.window)
        && !cx.displays().is_empty()
    {
        remove_popup(-(id.as_u64() as isize), cx);
    }
}

/// Unlike a Win32 or X11 popup, a dismissed XDG popup cannot be mapped again. Forget
/// its handle on both application-initiated and compositor-initiated dismissals.
pub(super) fn closed(id: gpui::WindowId, cx: &mut App) {
    use super::{app_menu, hover_preview, island_menu, panel, sys_menu};
    if cx.try_global::<ShortcutPanel>().is_some_and(|s| s.window == Some(id)) {
        end_shortcut(cx);
    }
    rf_win::dock::panel::left_island(id.as_u64());
    rf_win::dock::island::forget(-(id.as_u64() as isize));
    panel::window_closed(id, cx);
    if app_menu::window_ids(cx).contains(&id) {
        app_menu::shutdown(cx);
        hover_preview::block(false, cx);
    } else if sys_menu::window_ids(cx).contains(&id) {
        sys_menu::shutdown(cx);
    } else if island_menu::window_ids(cx).contains(&id) {
        island_menu::shutdown(cx);
    } else if hover_preview::window_ids(cx).contains(&id) {
        hover_preview::window_closed(cx);
    } else if super::tray_tip::window_ids(cx).contains(&id) {
        super::tray_tip::window_closed(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_island_uses_its_own_output_even_when_the_primary_is_listed_last() {
        use rf_win::dock::{MonitorInfo, monitors::Display};
        let r = Rect::new(0, 0, 1360, 880);
        let info = |handle| MonitorInfo { handle, rect: r, work: r, dpi: 96 };
        let displays = [
            Display { name: "wayland-second".into(), info: info(2), primary: false },
            Display { name: "wayland-home".into(), info: info(1), primary: true },
        ];
        let outputs = || [("wayland-home".into(), DisplayId::new(19)), ("wayland-second".into(), DisplayId::new(37))].into_iter();
        assert_eq!(island_display(None, &displays, outputs()), Some(DisplayId::new(19)));
        assert_eq!(island_display(Some("wayland-second"), &displays, outputs()), Some(DisplayId::new(37)));
        assert_eq!(island_display(Some("wayland-unplugged"), &displays, outputs()), None);
        assert_eq!(island_display(None, &[], outputs()), None);
    }

    #[test]
    fn a_shortcut_follows_the_foreground_output_or_keeps_the_active_dock() {
        use super::super::host::MonId;
        let docks = [(MonId::HOME, 12), (MonId(4), 7)];
        assert_eq!(shortcut_target(Some(7), MonId::HOME, docks.into_iter()), MonId(4));
        assert_eq!(shortcut_target(Some(12), MonId(4), docks.into_iter()), MonId::HOME);
        assert_eq!(shortcut_target(None, MonId(4), docks.into_iter()), MonId(4));
        assert_eq!(shortcut_target(Some(8), MonId::HOME, docks.into_iter()), MonId::HOME);
    }

    #[test]
    fn start_search_can_receive_keys_in_both_layouts() {
        for kind in [Kind::Left, Kind::Right, Kind::Middle] {
            assert!(matches!(keyboard(kind, true), KeyboardInteractivity::OnDemand));
        }
        assert!(matches!(keyboard(Kind::Left, false), KeyboardInteractivity::OnDemand));
        assert!(matches!(keyboard(Kind::Middle, false), KeyboardInteractivity::None));
    }

    #[test]
    fn off_centre_layers_keep_their_glass_coordinates_and_their_edge() {
        use rf_win::dock::layout::{Placement, Placements, edge_axes, edge_axes_back};
        let screen = Rect::new(-1600, 80, 0, 1080);
        for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Top, DockEdge::Right] {
            let m = edge_axes(screen, edge);
            let place = |from, width| {
                let r = edge_axes_back(Rect::from_xywh(m.left + from, m.bottom - 66, width, 60), edge);
                Placement { window: r, glass: r }
            };
            let mut p = Placements { left: place(90, 120), middle: place(220, 300), right: place(m.width() - 120, 110) };
            let original = p;
            layer_windows(&mut p, screen, edge);
            for (after, before) in [(p.left, original.left), (p.middle, original.middle), (p.right, original.right)] {
                assert_eq!(after.glass, before.glass);
                assert!(after.margins().into_iter().all(|v| v >= 0));
                assert_eq!(edge_axes(after.window, edge).bottom, m.bottom);
            }
            let mid = edge_axes(p.middle.window, edge);
            assert_eq!(mid.left - m.left, m.right - mid.right);
            assert_eq!(edge_axes(p.left.window, edge).left, m.left);
            assert_eq!(edge_axes(p.right.window, edge).right, m.right);
        }
    }

    #[test]
    fn hidden_islands_only_take_input_at_the_selected_edge() {
        assert_eq!(reveal_strip(DockEdge::Top, 80., 48.), [0., 0., 80., 2.]);
        assert_eq!(reveal_strip(DockEdge::Bottom, 80., 48.), [0., 46., 80., 2.]);
        assert_eq!(reveal_strip(DockEdge::Right, 48., 80.), [46., 0., 2., 80.]);
        assert_eq!(reveal_strip(DockEdge::Left, 48., 80.), [0., 0., 2., 80.]);
        assert_eq!(reveal_strip(DockEdge::Right, 1., 80.), [0., 0., 1., 80.]);
        let screen = Rect::new(-1280, -100, 0, 900);
        assert_eq!(super::strip_rect(screen, DockEdge::Left), Rect::new(-1280, -100, -1278, 900));
        assert_eq!(super::strip_rect(screen, DockEdge::Bottom), Rect::new(-1280, 898, 0, 900));
    }

    #[test]
    fn item_popups_follow_the_click_including_gaps_and_offset_monitors() {
        use DockEdge::*;
        let near = Rect::new(748, 930, 852, 991);
        assert_eq!(popup_at(Bottom, Kind::Middle, near, Some(412.), 1.), (A::Top, G::Top, -388., -6.));
        assert_eq!(popup_at(Top, Kind::Middle, near, Some(1172.), 1.), (A::Bottom, G::Bottom, 372., 6.));
        let other = Rect::new(-1600, -200, -1540, -40);
        assert_eq!(popup_at(Left, Kind::Left, other, Some(-180.), 1.5), (A::Right, G::Right, 6., -40.));
        assert_eq!(popup_at(Right, Kind::Right, other, Some(30.), 1.5), (A::Left, G::Left, -6., 100.));
        assert_eq!(popup_at(Bottom, Kind::Right, near, None, 1.), popup_placement(Bottom, Kind::Right));
    }

    #[test]
    fn popups_open_toward_the_desktop_and_grow_away_from_the_corners() {
        use DockEdge::*;
        assert_eq!(popup_placement(Bottom, Kind::Left), (A::TopLeft, G::TopRight, 0., -6.));
        assert_eq!(popup_placement(Bottom, Kind::Right), (A::TopRight, G::TopLeft, 0., -6.));
        assert_eq!(popup_placement(Right, Kind::Middle), (A::Left, G::Left, -6., 0.));
        assert_eq!(popup_placement(Right, Kind::Left), (A::TopLeft, G::BottomLeft, -6., 0.));
        assert_eq!(popup_placement(Right, Kind::Right), (A::BottomLeft, G::TopLeft, -6., 0.));
        assert_eq!(popup_placement(Left, Kind::Middle), (A::Right, G::Right, 6., 0.));
        assert_eq!(popup_placement(Top, Kind::Middle), (A::Bottom, G::Bottom, 0., 6.));
    }

    #[test]
    fn one_centred_island_reserves_each_edge_and_the_sides_stay_at_its_ends() {
        for edge in [DockEdge::Top, DockEdge::Left, DockEdge::Right, DockEdge::Bottom] {
            let middle = anchor(Kind::Middle, edge);
            assert_eq!(middle.bits().count_ones(), 1);
            assert_eq!(anchor(Kind::Left, edge) & anchor(Kind::Right, edge), middle);
            assert_eq!(anchor(Kind::Left, edge).bits(), rf_win::dock::island::layer_shell_anchor(edge));
        }
    }
}
