//! Vertical dock-style icon drawer popup for a middle-dock pinned app drawer.
//!
//! Follows the dock's glass pop-up window pattern (`app_menu.rs`, `island_menu.rs`): a lazily created hidden pop-up window anchored
//! above (or beside) the drawer's resting icon centre, with HyperGlass backdrop, keyboard navigation, and live updates when pins
//! change. Supports three modes in the same window:
//! * `Mode::Apps` (left-click): sleek icon-only vertical strip of dock-sized (`44 px`) app icons with no text clutter. Click to
//!   launch/raise, middle-click for a new instance, drag vertically to reorder, drag sideways out of the strip to return an app
//!   back to the dock, right-click any icon for quick app actions, or click the discreet `⋯` button to customize the drawer.
//! * `Mode::AppActions(ix)` (right-click an icon inside the drawer): compact menu for that app (new instance, move up/down,
//!   return to dock, unpin).
//! * `Mode::Customize` (right-click the drawer icon on the dock, or click `⋯`): inline rename, built-in vector icon palette +
//!   custom image file picker, ungroup (returns all apps to the dock), and delete.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::*;
use rf_ui::{FluentBuilder as _, Icon, IconName as L, h_flex, tokens::icon, v_flex};
use rf_win::dock::layout::{ICON_REST, Rect};
use rf_win::dock::ownpins::{DRAWER_ICON_DEFAULT, DRAWER_ICON_PREFIX, IconRec};
use rf_win::dock::panel::{self as geo, CloseCause};
use rf_win::dock::preview as place;
use rf_win::dock::{DockDrawer, DockItem, IconSource};

use super::backdrop::IslandGlass;
use super::host::{self, MonId};
use super::popup_win;
use super::{icons, plan};
use crate::glass_watch::{self, PopupGlass};
use crate::t;

/// Compact width for the icon-only vertical drawer strip (matching the dock's visual weight).
pub const APPS_WIDTH: f32 = 68.0;
const EMPTY_WIDTH: f32 = 248.0;
const ACTIONS_WIDTH: f32 = 240.0;
const CUSTOMIZE_WIDTH: f32 = 280.0;

const ICON_SIZE: f32 = ICON_REST; // 44 px, matching the dock's resting icon size
const TILE_SIZE: f32 = 54.0;
const TILE_GAP: f32 = 4.0;
const FOOTER_H: f32 = 24.0;
const HEADER_H: f32 = 38.0;
const ACTION_ROW_H: f32 = 32.0;
const SEPARATOR_H: f32 = 9.0;
const EMPTY_H: f32 = 64.0;
const PAD: f32 = 6.0;
const MAX_VISIBLE_APPS: usize = 7;
const DRAG_THRESHOLD: f32 = 6.0;
const WATCH_EVERY: Duration = Duration::from_millis(50);

/// Built-in vector icons that a drawer can wear on the middle dock and in its customize header.
pub const DRAWER_ICONS: &[(&str, L)] = &[
    (DRAWER_ICON_DEFAULT, L::Folder),
    ("rf:drawer:grid", L::LayoutGrid),
    ("rf:drawer:layers", L::Layers),
    ("rf:drawer:star", L::Star),
    ("rf:drawer:code", L::Code),
    ("rf:drawer:terminal", L::Terminal),
    ("rf:drawer:globe", L::Globe),
    ("rf:drawer:music", L::Music),
    ("rf:drawer:sparkles", L::Sparkles),
    ("rf:drawer:wrench", L::Wrench),
];

/// Resolves a built-in drawer icon token (`rf:drawer...`) to its `IconName`.
pub fn builtin_icon(src: &IconSource) -> Option<L> {
    let IconSource::Shell(name) = src else { return None };
    if !name.starts_with(DRAWER_ICON_PREFIX) {
        return None;
    }
    Some(DRAWER_ICONS.iter().find(|(id, _)| *id == name.as_str()).map_or(L::Folder, |(_, glyph)| *glyph))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Apps,
    AppActions(usize),
    Customize,
}

pub struct DrawerRequest {
    pub drawer: DockDrawer,
    pub mode: Mode,
    pub start_rename: bool,
    pub mon: MonId,
    /// The drawer icon's centre, device px, screen coordinates.
    pub anchor_x: f32,
    pub glass: Rc<RefCell<IslandGlass>>,
}

/// Toggles the drawer's vertical icon strip: closes if already open for the same drawer in `Apps` mode, else opens it.
pub fn toggle(req: DrawerRequest, cx: &mut App) {
    let same = cx
        .try_global::<DrawerHost>()
        .is_some_and(|h| h.open && h.drawer_id.as_deref() == Some(req.drawer.id.as_str()) && h.mode == Mode::Apps);
    if same {
        close(CloseCause::Chosen, cx);
        return;
    }
    open(req, cx);
}

/// Opens the drawer popup (in `Apps`, `AppActions`, or `Customize` mode).
pub fn open(req: DrawerRequest, cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.update(|cx| open_now(req, cx));
    })
    .detach();
}

/// Updates the open drawer popup if the dock's items changed (e.g. an item was moved out, reordered, renamed, or the icon changed).
pub fn sync_drawers(items: &[DockItem], cx: &mut App) {
    let Some(h) = cx.try_global::<DrawerHost>() else { return };
    let (true, Some(made), Some(id)) = (h.open, h.made.as_ref(), h.drawer_id.as_deref()) else { return };
    let id = id.to_string();
    let handle = made.handle;
    let found = items.iter().find_map(|i| match i {
        DockItem::Drawer(d) if d.id == id => Some(d.clone()),
        _ => None,
    });
    match found {
        Some(drawer) => {
            let _ = handle.update(cx, |v, _, cx| v.update_drawer(drawer, cx));
            resize_open(cx);
        }
        None => close(CloseCause::Chosen, cx),
    }
}

pub fn is_open(cx: &App) -> bool {
    cx.try_global::<DrawerHost>().is_some_and(|h| h.open)
}

pub fn window_ids(cx: &App) -> Vec<WindowId> {
    cx.try_global::<DrawerHost>().and_then(|h| h.made.as_ref().map(|m| m.window)).into_iter().collect()
}

pub fn shutdown(cx: &mut App) {
    if !cx.has_global::<DrawerHost>() {
        return;
    }
    let host = cx.remove_global::<DrawerHost>();
    if let Some(m) = host.made {
        let _ = m.handle.update(cx, |v, window, cx| {
            v.on_hidden(window, cx);
            window.remove_window();
        });
    }
}

// ---------------------------------------------------------------- host

struct Made {
    handle: WindowHandle<DrawerView>,
    hwnd: isize,
    window: WindowId,
}

fn glass_edge_coord(glass: Rect, edge: rf_win::dock::layout::DockEdge) -> i32 {
    use rf_win::dock::layout::DockEdge;
    match edge {
        DockEdge::Bottom => glass.top,
        DockEdge::Top => glass.bottom,
        DockEdge::Right => glass.left,
        DockEdge::Left => glass.right,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Basis {
    scale: f32,
    work: Rect,
    glass_top: i32,
}

#[derive(Default)]
struct DrawerHost {
    made: Option<Made>,
    open: bool,
    drawer_id: Option<String>,
    mode: Mode,
    /// True while a native Windows file dialog is open to pick a custom drawer icon so `watch_once` does not close the popup.
    picking_icon: bool,
    /// True while dragging an app icon inside/out of the drawer so `watch_once` does not close the popup.
    dragging_item: bool,
    serial: u64,
    rect: Rect,
    basis: Option<Basis>,
    anchor_x: i32,
    previous: isize,
    opened_at: Option<Instant>,
    been_front: bool,
    mouse_was_down: bool,
    watcher: Option<Task<()>>,
}

impl Global for DrawerHost {}

fn host_g(cx: &mut App) -> &mut DrawerHost {
    if !cx.has_global::<DrawerHost>() {
        cx.set_global(DrawerHost::default());
    }
    cx.global_mut::<DrawerHost>()
}

fn on_window_close(cx: &mut App) {
    close(CloseCause::WindowClose, cx);
}

fn ensure_window(island: &Rc<RefCell<IslandGlass>>, cx: &mut App) -> Option<(WindowHandle<DrawerView>, isize)> {
    if let Some(m) = cx.try_global::<DrawerHost>().and_then(|h| h.made.as_ref()) {
        return Some((m.handle, m.hwnd));
    }
    let (scale, _, glass) = popup_win::anchor_basis(cx)?;
    let display = cx.primary_display().map(|d| d.id());
    let isl = island.clone();
    let handle = popup_win::open_hidden((APPS_WIDTH, 180.0), display, glass, scale, on_window_close, move |window, cx| DrawerView::new(isl, window, cx), cx)?;
    let hwnd = handle.update(cx, |_, window, _| crate::look::window::hwnd_of(window)).ok().filter(|h| *h != 0)?;
    host_g(cx).made = Some(Made { handle, hwnd, window: handle.window_id() });
    Some((handle, hwnd))
}

fn place_rect(edge: rf_win::dock::layout::DockEdge, anchor_x: i32, glass_top: i32, size: (f32, f32), scale: f32, size_factor: f32, work: Rect) -> Rect {
    match edge {
        rf_win::dock::layout::DockEdge::Bottom => place::above_icon(anchor_x, glass_top, size, scale, size_factor, work),
        rf_win::dock::layout::DockEdge::Top => place::below_icon(anchor_x, glass_top, size, scale, size_factor, work),
        rf_win::dock::layout::DockEdge::Right => place::beside_icon(anchor_x, glass_top, size, scale, size_factor, work),
        rf_win::dock::layout::DockEdge::Left => place::beside_icon_right(anchor_x, glass_top, size, scale, size_factor, work),
    }
}

fn open_now(req: DrawerRequest, cx: &mut App) {
    if host::is_fullscreen(cx) {
        return;
    }
    super::app_menu::close(CloseCause::ForegroundLost, cx);
    super::island_menu::close(CloseCause::ForegroundLost, cx);
    let Some((scale, work, glass)) = popup_win::anchor_basis(cx) else { return };
    let Some((handle, hwnd)) = ensure_window(&req.glass, cx) else {
        log::warn!("dock: cannot make the drawer popup's window");
        return;
    };
    let dark = req.glass.borrow().dark();
    let edge = host::dock_edge(cx);
    let anchor_x = req.anchor_x.round() as i32;
    let drawer_id = req.drawer.id.clone();
    let mode = req.mode;
    let serial = {
        let was_open = cx.try_global::<DrawerHost>().is_some_and(|h| h.open);
        let front = rf_win::dock::foreground_root();
        let p = host_g(cx);
        p.serial += 1;
        if !was_open && p.made.as_ref().is_none_or(|m| m.hwnd != front) {
            p.previous = front;
        }
        p.open = true;
        p.drawer_id = Some(drawer_id);
        p.mode = mode;
        p.picking_icon = false;
        p.dragging_item = false;
        p.opened_at = Some(Instant::now());
        p.been_front = false;
        p.mouse_was_down = geo::any_button_down();
        p.basis = Some(Basis { scale, work, glass_top: glass_edge_coord(glass, edge) });
        p.anchor_x = anchor_x;
        p.serial
    };
    super::hover_preview::block(true, cx);
    let size = handle
        .update(cx, |v, window, cx| {
            v.on_open(req.drawer, req.mode, req.start_rename, req.mon, window, cx);
            v.size()
        })
        .unwrap_or((APPS_WIDTH, 180.0));
    let glass_top = glass_edge_coord(glass, edge);
    let rect = place_rect(edge, anchor_x, glass_top, size, scale, host::size_on(host::active(cx), cx), work);
    host_g(cx).rect = rect;
    cx.spawn(async move |cx| {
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

fn resize_open(cx: &mut App) {
    let Some(h) = cx.try_global::<DrawerHost>() else { return };
    let (true, Some(made), Some(basis)) = (h.open, h.made.as_ref(), h.basis) else { return };
    let (handle, hwnd, anchor_x) = (made.handle, made.hwnd, h.anchor_x);
    let Ok((size, mode)) = handle.update(cx, |v, _, _| (v.size(), v.mode)) else { return };
    cx.global_mut::<DrawerHost>().mode = mode;
    let edge = host::dock_edge(cx);
    let rect = place_rect(edge, anchor_x, basis.glass_top, size, basis.scale, host::size_on(host::active(cx), cx), basis.work);
    if cx.global::<DrawerHost>().rect == rect {
        return;
    }
    cx.global_mut::<DrawerHost>().rect = rect;
    cx.spawn(async move |_| {
        geo::show_at(hwnd, rect);
    })
    .detach();
}

fn set_picking_icon(picking: bool, cx: &mut App) {
    if let Some(h) = cx.try_global::<DrawerHost>()
        && h.open
    {
        let hwnd = h.made.as_ref().map(|m| m.hwnd);
        let h = cx.global_mut::<DrawerHost>();
        h.picking_icon = picking;
        h.mouse_was_down = geo::any_button_down();
        if !picking {
            h.opened_at = Some(Instant::now());
            h.been_front = false;
            if let Some(hwnd) = hwnd {
                cx.spawn(async move |_| {
                    rf_win::window::bring_to_front_quietly(hwnd);
                })
                .detach();
            }
        }
    }
}

fn set_dragging_item(dragging: bool, cx: &mut App) {
    if let Some(h) = cx.try_global::<DrawerHost>()
        && h.open
    {
        let h = cx.global_mut::<DrawerHost>();
        h.dragging_item = dragging;
        h.mouse_was_down = geo::any_button_down();
    }
}

fn watch_once(serial: u64, cx: &mut App) -> bool {
    let Some(h) = cx.try_global::<DrawerHost>() else { return false };
    let (Some(made), true) = (h.made.as_ref(), h.open && h.serial == serial) else { return false };
    if crate::snip::active(cx) || h.picking_icon || h.dragging_item {
        cx.global_mut::<DrawerHost>().mouse_was_down = geo::any_button_down();
        return true;
    }
    let hwnd = made.hwnd;
    let (rect, opened_at, been_front, was_down, then) = (h.rect, h.opened_at, h.been_front, h.mouse_was_down, h.basis);
    if host::is_fullscreen(cx) {
        close(CloseCause::FullScreen, cx);
        return false;
    }
    let now = popup_win::anchor_basis(cx).map(|(scale, work, glass)| Basis { scale, work, glass_top: glass_edge_coord(glass, host::dock_edge(cx)) });
    if then.is_some_and(|t| now.is_none_or(|n| n != t)) {
        close(CloseCause::LayoutChanged, cx);
        return false;
    }
    let fg = rf_win::dock::foreground_root();
    let front = fg == hwnd;
    let down = geo::any_button_down();
    let outside = geo::cursor().is_some_and(|c| geo::outside_click(was_down, down, c, rect, Rect::default()));
    {
        let h = cx.global_mut::<DrawerHost>();
        h.been_front |= front;
        h.mouse_was_down = down;
    }
    if fg != 0 && fg != hwnd && rf_win::dock::fullscreen::is_capture_overlay(fg) {
        return true;
    }
    if outside {
        close(CloseCause::ClickOutside, cx);
        return false;
    }
    let since = opened_at.map_or(0, |t| t.elapsed().as_millis() as u64);
    if geo::lost_foreground(hwnd, fg, been_front || front, since) {
        close(CloseCause::ForegroundLost, cx);
        return false;
    }
    true
}

pub fn close(cause: CloseCause, cx: &mut App) {
    let Some(h) = cx.try_global::<DrawerHost>() else { return };
    let (true, Some(made)) = (h.open, h.made.as_ref()) else { return };
    let (hwnd, handle, previous) = (made.hwnd, made.handle, h.previous);
    let animate = crate::settings::animations();
    {
        let h = cx.global_mut::<DrawerHost>();
        h.open = false;
        h.drawer_id = None;
        h.picking_icon = false;
        h.dragging_item = false;
        h.serial += 1;
        h.watcher = None;
    }
    let _ = handle.update(cx, |v, window, cx| v.on_close(window, cx));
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
            let _ = handle.update(cx, |v, window, cx| v.on_hidden(window, cx));
            super::hover_preview::block(false, cx);
        });
        if restore && let Some(target) = geo::restore_to(previous, fg, hwnd, geo::exists(previous)) {
            geo::give_back(target);
        }
    })
    .detach();
}

// ---------------------------------------------------------------- view

/// Active pointer drag inside the icon strip (vertical reorder or sideways pull-out to dock).
#[derive(Clone, Copy, Debug)]
struct ItemDrag {
    ix: usize,
    origin: Point<Pixels>,
    moved: bool,
    target_ix: usize,
    pull_out: bool,
}

pub struct DrawerView {
    island: Rc<RefCell<IslandGlass>>,
    hwnd: isize,
    popup: Option<PopupGlass>,
    _watch: Option<Task<()>>,
    shown: bool,
    closing: bool,
    anim: Option<(Instant, bool)>,
    focus: FocusHandle,
    mon: MonId,
    drawer: Option<DockDrawer>,
    mode: Mode,
    renaming: bool,
    rename_buf: String,
    hot: Option<usize>,
    drag: Option<ItemDrag>,
    swallow_click: bool,
    /// Cached dock-sized (`44 px`) icons for apps inside the drawer, keyed by `plan::icon_key`.
    app_icons: HashMap<String, Arc<RenderImage>>,
    asked: HashSet<String>,
    _tasks: Vec<Task<()>>,
}

impl DrawerView {
    fn new(island: Rc<RefCell<IslandGlass>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        DrawerView {
            island,
            hwnd: crate::look::window::hwnd_of(window),
            popup: None,
            _watch: None,
            shown: false,
            closing: false,
            anim: None,
            focus: cx.focus_handle(),
            mon: MonId::HOME,
            drawer: None,
            mode: Mode::Apps,
            renaming: false,
            rename_buf: String::new(),
            hot: None,
            drag: None,
            swallow_click: false,
            app_icons: HashMap::new(),
            asked: HashSet::new(),
            _tasks: Vec::new(),
        }
    }

    fn on_open(&mut self, drawer: DockDrawer, mode: Mode, start_rename: bool, mon: MonId, _window: &mut Window, cx: &mut Context<Self>) {
        self.mon = mon;
        self.rename_buf = drawer.name.clone();
        self.mode = if start_rename { Mode::Customize } else { mode };
        self.renaming = start_rename;
        self.drawer = Some(drawer);
        self.hot = None;
        self.drag = None;
        self.swallow_click = false;
        self.shown = true;
        self.closing = false;
        self.anim = Some((Instant::now(), true));
        self._tasks.clear();
        self.asked.clear();
        self.load_app_icons(cx);
        cx.notify();
    }

    fn update_drawer(&mut self, drawer: DockDrawer, cx: &mut Context<Self>) {
        if !self.renaming {
            self.rename_buf = drawer.name.clone();
        }
        let len = drawer.apps.len();
        if self.hot.is_some_and(|i| i >= len) {
            self.hot = None;
        }
        if let Mode::AppActions(ix) = self.mode
            && ix >= len
        {
            self.mode = Mode::Apps;
        }
        self.drawer = Some(drawer);
        self.load_app_icons(cx);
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

    fn on_close(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.closing = true;
        self.drag = None;
        self.anim = Some((Instant::now(), false));
        cx.notify();
    }

    fn on_hidden(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.shown = false;
        self.closing = false;
        self.anim = None;
        self.popup = None;
        self._watch = None;
        self.drawer = None;
        self.renaming = false;
        self.hot = None;
        self.drag = None;
        self._tasks.clear();
        self.asked.clear();
        super::tray_strip::retire(self.app_icons.drain().map(|(_, i)| i).collect(), cx);
        cx.notify();
    }

    fn width(&self) -> f32 {
        match self.mode {
            Mode::Apps => {
                if self.drawer.as_ref().is_some_and(|d| d.apps.is_empty()) {
                    EMPTY_WIDTH
                } else {
                    APPS_WIDTH
                }
            }
            Mode::AppActions(_) => ACTIONS_WIDTH,
            Mode::Customize => CUSTOMIZE_WIDTH,
        }
    }

    fn height(&self) -> f32 {
        match self.mode {
            Mode::Apps => {
                let count = self.drawer.as_ref().map_or(0, |d| d.apps.len());
                if count == 0 {
                    2.0 * PAD + EMPTY_H + FOOTER_H
                } else {
                    let vis = count.min(MAX_VISIBLE_APPS);
                    let list_h = vis as f32 * TILE_SIZE + vis.saturating_sub(1) as f32 * TILE_GAP;
                    2.0 * PAD + list_h + TILE_GAP + FOOTER_H
                }
            }
            Mode::AppActions(ix) => {
                let count = self.drawer.as_ref().map_or(0, |d| d.apps.len());
                let move_rows = usize::from(ix > 0) + usize::from(ix + 1 < count);
                // Header + sep + Open + move_rows + Return to dock + Unpin + sep + Back
                2.0 * PAD + HEADER_H + SEPARATOR_H + ACTION_ROW_H * (3 + move_rows) as f32 + SEPARATOR_H + ACTION_ROW_H
            }
            Mode::Customize => {
                let has_custom = self.drawer.as_ref().is_some_and(|d| matches!(d.icon, IconSource::File(_)));
                2.0 * PAD
                    + HEADER_H
                    + SEPARATOR_H
                    + 24.0
                    + 84.0
                    + ACTION_ROW_H
                    + if has_custom { ACTION_ROW_H } else { 0.0 }
                    + SEPARATOR_H
                    + ACTION_ROW_H * 3.0
            }
        }
    }

    fn size(&self) -> (f32, f32) {
        (self.width(), self.height())
    }

    fn load_app_icons(&mut self, cx: &mut Context<Self>) {
        let Some(drawer) = self.drawer.as_ref() else { return };
        // Load at crisp dock icon size (`ICON_SIZE * unit`) so icons look just as sharp as on the dock itself.
        let px = (ICON_SIZE * host::env_on(self.mon, cx).unit()).ceil() as u32;
        let wanted: Vec<(String, Vec<IconSource>)> = drawer
            .apps
            .iter()
            .filter_map(|app| {
                let chain = app.icon_chain();
                let key = plan::icon_key(chain.first()?);
                (!self.asked.contains(&key)).then_some((key, chain))
            })
            .collect();
        for (key, chain) in wanted {
            if !self.asked.insert(key.clone()) {
                continue;
            }
            let task = cx.spawn(async move |this, cx| {
                let bgra = cx.background_executor().spawn(async move { icons::load_bgra(&chain, px) }).await;
                let img = bgra.and_then(icons::to_image);
                let _ = this.update(cx, |me, cx| {
                    if let Some(img) = img {
                        me.app_icons.insert(key, img);
                        cx.notify();
                    }
                });
            });
            self._tasks.push(task);
        }
    }

    fn live(&self) -> bool {
        self.shown && !self.closing
    }

    fn commit_rename(&mut self, cx: &mut Context<Self>) {
        self.renaming = false;
        let trimmed = self.rename_buf.trim().to_string();
        if let Some(d) = self.drawer.as_mut()
            && !trimmed.is_empty()
            && trimmed != d.name
        {
            d.name = trimmed.clone();
            super::own_pins::rename_drawer(d.id.clone(), trimmed, cx);
        }
        cx.notify();
    }

    fn launch_app(&mut self, ix: usize, new_instance: bool, cx: &mut Context<Self>) {
        if !self.live() {
            return;
        }
        let Some(app) = self.drawer.as_ref().and_then(|d| d.apps.get(ix)).cloned() else { return };
        let wish = super::open_here::wish(self.mon, &app, cx);
        if new_instance {
            super::actions::middle_click_app(&app, wish);
        } else {
            let action = super::actions::click_action(&app, cx);
            super::actions::click_app_reporting(&app, action, wish, |_| {});
        }
        self.closing = true;
        cx.defer(|cx| close(CloseCause::Chosen, cx));
    }

    fn pick_custom_icon(&mut self, cx: &mut Context<Self>) {
        let Some(drawer_id) = self.drawer.as_ref().map(|d| d.id.clone()) else { return };
        let title = t!("Çekmece simgesi seç").to_string();
        let filter_name = t!("Resim dosyaları").to_string();
        let (tx, rx) = futures::channel::oneshot::channel();
        set_picking_icon(true, cx);
        rf_win::sta::run(move |owner| {
            let filters = [(filter_name.as_str(), "*.ico;*.png;*.jpg;*.jpeg;*.webp;*.bmp;*.gif")];
            let picked = rf_win::dialogs::pick(owner, &title, rf_win::dialogs::Pick::File { filters: &filters });
            let _ = tx.send(picked);
        });
        cx.spawn(async move |this, cx| {
            let picked = rx.await.ok().flatten();
            cx.update(|cx| {
                set_picking_icon(false, cx);
                if let Some(path) = picked {
                    let _ = this.update(cx, |me, cx| {
                        if let Some(d) = me.drawer.as_mut() {
                            d.icon = IconSource::File(path.clone());
                        }
                        super::own_pins::set_drawer_icon(drawer_id, IconRec::File { path }, cx);
                        cx.notify();
                    });
                    resize_open(cx);
                }
            });
        })
        .detach();
    }

    fn switch_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        self.hot = None;
        self.drag = None;
        cx.notify();
        cx.defer(|cx| resize_open(cx));
    }

    fn begin_item_press(&mut self, ix: usize, pos: Point<Pixels>, cx: &mut Context<Self>) {
        self.swallow_click = false;
        self.drag = Some(ItemDrag { ix, origin: pos, moved: false, target_ix: ix, pull_out: false });
        cx.notify();
    }

    fn move_item_drag(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(mut d) = self.drag else { return };
        let count = self.drawer.as_ref().map_or(0, |dr| dr.apps.len());
        if count == 0 {
            return;
        }
        let dx = f32::from(pos.x - d.origin.x);
        let dy = f32::from(pos.y - d.origin.y);
        if !d.moved && (dx * dx + dy * dy).sqrt() > DRAG_THRESHOLD {
            d.moved = true;
            self.swallow_click = true;
            set_dragging_item(true, cx);
        }
        if d.moved {
            let x = f32::from(pos.x);
            let y = f32::from(pos.y);
            d.pull_out = x < -8.0 || x > APPS_WIDTH + 8.0;
            let step = TILE_SIZE + TILE_GAP;
            let raw = ((y - PAD) / step).floor() as isize;
            d.target_ix = raw.clamp(0, count.saturating_sub(1) as isize) as usize;
            self.drag = Some(d);
            cx.notify();
        }
    }

    fn end_item_drag(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.drag.take() else { return };
        if !d.moved {
            return;
        }
        set_dragging_item(false, cx);
        let Some(drawer_id) = self.drawer.as_ref().map(|dr| dr.id.clone()) else { return };
        if d.pull_out {
            super::own_pins::remove_from_drawer(drawer_id, d.ix, true, cx);
        } else if d.target_ix != d.ix {
            super::own_pins::reorder_drawer_item(drawer_id, d.ix, d.target_ix, cx);
        }
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        if !self.live() {
            return;
        }
        let key = ev.keystroke.key.as_str();
        if self.renaming {
            match key {
                "enter" => self.commit_rename(cx),
                "escape" => {
                    self.renaming = false;
                    if let Some(d) = self.drawer.as_ref() {
                        self.rename_buf = d.name.clone();
                    }
                    cx.notify();
                }
                "backspace" => {
                    self.rename_buf.pop();
                    cx.notify();
                }
                _ => {
                    if !ev.keystroke.modifiers.control && !ev.keystroke.modifiers.alt
                        && let Some(ch) = ev.keystroke.key_char.as_deref()
                    {
                        for c in ch.chars().filter(|c| !c.is_control()) {
                            if self.rename_buf.chars().count() < 40 {
                                self.rename_buf.push(c);
                            }
                        }
                        cx.notify();
                    }
                }
            }
            return;
        }
        match key {
            "escape" => {
                if self.mode != Mode::Apps {
                    self.switch_mode(Mode::Apps, cx);
                } else {
                    self.closing = true;
                    cx.defer(|cx| close(CloseCause::Escape, cx));
                }
            }
            "f2" => {
                self.renaming = true;
                self.switch_mode(Mode::Customize, cx);
            }
            "enter" | "space" if self.mode == Mode::Apps => {
                if let Some(ix) = self.hot {
                    self.launch_app(ix, false, cx);
                }
            }
            "down" | "up" | "home" | "end" if self.mode == Mode::Apps => {
                let n = self.drawer.as_ref().map_or(0, |d| d.apps.len());
                if n == 0 {
                    return;
                }
                self.hot = Some(match key {
                    "home" => 0,
                    "end" => n - 1,
                    "down" => self.hot.map_or(0, |i| (i + 1) % n),
                    _ => self.hot.map_or(n - 1, |i| (i + n - 1) % n),
                });
                cx.notify();
            }
            _ => {}
        }
    }
}

impl Render for DrawerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.shown {
            return div().size_full().into_any_element();
        }
        let Some(drawer) = self.drawer.clone() else {
            return div().size_full().into_any_element();
        };
        let (pal, _) = host::frame_palette(&self.island, window);
        let dark = pal.mix < 0.5;
        let fill = glass_watch::dock_panel_fill(dark, self.popup.as_ref().is_none_or(|g| g.fallback()));
        let frame = match self.anim {
            Some((t, opening)) => geo::frame(t.elapsed().as_millis() as u32, opening, crate::settings::animations()),
            None => geo::Frame { opacity: 1.0, drop_px: 0.0, done: true },
        };
        if !frame.done {
            window.request_animation_frame();
        }
        let hover = pal.hover_fill().hsla();
        let field = pal.field_fill().hsla();
        let text = pal.text().hsla();
        let secondary = pal.text_secondary().hsla();
        let line = pal.separator().hsla();
        let accent: Hsla = gpui::rgb(cx.try_global::<super::look::Env>().map_or(0x0078D4, |e| e.accent)).into();
        let drawer_glyph = builtin_icon(&drawer.icon).unwrap_or(L::Folder);
        let drawer_id = drawer.id.clone();

        let sep = || div().h(px(SEPARATOR_H)).flex_shrink_0().flex().items_center().px(px(10.)).child(div().h(px(1.)).w_full().bg(line));
        let action_row = |id_str: &'static str, glyph: L, label: &'static str| {
            h_flex()
                .id(id_str)
                .h(px(ACTION_ROW_H))
                .flex_shrink_0()
                .px(px(10.))
                .gap(px(10.))
                .items_center()
                .rounded(px(6.))
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .child(Icon::new(glyph).size(icon::MD).text_color(text))
                .child(div().flex_1().min_w_0().truncate().child(label))
        };

        let content: AnyElement = match self.mode {
            Mode::Apps => {
                let mut col = v_flex().size_full().p(px(PAD)).items_center().opacity(frame.opacity).mt(px(frame.drop_px));
                if drawer.apps.is_empty() {
                    col = col.child(
                        div()
                            .h(px(EMPTY_H))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_center()
                            .text_size(px(12.))
                            .text_color(secondary)
                            .child(t!("Uygulamaları buraya sürükleyin veya bir uygulamaya sağ tıklayıp çekmeceye ekleyin.")),
                    );
                } else {
                    let count = drawer.apps.len();
                    let vis = count.min(MAX_VISIBLE_APPS);
                    let list_h = vis as f32 * TILE_SIZE + vis.saturating_sub(1) as f32 * TILE_GAP;
                    let drag = self.drag.filter(|d| d.moved);
                    let mut list = v_flex().id("drawer-icon-strip").w_full().h(px(list_h)).gap(px(TILE_GAP)).items_center().overflow_y_scroll();
                    for (ix, app) in drawer.apps.iter().enumerate() {
                        let key = app.icon_chain().first().map(plan::icon_key);
                        let pic = key.as_deref().and_then(|k| self.app_icons.get(k)).cloned();
                        let picture: AnyElement = match pic {
                            Some(img) => gpui::img(img).size(px(ICON_SIZE)).into_any_element(),
                            None => div()
                                .size(px(ICON_SIZE))
                                .rounded(px(ICON_SIZE * 0.24))
                                .bg(pal.placeholder_fill().hsla())
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(ICON_SIZE * 0.45))
                                .child(plan::initial(&app.name))
                                .into_any_element(),
                        };
                        let hot = self.hot == Some(ix);
                        let running = app.running();
                        let active = app.active;
                        let is_dragged = drag.is_some_and(|d| d.ix == ix);
                        let is_drop_target = drag.is_some_and(|d| !d.pull_out && d.target_ix == ix && d.ix != ix);
                        let pulling_out = is_dragged && drag.is_some_and(|d| d.pull_out);
                        list = list.child(
                            div()
                                .id(("drawer-app", ix))
                                .relative()
                                .w(px(TILE_SIZE))
                                .h(px(TILE_SIZE))
                                .flex_shrink_0()
                                .rounded(px(12.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .when(hot && !is_dragged, move |d| d.bg(hover))
                                .when(is_drop_target, move |d| d.border_2().border_color(accent).bg(accent.opacity(0.16)))
                                .when(pulling_out, |d| d.opacity(0.35))
                                .when(is_dragged && !pulling_out, |d| d.opacity(0.65))
                                .child(picture)
                                // Subtle running indicator dot matching the dock's visual language
                                .when(running, move |d| {
                                    let dot_c = if active { accent } else { secondary };
                                    let dot_w = if active { 12.0 } else { 5.0 };
                                    d.child(div().absolute().bottom(px(1.5)).left(px((TILE_SIZE - dot_w) / 2.0)).w(px(dot_w)).h(px(3.0)).rounded_full().bg(dot_c))
                                })
                                .on_hover(cx.listener(move |this, on: &bool, _, cx| {
                                    if *on {
                                        this.hot = Some(ix);
                                    } else if this.hot == Some(ix) {
                                        this.hot = None;
                                    } else {
                                        return;
                                    }
                                    cx.notify();
                                }))
                                .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                    this.begin_item_press(ix, ev.position, cx);
                                }))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if std::mem::take(&mut this.swallow_click) {
                                        return;
                                    }
                                    this.launch_app(ix, false, cx);
                                }))
                                .on_mouse_up(MouseButton::Middle, cx.listener(move |this, _, _, cx| this.launch_app(ix, true, cx)))
                                .on_mouse_up(MouseButton::Right, cx.listener(move |this, _, _, cx| this.switch_mode(Mode::AppActions(ix), cx))),
                        );
                    }
                    col = col.child(list).child(div().h(px(TILE_GAP)).flex_shrink_0());
                }
                // Discreet customize pill at the bottom of the icon strip
                col = col.child(
                    div()
                        .id("drawer-open-customize")
                        .w(px(TILE_SIZE))
                        .h(px(FOOTER_H))
                        .flex_shrink_0()
                        .rounded(px(8.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .child(Icon::new(L::Ellipsis).size(px(15.)).text_color(secondary))
                        .on_click(cx.listener(|this, _, _, cx| this.switch_mode(Mode::Customize, cx))),
                );
                col.into_any_element()
            }
            Mode::AppActions(ix) => {
                let count = drawer.apps.len();
                let Some(app) = drawer.apps.get(ix) else {
                    return div().size_full().into_any_element();
                };
                let key = app.icon_chain().first().map(plan::icon_key);
                let pic = key.as_deref().and_then(|k| self.app_icons.get(k)).cloned();
                let lead: AnyElement = match pic {
                    Some(img) => gpui::img(img).size(px(20.)).rounded(px(4.)).into_any_element(),
                    None => Icon::new(L::Play).size(icon::MD).text_color(text).into_any_element(),
                };
                let id_up = drawer_id.clone();
                let id_down = drawer_id.clone();
                let id_out = drawer_id.clone();
                let id_unpin = drawer_id.clone();
                v_flex()
                    .size_full()
                    .p(px(PAD))
                    .opacity(frame.opacity)
                    .mt(px(frame.drop_px))
                    .child(
                        h_flex()
                            .h(px(HEADER_H))
                            .flex_shrink_0()
                            .px(px(10.))
                            .gap(px(9.))
                            .items_center()
                            .child(lead)
                            .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(app.name.clone())),
                    )
                    .child(sep())
                    .child(action_row("drawer-act-open", L::Play, t!("Yeni örnek aç")).on_click(cx.listener(move |this, _, _, cx| this.launch_app(ix, true, cx))))
                    .when(ix > 0, |c| {
                        c.child(action_row("drawer-act-up", L::ArrowUp, t!("Yukarı taşı")).on_click(cx.listener(move |this, _, _, cx| {
                            super::own_pins::reorder_drawer_item(id_up.clone(), ix, ix - 1, cx);
                            this.switch_mode(Mode::Apps, cx);
                        })))
                    })
                    .when(ix + 1 < count, |c| {
                        c.child(action_row("drawer-act-down", L::ArrowDown, t!("Aşağı taşı")).on_click(cx.listener(move |this, _, _, cx| {
                            super::own_pins::reorder_drawer_item(id_down.clone(), ix, ix + 1, cx);
                            this.switch_mode(Mode::Apps, cx);
                        })))
                    })
                    .child(action_row("drawer-act-out", L::ArrowUpRight, t!("Dock'a geri çıkar")).on_click(cx.listener(move |this, _, _, cx| {
                        super::own_pins::remove_from_drawer(id_out.clone(), ix, true, cx);
                        this.switch_mode(Mode::Apps, cx);
                    })))
                    .child(action_row("drawer-act-unpin", L::PinOff, t!("Dock'tan kaldır")).on_click(cx.listener(move |this, _, _, cx| {
                        super::own_pins::remove_from_drawer(id_unpin.clone(), ix, false, cx);
                        this.switch_mode(Mode::Apps, cx);
                    })))
                    .child(sep())
                    .child(action_row("drawer-act-back", L::ArrowLeft, t!("Geri")).on_click(cx.listener(|this, _, _, cx| this.switch_mode(Mode::Apps, cx))))
                    .into_any_element()
            }
            Mode::Customize => {
                let header = h_flex()
                    .h(px(HEADER_H))
                    .flex_shrink_0()
                    .px(px(8.))
                    .gap(px(8.))
                    .items_center()
                    .child(Icon::new(drawer_glyph).size(icon::MD).text_color(accent))
                    .child(if self.renaming {
                        let shown_text = if self.rename_buf.is_empty() {
                            t!("Çekmece adı").to_string()
                        } else {
                            format!("{}|", self.rename_buf)
                        };
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .h(px(26.))
                            .px(px(7.))
                            .rounded(px(5.))
                            .bg(field)
                            .border_1()
                            .border_color(accent)
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.))
                                    .text_color(if self.rename_buf.is_empty() { secondary } else { text })
                                    .child(shown_text),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .id("drawer-title")
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .child(drawer.name.clone())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.renaming = true;
                                cx.notify();
                            }))
                            .into_any_element()
                    })
                    .child(if self.renaming {
                        div()
                            .id("drawer-rename-ok")
                            .w(px(26.))
                            .h(px(26.))
                            .rounded(px(5.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .child(Icon::new(L::Check).size(icon::SM).text_color(accent))
                            .on_click(cx.listener(|this, _, _, cx| this.commit_rename(cx)))
                            .into_any_element()
                    } else {
                        div()
                            .id("drawer-rename-btn")
                            .w(px(26.))
                            .h(px(26.))
                            .rounded(px(5.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .child(Icon::new(L::Pencil).size(px(13.)).text_color(secondary))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.renaming = true;
                                cx.notify();
                            }))
                            .into_any_element()
                    });

                let current_builtin = match &drawer.icon {
                    IconSource::Shell(s) => Some(s.as_str()),
                    _ => None,
                };
                let has_custom = matches!(drawer.icon, IconSource::File(_));
                let mut row1 = h_flex().gap(px(6.)).justify_between();
                let mut row2 = h_flex().gap(px(6.)).justify_between();
                for (i, &(token, glyph)) in DRAWER_ICONS.iter().enumerate() {
                    let selected = current_builtin == Some(token);
                    let id = drawer_id.clone();
                    let btn = div()
                        .id(("drawer-ico", i))
                        .w(px(44.))
                        .h(px(34.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .bg(if selected { accent.opacity(0.22) } else { field })
                        .when(selected, move |d| d.border_1().border_color(accent))
                        .hover(move |s| s.bg(hover))
                        .child(Icon::new(glyph).size(px(16.)).text_color(if selected { accent } else { text }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let icon = IconRec::Shell { name: token.into() };
                            if let Some(d) = this.drawer.as_mut() {
                                d.icon = IconSource::Shell(token.into());
                            }
                            super::own_pins::set_drawer_icon(id.clone(), icon, cx);
                            cx.notify();
                            cx.defer(|cx| resize_open(cx));
                        }));
                    if i < 5 {
                        row1 = row1.child(btn);
                    } else {
                        row2 = row2.child(btn);
                    }
                }
                let id_reset = drawer_id.clone();
                let id_ungroup = drawer_id.clone();
                let id_delete = drawer_id.clone();
                v_flex()
                    .size_full()
                    .p(px(PAD))
                    .opacity(frame.opacity)
                    .mt(px(frame.drop_px))
                    .child(header)
                    .child(sep())
                    .child(div().h(px(24.)).px(px(10.)).flex().items_center().text_size(px(11.)).text_color(secondary).child(t!("Çekmece simgesi")))
                    .child(v_flex().px(px(10.)).py(px(4.)).gap(px(6.)).child(row1).child(row2))
                    .child(action_row("drawer-pick-img", L::Image, t!("Özel simge dosyası seç…")).on_click(cx.listener(|this, _, _, cx| this.pick_custom_icon(cx))))
                    .when(has_custom, |col| {
                        col.child(action_row("drawer-reset-img", L::RotateCcw, t!("Varsayılan simgeye dön")).on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(d) = this.drawer.as_mut() {
                                d.icon = IconSource::Shell(DRAWER_ICON_DEFAULT.into());
                            }
                            super::own_pins::set_drawer_icon(id_reset.clone(), IconRec::Shell { name: DRAWER_ICON_DEFAULT.into() }, cx);
                            cx.notify();
                            cx.defer(|cx| resize_open(cx));
                        })))
                    })
                    .child(sep())
                    .child(action_row("drawer-open-apps", L::FolderOpen, t!("Çekmeceyi aç")).on_click(cx.listener(|this, _, _, cx| this.switch_mode(Mode::Apps, cx))))
                    .child(action_row("drawer-ungroup", L::FolderOutput, t!("Çekmeceyi dağıt (uygulamalar Dock'a döner)")).on_click(cx.listener(move |this, _, _, cx| {
                        super::own_pins::delete_drawer(id_ungroup.clone(), true, cx);
                        this.closing = true;
                        cx.defer(|cx| close(CloseCause::Chosen, cx));
                    })))
                    .child(action_row("drawer-delete", L::Trash, t!("Çekmeceyi sil")).on_click(cx.listener(move |this, _, _, cx| {
                        super::own_pins::delete_drawer(id_delete.clone(), false, cx);
                        this.closing = true;
                        cx.defer(|cx| close(CloseCause::Chosen, cx));
                    })))
                    .into_any_element()
            }
        };

        div()
            .size_full()
            .bg(fill)
            .text_size(px(13.))
            .text_color(text)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| this.on_key(ev, cx)))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if ev.pressed_button == Some(MouseButton::Left) {
                    this.move_item_drag(ev.position, cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_item_drag(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_item_drag(cx)))
            .child(content)
            .into_any_element()
    }
}
