//! A compact popup above the left island for switching, creating, and closing Windows virtual desktops and opening Task View (#3343).
//!
//! WHY A POPUP. In remote-desktop sessions from a browser or phone (`remotedesktop.google.com`, web clients, mobile touchscreens),
//! the local OS captures the Windows key (`Win+Tab`, `Win+Ctrl+Left/Right`, `Win+Ctrl+D`) and scroll-wheel / middle-click gestures
//! on a tiny taskbar button are awkward or unavailable. Opening a small panel with direct click targets (`←`, `→`, each desktop by
//! name, `+ New desktop`, `× Close`, and `Task View`) lets a mouse or touch tap drive Windows' virtual desktops directly on the host.
//!
//! STAYING VISIBLE ACROSS SWITCHES. The popup window is marked `WS_EX_TOOLWINDOW` (`rf_win::dock::desktops::pin_across_desktops`) so
//! DWM keeps it on every virtual desktop, and actions that keep the panel open (`←`, `→`, `+ New desktop`, `× Close`) hold a short
//! foreground-loss grace window while Windows activates the target desktop and refreshes `Explorer\VirtualDesktops`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::*;
use rf_ui::{FluentBuilder as _, Icon, IconName as L, h_flex, tokens::icon, v_flex};
use rf_win::dock::desktops::{self, VirtualDesktopSnapshot};
use rf_win::dock::layout::{DockEdge, Rect};
use rf_win::dock::panel::{self as geo, CloseCause};
use rf_win::dock::triggers;

use super::backdrop::IslandGlass;
use super::host::{self, Kind, MonId};
use super::panel_parts::Look;
use super::popup_win;
use crate::glass_watch::{self, PopupGlass};
use crate::t;

const WIDTH: f32 = 272.0;
const PAD: f32 = 8.0;
const HEADER_H: f32 = 36.0;
const ROW_H: f32 = 34.0;
const FOOTER_H: f32 = 34.0;
const SECTION_GAP: f32 = 6.0;
const MAX_VISIBLE_ROWS: usize = 6;
const WATCH_EVERY: Duration = Duration::from_millis(50);
const SWITCH_GRACE: Duration = Duration::from_millis(900);

/// Logical `(width, height)` of the popup for `desktop_count` desktops (capped at `MAX_VISIBLE_ROWS` before scrolling).
pub fn size_for(desktop_count: usize) -> (f32, f32) {
    let rows = desktop_count.clamp(1, MAX_VISIBLE_ROWS) as f32;
    let h = 2.0 * PAD + HEADER_H + SECTION_GAP + rows * ROW_H + SECTION_GAP + FOOTER_H;
    (WIDTH, h)
}

/// Display label for a virtual desktop row: its custom Windows name when set, otherwise `"Desktop {n}"` (1-based).
pub fn desktop_label(index: usize, custom: Option<&str>) -> String {
    match custom.map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) => name.to_string(),
        None => t!("Masaüstü {n}").replace("{n}", &(index + 1).to_string()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Basis {
    scale: f32,
    work: Rect,
    glass: Rect,
    edge: DockEdge,
}

struct Made {
    handle: WindowHandle<DesktopsView>,
    hwnd: isize,
    window: WindowId,
}

#[derive(Default)]
struct PopupHost {
    made: Option<Made>,
    open: bool,
    serial: u64,
    rect: Rect,
    basis: Option<Basis>,
    mon: Option<MonId>,
    previous: isize,
    opened_at: Option<Instant>,
    switching_until: Option<Instant>,
    been_front: bool,
    mouse_was_down: bool,
    watcher: Option<Task<()>>,
}

impl Global for PopupHost {}

fn host_g(cx: &mut App) -> &mut PopupHost {
    if !cx.has_global::<PopupHost>() {
        cx.set_global(PopupHost::default());
    }
    cx.global_mut::<PopupHost>()
}

pub fn is_open(cx: &App) -> bool {
    cx.try_global::<PopupHost>().is_some_and(|h| h.open)
}

pub fn is_open_on(mon: MonId, cx: &App) -> bool {
    cx.try_global::<PopupHost>().is_some_and(|h| h.open && h.mon == Some(mon))
}

pub fn window_ids(cx: &App) -> Vec<WindowId> {
    cx.try_global::<PopupHost>().and_then(|h| h.made.as_ref().map(|m| m.window)).into_iter().collect()
}

pub fn shutdown(cx: &mut App) {
    if !cx.has_global::<PopupHost>() {
        return;
    }
    let host = cx.remove_global::<PopupHost>();
    if let Some(m) = host.made {
        let _ = m.handle.update(cx, |v, window, cx| {
            v.on_hidden(cx);
            window.remove_window();
        });
    }
}

/// Toggles the virtual desktops popup above `mon`'s left island.
pub fn toggle(mon: MonId, glass: Rc<RefCell<IslandGlass>>, cx: &mut App) {
    if is_open_on(mon, cx) {
        close(CloseCause::Button, cx);
        return;
    }
    cx.spawn(async move |cx| {
        cx.update(|cx| open_now(mon, glass, cx));
    })
    .detach();
}

fn basis_of(mon: MonId, cx: &App) -> Option<Basis> {
    let (scale, work) = host::monitor_work(cx)?;
    let glass = host::visible_glass_rect_on(mon, Kind::Left, cx).or_else(|| host::visible_glass_rect_on(mon, Kind::Middle, cx))?;
    Some(Basis { scale, work, glass, edge: host::dock_edge(cx) })
}

fn place_rect(basis: Basis, size: (f32, f32)) -> Rect {
    geo::place_on_edge(basis.glass, size, basis.scale, geo::Side::Left, basis.work, basis.edge)
}

fn on_window_close(cx: &mut App) {
    close(CloseCause::WindowClose, cx);
}

fn hold_switch_grace(cx: &mut App) {
    if cx.has_global::<PopupHost>() {
        let h = cx.global_mut::<PopupHost>();
        h.switching_until = Some(Instant::now() + SWITCH_GRACE);
        h.been_front = false;
    }
}

fn open_now(mon: MonId, glass: Rc<RefCell<IslandGlass>>, cx: &mut App) {
    if host::is_fullscreen(cx) {
        return;
    }
    let front = rf_win::dock::foreground_root();
    let previous_candidate = if super::panel::is_panel_window(front, cx) {
        super::panel::previous_window(cx).unwrap_or(0)
    } else if host::is_island_window(front, cx) {
        0
    } else {
        front
    };
    super::panel::close(CloseCause::Chosen, cx);
    super::sys_menu::close(CloseCause::ForegroundLost, cx);
    super::island_menu::close(CloseCause::ForegroundLost, cx);
    super::app_menu::close(CloseCause::ForegroundLost, cx);
    super::hover_preview::panel_opening(cx);

    host::set_active(mon, cx);
    let Some(basis) = basis_of(mon, cx) else { return };
    let made = cx.try_global::<PopupHost>().and_then(|h| h.made.as_ref().map(|m| (m.handle, m.hwnd)));
    let (handle, hwnd) = match made {
        Some(m) => m,
        None => {
            let Some((_, _, near)) = popup_win::anchor_basis(cx) else { return };
            let display = cx.primary_display().map(|d| d.id());
            let isl = glass.clone();
            let initial = size_for(1);
            let Some(handle) = popup_win::open_hidden(initial, display, near, basis.scale, on_window_close, move |window, cx| DesktopsView::new(isl, window, cx), cx) else {
                log::warn!("dock: cannot make the virtual desktops pop-up window");
                return;
            };
            let Some(hwnd) = handle.update(cx, |_, window, _| crate::look::window::hwnd_of(window)).ok().filter(|h| *h != 0) else { return };
            host_g(cx).made = Some(Made { handle, hwnd, window: handle.window_id() });
            (handle, hwnd)
        }
    };
    let dark = glass.borrow().dark();
    let serial = {
        let was_open = cx.try_global::<PopupHost>().is_some_and(|h| h.open);
        let p = host_g(cx);
        p.serial += 1;
        if !was_open && p.made.as_ref().is_none_or(|m| m.hwnd != previous_candidate) {
            p.previous = previous_candidate;
        }
        p.open = true;
        p.opened_at = Some(Instant::now());
        p.switching_until = None;
        p.been_front = false;
        p.mouse_was_down = geo::any_button_down();
        p.basis = Some(basis);
        p.mon = Some(mon);
        p.serial
    };
    let count = handle
        .update(cx, |v, _, cx| {
            v.on_open(glass.clone(), cx);
            v.snapshot.items.len()
        })
        .unwrap_or(1);
    let rect = place_rect(basis, size_for(count));
    host_g(cx).rect = rect;
    cx.spawn(async move |cx| {
        geo::prepare_panel_window(hwnd);
        desktops::pin_across_desktops(hwnd);
        rf_win::window::set_dark_mode(hwnd, dark);
        geo::show_at(hwnd, rect);
        rf_win::window::bring_to_front_quietly(hwnd);
        cx.update(|cx| {
            let _ = handle.update(cx, |v, window, cx| v.on_shown(dark, window, cx));
        });
    })
    .detach();
    let watcher = cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(WATCH_EVERY).await;
            if !cx.update(|cx| watch_once(serial, cx)) {
                break;
            }
        }
    });
    host_g(cx).watcher = Some(watcher);
}

fn reposition_for_count(count: usize, cx: &mut App) {
    let Some(h) = cx.try_global::<PopupHost>() else { return };
    let (Some(made), true, Some(basis)) = (h.made.as_ref(), h.open, h.basis) else { return };
    let hwnd = made.hwnd;
    let rect = place_rect(basis, size_for(count));
    if cx.global::<PopupHost>().rect == rect {
        return;
    }
    cx.global_mut::<PopupHost>().rect = rect;
    cx.spawn(async move |_| {
        geo::show_at(hwnd, rect);
    })
    .detach();
}

fn watch_once(serial: u64, cx: &mut App) -> bool {
    let Some(h) = cx.try_global::<PopupHost>() else { return false };
    let (Some(made), true) = (h.made.as_ref(), h.open && h.serial == serial) else { return false };
    let hwnd = made.hwnd;
    let (rect, opened_at, switching_until, been_front, was_down, then, mon) = (
        h.rect,
        h.opened_at,
        h.switching_until,
        h.been_front,
        h.mouse_was_down,
        h.basis,
        h.mon,
    );
    if host::is_fullscreen(cx) {
        close(CloseCause::FullScreen, cx);
        return false;
    }
    if then.is_some() && mon.and_then(|m| basis_of(m, cx)) != then {
        close(CloseCause::LayoutChanged, cx);
        return false;
    }
    let fg = rf_win::dock::foreground_root();
    let front = fg == hwnd;
    let down = geo::any_button_down();
    let island_rect = then.map_or(Rect::default(), |b| b.glass);
    let outside = geo::cursor().is_some_and(|c| geo::outside_click(was_down, down, c, rect, island_rect));
    let in_switch_grace = switching_until.is_some_and(|until| Instant::now() < until);
    {
        let h = cx.global_mut::<PopupHost>();
        if !in_switch_grace {
            h.been_front |= front;
        }
        h.mouse_was_down = down;
    }
    if outside {
        close(CloseCause::ClickOutside, cx);
        return false;
    }
    if !in_switch_grace {
        let since = opened_at.map_or(0, |t| t.elapsed().as_millis() as u64);
        if geo::lost_foreground(hwnd, fg, been_front || front, since) {
            close(CloseCause::ForegroundLost, cx);
            return false;
        }
    }
    true
}

pub fn close(cause: CloseCause, cx: &mut App) {
    let Some(h) = cx.try_global::<PopupHost>() else { return };
    let (true, Some(made)) = (h.open, h.made.as_ref()) else { return };
    let (hwnd, handle, previous) = (made.hwnd, made.handle, h.previous);
    let animate = crate::settings::animations();
    {
        let h = cx.global_mut::<PopupHost>();
        h.open = false;
        h.serial += 1;
        h.watcher = None;
    }
    // Redraw LeftIsland so the button's active highlight clears at once.
    for isl in host::left_islands(cx) {
        isl.update(cx, |_, cx| cx.notify());
    }
    let _ = handle.update(cx, |v, _, cx| v.on_close(cx));
    let restore = cause.restores_foreground();
    cx.spawn(async move |cx| {
        if animate {
            cx.background_executor().timer(Duration::from_millis(u64::from(geo::ANIM_MS) + 20)).await;
        }
        if cx.update(|cx| is_open(cx)) {
            return;
        }
        let fg = rf_win::dock::foreground_root();
        geo::hide(hwnd);
        cx.update(|cx| {
            let _ = handle.update(cx, |v, _, cx| v.on_hidden(cx));
        });
        if restore && let Some(target) = geo::restore_to(previous, fg, hwnd, geo::exists(previous)) {
            geo::give_back(target);
        }
    })
    .detach();
}

pub struct DesktopsView {
    island: Rc<RefCell<IslandGlass>>,
    hwnd: isize,
    popup: Option<PopupGlass>,
    _watch: Option<Task<()>>,
    shown: bool,
    closing: bool,
    anim: Option<(Instant, bool)>,
    focus: FocusHandle,
    snapshot: VirtualDesktopSnapshot,
    refresh_gen: u64,
}

impl DesktopsView {
    fn new(island: Rc<RefCell<IslandGlass>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        DesktopsView {
            island,
            hwnd: crate::look::window::hwnd_of(window),
            popup: None,
            _watch: None,
            shown: false,
            closing: false,
            anim: None,
            focus: cx.focus_handle(),
            snapshot: VirtualDesktopSnapshot::default(),
            refresh_gen: 0,
        }
    }

    fn live(&self) -> bool {
        self.shown && !self.closing
    }

    fn on_open(&mut self, island: Rc<RefCell<IslandGlass>>, cx: &mut Context<Self>) {
        self.island = island;
        self.shown = true;
        self.closing = false;
        self.anim = Some((Instant::now(), true));
        self.refresh_snapshot(&[0], cx);
        for isl in host::left_islands(cx) {
            isl.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }

    fn on_shown(&mut self, dark: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.popup.is_none() && self.shown {
            self.popup = Some(PopupGlass::start_dock_panel(self.hwnd, dark));
            self._watch = Some(glass_watch::watch(cx, |this: &mut Self| this.popup.as_mut()));
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn on_close(&mut self, cx: &mut Context<Self>) {
        self.closing = true;
        self.anim = Some((Instant::now(), false));
        cx.notify();
    }

    fn on_hidden(&mut self, cx: &mut Context<Self>) {
        self.shown = false;
        self.closing = false;
        self.anim = None;
        self.popup = None;
        self._watch = None;
        cx.notify();
    }

    /// Reads the virtual desktop list on a worker thread after each `delays_ms` step so Windows Explorer has time to update
    /// `CurrentVirtualDesktop` / `VirtualDesktopIDs` after a `SendInput` chord.
    fn refresh_snapshot(&mut self, delays_ms: &[u64], cx: &mut Context<Self>) {
        self.refresh_gen = self.refresh_gen.wrapping_add(1);
        let my_gen = self.refresh_gen;
        let delays: Vec<u64> = delays_ms.to_vec();
        cx.spawn(async move |this, cx| {
            let mut elapsed = 0u64;
            for d in delays {
                let wait = d.saturating_sub(elapsed);
                elapsed = d;
                if wait > 0 {
                    cx.background_executor().timer(Duration::from_millis(wait)).await;
                }
                let snap = cx.background_executor().spawn(async { desktops::read_snapshot() }).await;
                let keep = this.update(cx, |me, cx| {
                    if !me.shown || me.refresh_gen != my_gen {
                        return false;
                    }
                    let count = snap.items.len();
                    if me.snapshot != snap {
                        me.snapshot = snap;
                        reposition_for_count(count, cx);
                        cx.notify();
                    }
                    true
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn step_adjacent(&mut self, delta: i32, cx: &mut Context<Self>) {
        if !self.live() {
            return;
        }
        let cur = self.snapshot.current_index;
        let len = self.snapshot.items.len();
        if (delta < 0 && cur == 0) || (delta > 0 && cur + 1 >= len) {
            return;
        }
        hold_switch_grace(cx);
        let hwnd = self.hwnd;
        cx.spawn(async move |_, cx| {
            cx.background_executor()
                .spawn(async move {
                    if delta < 0 {
                        triggers::previous_desktop();
                    } else {
                        triggers::next_desktop();
                    }
                })
                .await;
            rf_win::window::bring_to_front_quietly(hwnd);
            let _ = cx.update(|_| {});
        })
        .detach();
        self.refresh_snapshot(&[90, 260, 520], cx);
    }

    fn jump_to(&mut self, target: usize, cx: &mut Context<Self>) {
        if !self.live() {
            return;
        }
        let delta = desktops::steps_between(self.snapshot.current_index, target);
        close(CloseCause::Chosen, cx);
        if delta != 0 {
            cx.background_executor()
                .spawn(async move {
                    std::thread::sleep(Duration::from_millis(30));
                    desktops::step_by(delta);
                })
                .detach();
        }
    }

    fn create_desktop(&mut self, cx: &mut Context<Self>) {
        if !self.live() {
            return;
        }
        hold_switch_grace(cx);
        let hwnd = self.hwnd;
        cx.spawn(async move |_, _| {
            triggers::new_desktop();
            rf_win::window::bring_to_front_quietly(hwnd);
        })
        .detach();
        self.refresh_snapshot(&[100, 280, 550], cx);
    }

    fn remove_current_desktop(&mut self, cx: &mut Context<Self>) {
        if !self.live() || self.snapshot.items.len() <= 1 {
            return;
        }
        hold_switch_grace(cx);
        let hwnd = self.hwnd;
        cx.spawn(async move |_, _| {
            triggers::close_desktop();
            rf_win::window::bring_to_front_quietly(hwnd);
        })
        .detach();
        self.refresh_snapshot(&[100, 280, 550], cx);
    }

    fn open_task_view(&mut self, cx: &mut Context<Self>) {
        if !self.live() {
            return;
        }
        close(CloseCause::Chosen, cx);
        let explorer_up = rf_win::shell_switch::explorer_is_shell() || rf_win::explorer_age_ms().is_some();
        if explorer_up {
            cx.background_executor()
                .spawn(async {
                    std::thread::sleep(Duration::from_millis(40));
                    triggers::task_view();
                })
                .detach();
        } else {
            cx.defer(|cx| {
                crate::shell::switcher::open_task_view(cx);
            });
        }
    }
}

impl Render for DesktopsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.shown {
            return div().size_full().into_any_element();
        }
        let dark = self.island.borrow().dark();
        let pal = super::look::Palette::of(dark);
        let look = Look::of(pal);
        let fallback = self.popup.as_ref().is_none_or(|g| g.fallback());
        let fill = glass_watch::dock_panel_fill(look.dark, fallback);
        let frame = match self.anim {
            None => geo::Frame { opacity: 1.0, drop_px: 0.0, done: true },
            Some((t, opening)) => geo::frame(t.elapsed().as_millis() as u32, opening, crate::settings::animations()),
        };
        if !frame.done {
            window.request_animation_frame();
        }

        let (text, secondary) = (look.pal.text().hsla(), look.pal.text_secondary().hsla());
        let (hover, pressed, field, sep) = (
            look.pal.hover_fill().hsla(),
            look.pal.press_plate().hsla(),
            look.pal.field_fill().hsla(),
            look.pal.separator().hsla(),
        );
        let accent: Hsla = rgb(cx.try_global::<super::look::Env>().map_or(0x0078D4, |e| e.accent)).into();

        let total = self.snapshot.items.len().max(1);
        let cur = self.snapshot.current_index.min(total - 1);
        let can_prev = cur > 0;
        let can_next = cur + 1 < total;
        let cur_title = format!(
            "{} ({}/{})",
            desktop_label(cur, self.snapshot.items.get(cur).and_then(|d| d.name.as_deref())),
            cur + 1,
            total
        );

        let prev_btn = div()
            .id("vd-prev")
            .size(px(HEADER_H))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .bg(field)
            .when(can_prev, |d| d.cursor_pointer().hover(move |s| s.bg(hover)).active(move |s| s.bg(pressed)))
            .when(!can_prev, |d| d.opacity(0.38))
            .child(Icon::new(L::ChevronLeft).size(icon::MD).text_color(text))
            .on_click(cx.listener(|this, _, _, cx| this.step_adjacent(-1, cx)));

        let next_btn = div()
            .id("vd-next")
            .size(px(HEADER_H))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .bg(field)
            .when(can_next, |d| d.cursor_pointer().hover(move |s| s.bg(hover)).active(move |s| s.bg(pressed)))
            .when(!can_next, |d| d.opacity(0.38))
            .child(Icon::new(L::ChevronRight).size(icon::MD).text_color(text))
            .on_click(cx.listener(|this, _, _, cx| this.step_adjacent(1, cx)));

        let header = h_flex()
            .h(px(HEADER_H))
            .gap(px(6.))
            .items_center()
            .child(prev_btn)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_center()
                    .font_weight(FontWeight::MEDIUM)
                    .truncate()
                    .child(cur_title),
            )
            .child(next_btn);

        let mut list = v_flex()
            .id("vd-list")
            .max_h(px(MAX_VISIBLE_ROWS as f32 * ROW_H))
            .overflow_y_scroll();

        for item in &self.snapshot.items {
            let ix = item.index;
            let active = item.current;
            let label = desktop_label(ix, item.name.as_deref());
            let can_close = active && total > 1;
            let mut row = h_flex()
                .id(("vd-row", ix))
                .h(px(ROW_H))
                .px(px(8.))
                .gap(px(8.))
                .items_center()
                .rounded(px(8.))
                .cursor_pointer()
                .when(active, |d| d.bg(field))
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(pressed))
                .child(Icon::new(L::Monitor).size(icon::SM).text_color(if active { accent } else { secondary }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .when(active, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .child(label),
                )
                .when(active && !can_close, |d| {
                    d.child(div().size(px(6.)).rounded_full().bg(accent))
                })
                .on_click(cx.listener(move |this, _, _, cx| this.jump_to(ix, cx)));

            if can_close {
                row = row.child(
                    div()
                        .id(("vd-close", ix))
                        .size(px(24.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(move |s| s.bg(pressed))
                        .child(Icon::new(L::X).size(icon::XS).text_color(secondary))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.remove_current_desktop(cx);
                        })),
                );
            }
            list = list.child(row);
        }

        let new_btn = h_flex()
            .id("vd-new")
            .flex_1()
            .h(px(FOOTER_H))
            .px(px(8.))
            .gap(px(6.))
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .bg(field)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(pressed))
            .child(Icon::new(L::Plus).size(icon::SM).text_color(text))
            .child(div().truncate().text_size(px(12.)).child(t!("Yeni masaüstü")))
            .on_click(cx.listener(|this, _, _, cx| this.create_desktop(cx)));

        let tv_btn = h_flex()
            .id("vd-task-view")
            .flex_1()
            .h(px(FOOTER_H))
            .px(px(8.))
            .gap(px(6.))
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .bg(field)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(pressed))
            .child(Icon::new(L::Layers).size(icon::SM).text_color(text))
            .child(div().truncate().text_size(px(12.)).child(t!("Görev Görünümü")))
            .on_click(cx.listener(|this, _, _, cx| this.open_task_view(cx)));

        let footer = h_flex().h(px(FOOTER_H)).gap(px(6.)).items_center().child(new_btn).child(tv_btn);

        let body = v_flex()
            .size_full()
            .p(px(PAD))
            .gap(px(SECTION_GAP))
            .opacity(frame.opacity)
            .mt(px(frame.drop_px))
            .child(header)
            .child(list)
            .child(footer);

        let font = host::dock_font(cx);
        div()
            .id("virtual-desktops-popup")
            .size_full()
            .when_some(font, |d, f| d.font_family(f))
            .bg(fill)
            .border_1()
            .border_color(sep)
            .rounded(px(10.))
            .text_color(text)
            .text_size(px(13.))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if !this.live() {
                    return;
                }
                match ev.keystroke.key.as_str() {
                    "escape" => {
                        cx.stop_propagation();
                        cx.defer(|cx| close(CloseCause::Escape, cx));
                    }
                    "left" => {
                        cx.stop_propagation();
                        this.step_adjacent(-1, cx);
                    }
                    "right" => {
                        cx.stop_propagation();
                        this.step_adjacent(1, cx);
                    }
                    "n" | "+" => {
                        cx.stop_propagation();
                        this.create_desktop(cx);
                    }
                    _ => {}
                }
            }))
            .child(body)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{FOOTER_H, HEADER_H, MAX_VISIBLE_ROWS, PAD, ROW_H, SECTION_GAP, WIDTH, desktop_label, size_for};

    #[test]
    fn popup_height_grows_with_desktops_up_to_cap_and_labels_fall_back_to_numbered_names() {
        assert_eq!(size_for(1), (WIDTH, 2.0 * PAD + HEADER_H + ROW_H + FOOTER_H + 2.0 * SECTION_GAP));
        assert_eq!(size_for(3).1 - size_for(1).1, 2.0 * ROW_H);
        assert_eq!(size_for(MAX_VISIBLE_ROWS + 5), size_for(MAX_VISIBLE_ROWS));
        assert_eq!(desktop_label(0, Some("  Remote Work  ")), "Remote Work");
        assert!(desktop_label(1, Some("   ")).contains('2'));
    }
}
