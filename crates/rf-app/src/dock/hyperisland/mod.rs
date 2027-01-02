//! HyperIsland: a capsule that rises out of the middle island's top edge for a moment when something happens on the PC (the volume,
//! the brightness, the music, a headset, the charger, the keyboard language, a drive that may be pulled out), like the iPhone's
//! Dynamic Island. Design: notes/design/2026-12-13-hyperisland.md; the rules (what shows, how long, which form, what size) are
//! `rf_win::dock::hyperisland`.
//!
//! HOW IT IS SHOWN. The capsule is as wide as what it says (`rules::content_width`) and stands centred just above the middle
//! island, never over its icons. It grows out of a small pill on the island's top edge and changes size on a spring (another alert,
//! the expanded form, a longer song title): one window per Dock, as large as the largest capsule, whose glass is a SHAPE that moves
//! (as a growing panel's) and whose region is the capsule, so a click beside it goes to whatever lies below. (A first version grew
//! the whole middle island: the glass could never be narrower than the island, and a volume bar was lost in it.) In full screen
//! (the Dock hidden) the same capsule stands at the bottom of the monitor. The window is never activated in its compact form; a
//! click opens the expanded form, which takes the keyboard so that Escape puts it back.
//!
//! WHAT RUNS. Nothing while nothing is shown: one timer to the model's next deadline, frames only while the capsule moves.

pub(crate) mod open;
pub(crate) mod sources;
mod view;

use std::time::Duration;

use gpui::*;
use rf_win::dock::hyperisland::{self as rules, Activity, Form, Island};
use rf_win::dock::hyperisland::notice::{Action, Notice};
use rf_win::dock::layout::{DockEdge, Rect};
use rf_win::dock::panel as geo;

use super::backdrop;
use super::host::{self, Kind};

pub use view::HyperView;

/// What can happen to HyperIsland.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Something happened: it takes the compact place.
    Push(Activity),
    /// Something goes on (a running operation's progress): it keeps its place (`Island::update`).
    Update(Activity),
    /// The double click: the next activity comes round (closed included).
    Cycle,
    /// The click: the compact activity opens.
    Expand,
    /// Escape or a click elsewhere: the expanded form is put back.
    Collapse,
    /// The playing track's cover came or changed: only drawn again.
    Cover,
    /// The media session changed with nothing to announce: a live activity says the new state (`Island::refresh`).
    Refresh(Activity),
}

/// Which alerts HyperIsland listens to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Off,
    /// As the Windows shell without Explorer (which draws Windows' own volume bar), show only volume changes when HyperIsland is off.
    VolumeOnly,
    Full,
}

/// Pure: what mode HyperIsland should run in for these settings and shell mode.
pub(crate) fn want_mode(dock_hyperisland: bool, shell_volume_indicator: bool, desktop_only: bool, shell_mode: Option<rf_win::shellhost::ShellMode>) -> Mode {
    if desktop_only {
        Mode::Off
    } else if dock_hyperisland {
        Mode::Full
    } else if shell_volume_indicator && shell_mode == Some(rf_win::shellhost::ShellMode::Shell) {
        Mode::VolumeOnly
    } else {
        Mode::Off
    }
}

struct Hyper {
    mode: Mode,
    window: WindowHandle<HyperView>,
    hwnd: isize,
    model: Island,
    notice_id: usize,
    /// The window is on the screen (or on its way out).
    shown: bool,
    /// The closing motion is running: the window is hidden when it ends.
    closing: bool,
    timer: Option<Task<()>>,
    hide: Option<Task<()>>,
    /// The alerts' sources (dropped with HyperIsland: nothing is watched while it is off).
    _sources: Option<sources::Sources>,
    /// The window's rectangle (screen device px): the box the capsule moves in.
    frame: Rect,
    /// The capsule's motion (screen device px) and the scale of its monitor.
    motion: Motion,
    scale: f32,
    /// The monitor it stands on (another monitor: it rises anew there).
    mon: Option<host::MonId>,
    /// The dock's edge it stands beside (the bottom in full screen, whatever the dock's edge).
    edge: DockEdge,
}

impl Global for Hyper {}

fn hyper_mut(cx: &mut App) -> Option<&mut Hyper> {
    if cx.has_global::<Hyper>() { Some(cx.global_mut::<Hyper>()) } else { None }
}

/// The size the last read settings had: a change to it (the slider in Settings) shows the capsule at the new size, so the shape is
/// seen while it is chosen. `u8::MAX`: nothing read yet (a start shows no preview).
static LAST_SIZE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(u8::MAX);

/// The place the last read settings had: a change to it shows the capsule there at once (the place row's preview).
static LAST_PLACE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(u8::MAX);

/// What the size and place rows last sent on the pipe while their file still lags behind (`u8::MAX`: nothing): the capsule follows
/// these, so a drag is seen at once and a file that arrives meanwhile does not jump it back to the step before.
static LIVE_SIZE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(u8::MAX);
static LIVE_PLACE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(u8::MAX);
/// The stamp of the newest live message, so a step that arrives after a newer one is dropped.
static LIVE_STAMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A step of the size or place row, sent on the pipe while the file is still being written: the capsule is shown at the value at
/// once (the row's preview) and the Dock follows it until the file says the same.
pub(crate) fn on_live(m: super::control::HyperMsg, cx: &mut App) {
    if LIVE_STAMP.load(std::sync::atomic::Ordering::Relaxed) > m.stamp {
        return;
    }
    LIVE_STAMP.store(m.stamp, std::sync::atomic::Ordering::Relaxed);
    if !cx.has_global::<Hyper>() {
        return;
    }
    LIVE_SIZE.store(m.size.min(3), std::sync::atomic::Ordering::Relaxed);
    LIVE_PLACE.store(m.place.min(4), std::sync::atomic::Ordering::Relaxed);
    // (the file that follows carries the same value: it is not a new one, and must not start the preview again)
    LAST_SIZE.store(m.size.min(3), std::sync::atomic::Ordering::Relaxed);
    LAST_PLACE.store(m.place.min(4), std::sync::atomic::Ordering::Relaxed);
    rules::set_zoom(rules::size_zoom(m.size.min(3)));
    preview(m.size.min(3), m.place.min(4), cx);
}

/// The settings were read (at the Dock's start, and whenever the file is read again): HyperIsland starts or stops with its switch.
pub(crate) fn on_settings(cx: &mut App) {
    let size = cx.try_global::<crate::settings::Settings>().map_or(1, |s| s.dock_hyperisland_size.min(3));
    let place = cx.try_global::<crate::settings::Settings>().map_or(0, |s| s.dock_hyperisland_place.min(rules::PLACE_RIGHT));
    // the file catches up with a row that was dragged: at the value it carries, the live step is done with
    let live_size = LIVE_SIZE.load(std::sync::atomic::Ordering::Relaxed);
    let live_place = LIVE_PLACE.load(std::sync::atomic::Ordering::Relaxed);
    if live_size == size {
        LIVE_SIZE.store(u8::MAX, std::sync::atomic::Ordering::Relaxed);
    }
    if live_place == place {
        LIVE_PLACE.store(u8::MAX, std::sync::atomic::Ordering::Relaxed);
    }
    let dragging = LIVE_SIZE.load(std::sync::atomic::Ordering::Relaxed) != u8::MAX || LIVE_PLACE.load(std::sync::atomic::Ordering::Relaxed) != u8::MAX;
    // what is drawn: the live value while the file lags, else the file's
    let shown_size = match LIVE_SIZE.load(std::sync::atomic::Ordering::Relaxed) {
        u8::MAX => size,
        live => live,
    };
    let shown_place = match LIVE_PLACE.load(std::sync::atomic::Ordering::Relaxed) {
        u8::MAX => place,
        live => live,
    };
    rules::set_zoom(rules::size_zoom(shown_size));
    let last = LAST_SIZE.swap(shown_size, std::sync::atomic::Ordering::Relaxed);
    let last_place = LAST_PLACE.swap(shown_place, std::sync::atomic::Ordering::Relaxed);
    let want = cx.try_global::<crate::settings::Settings>().map_or(Mode::Off, |s| want_mode(s.dock_hyperisland, s.shell_volume_indicator, s.desktop_only, crate::shell::live::current()));
    sources::set_lock_keys(want == Mode::Full && cx.try_global::<crate::settings::Settings>().is_some_and(|s| s.dock_hyperisland_lock_keys));
    match (want, cx.try_global::<Hyper>().map(|h| h.mode)) {
        (Mode::Off, Some(_)) => stop(cx),
        (Mode::Off, None) => {}
        (mode, Some(cur)) if cur == mode => {}
        (mode, Some(_)) => {
            stop(cx);
            start(mode, cx);
        }
        (mode, None) => start(mode, cx),
    }
    // (the size and place rows' preview: the value moved and the Dock was already running; a drag in progress has its own)
    if want != Mode::Off && cx.has_global::<Hyper>() && !dragging && preview_wanted(last, last_place, shown_size, shown_place) {
        preview(shown_size, shown_place, cx);
    }
}

/// Whether a read of the settings came after a value the user moved: not the first read (`last` unset) and not the same values.
/// Pure, so the preview's rule is pinned without a window.
fn preview_wanted(last_size: u8, last_place: u8, size: u8, place: u8) -> bool {
    last_size != u8::MAX && (last_size != size || last_place != place)
}

/// Shows the capsule at the size Settings' slider gives it, so a drag is seen while it happens: an add-on-shaped notice of two lines,
/// replaced as the value moves (the same kind keeps the place and grows on its spring).
fn preview(size: u8, place: u8, cx: &mut App) {
    let percent = (rules::size_zoom(size) * 100.0).round() as u8;
    let notice = Notice {
        v: 1,
        app: "rustyfiles".into(),
        title: place_label(place),
        subtitle: Some(format!("{percent}%")),
        icon: rf_win::dock::hyperisland::notice::Icon::Info,
        open: None,
        actions: Vec::new(),
        ms: 2500,
    };
    apply(Event::Push(Activity::AddOn(notice)), cx);
}

/// The place's name in the user's language, as the Settings row's choices read it.
fn place_label(place: u8) -> String {
    match place {
        rules::PLACE_TOP => crate::t!("Üst kenar"),
        rules::PLACE_BOTTOM => crate::t!("Alt kenar"),
        rules::PLACE_LEFT => crate::t!("Sol kenar"),
        rules::PLACE_RIGHT => crate::t!("Sağ kenar"),
        _ => crate::t!("Dock'un üstünde"),
    }
    .to_string()
}

/// The window's size, logical px: the widest capsule (with its circle) and the tallest expanded form, so that it never resizes while
/// the capsule moves.
fn frame_size() -> (f32, f32) {
    let w = (rules::MAX_W + rules::GAP + rules::MINIMAL_D).max(rules::EXPANDED_W) + 8.0;
    let h = rules::expanded_height(rules::Kind::Music).max(rules::expanded_height(rules::Kind::Headset)) + 8.0;
    (w * rules::zoom(), h * rules::zoom())
}

/// Starts HyperIsland in `mode` (when it is not running).
fn start(mode: Mode, cx: &mut App) {
    if cx.has_global::<Hyper>() {
        return;
    }
    let Some((scale, _)) = host::monitor_work(cx) else { return };
    let near = host::visible_glass_rect(Kind::Middle, cx).unwrap_or(Rect::new(0, 0, 1, 1));
    let Some(window) = super::popup_win::open_hidden(frame_size(), None, near, scale, |cx| apply(Event::Collapse, cx), |window, cx| HyperView::new(window, cx), cx) else {
        return;
    };
    let hwnd = window.read_with(cx, |v, _| v.hwnd()).unwrap_or(0);
    let none = Rect::new(0, 0, 0, 0);
    cx.set_global(Hyper {
        mode,
        window,
        hwnd,
        model: Island::new(),
        notice_id: 0,
        shown: false,
        closing: false,
        timer: None,
        hide: None,
        _sources: None,
        frame: none,
        motion: Motion::instant(none, none),
        scale,
        mon: None,
        edge: DockEdge::Bottom,
    });
    let started = sources::start(cx, mode == Mode::VolumeOnly);
    if let Some(h) = hyper_mut(cx) {
        h._sources = Some(started);
    }
    log::info!("hyperisland: started ({mode:?})");
}

/// Stops HyperIsland (the switch turned off, the Dock closing): the window goes.
pub(super) fn stop(cx: &mut App) {
    if !cx.has_global::<Hyper>() {
        return;
    }
    let h = cx.remove_global::<Hyper>();
    let _ = h.window.update(cx, |_, window, _| window.remove_window());
    log::info!("hyperisland: stopped");
}

/// Previous, play / pause or next (the expanded music form).
pub(crate) fn transport(t: rf_win::sysstatus::media::Transport, cx: &App) {
    if let Some(s) = cx.try_global::<Hyper>().and_then(|h| h._sources.as_ref()) {
        s.transport(t);
    }
}

/// The next program that has a media session (the expanded music form's program line).
pub(crate) fn next_source(cx: &App) {
    if let Some(s) = cx.try_global::<Hyper>().and_then(|h| h._sources.as_ref()) {
        s.next_source();
    }
}

/// A jump within the track (the expanded music form's bar).
pub(crate) fn seek(ms: u64, cx: &App) {
    if let Some(s) = cx.try_global::<Hyper>().and_then(|h| h._sources.as_ref()) {
        s.seek(ms);
    }
}

/// Whether a double click on the middle island's empty glass goes to HyperIsland: it has something, shown or closed by the user.
pub(crate) fn takes_double_click(cx: &App) -> bool {
    cx.try_global::<Hyper>().is_some_and(|h| h.model.has_live())
}

/// The activities and the form now, for the view.
pub(crate) fn model(cx: &App) -> Option<&Island> {
    cx.try_global::<Hyper>().map(|h| &h.model)
}

/// Where the capsule is now, in the window's logical px (x, y, w, h), whether it is still moving, and the window's scale.
pub(crate) fn capsule_now(cx: &App) -> Option<([f32; 4], bool, f32)> {
    let h = cx.try_global::<Hyper>().filter(|h| h.shown)?;
    let now = backdrop::now_ms();
    let r = h.motion.at(now);
    let s = h.scale.max(0.1);
    let x = (r.left - h.frame.left) as f32 / s;
    let y = (r.top - h.frame.top) as f32 / s;
    Some(([x, y, r.width() as f32 / s, r.height() as f32 / s], !h.motion.done(now), s))
}

/// Whether the monitor HyperIsland would target is currently in full screen, without changing the active monitor (issue 4747).
fn target_is_fullscreen(cx: &App) -> bool {
    let docks: Vec<(host::MonId, Rect)> = host::dock_monitors(cx).into_iter().map(|(m, info)| (m, info.rect)).collect();
    let rects: Vec<Rect> = docks.iter().map(|(_, r)| *r).collect();
    let primary = docks.iter().find(|(m, _)| m.is_home()).or(docks.first()).map(|(_, r)| *r).unwrap_or(Rect::new(0, 0, 1, 1));
    let target_mon = rules::target_monitor(rf_win::dock::fullscreen::foreground().map(|f| f.rect), &rects, primary);
    let mon = docks.iter().find(|(_, r)| *r == target_mon).map_or_else(|| host::active(cx), |(m, _)| *m);
    host::is_fullscreen_on(mon, cx)
}

/// Something happened (from the sources, the islands, the view).
pub fn apply(event: Event, cx: &mut App) {
    if cx.try_global::<Hyper>().is_some_and(|h| h.mode == Mode::VolumeOnly) {
        let activity = match &event {
            Event::Push(a) | Event::Update(a) | Event::Refresh(a) => Some(a),
            _ => None,
        };
        if activity.is_some_and(|a| a.kind() != rules::Kind::Volume) {
            return;
        }
    }
    if let Event::Push(ref a) = event {
        let hide_music = cx.try_global::<crate::settings::Settings>().is_some_and(|s| s.dock_hyperisland_hide_music_fullscreen);
        if hide_music && a.kind() == rules::Kind::Music && rules::suppress_in_fullscreen(a.kind(), target_is_fullscreen(cx), hide_music) {
            return;
        }
    }
    let now = backdrop::now_ms();
    let Some(h) = hyper_mut(cx) else { return };
    match event {
        Event::Push(a) => h.model.push(a, now),
        Event::Update(a) => h.model.update(a, now),
        Event::Cycle => h.model.cycle(now),
        Event::Expand => h.model.expand(),
        Event::Collapse => h.model.collapse(now),
        Event::Cover => {}
        Event::Refresh(a) => {
            // (nothing changed in the model: the buttons may have, so the view only draws again)
            if !h.model.refresh(a) {
                redraw(cx);
                return;
            }
        }
    }
    refresh(cx);
}

/// The small pill on the capsule's side facing the dock (or the monitor's bottom) it grows out of and shrinks back into; beside a
/// vertical dock on its middle line, so that it stays inside the window.
fn seed_of(target: Rect, scale: f32, edge: DockEdge) -> Rect {
    let w = (44.0 * scale).round() as i32;
    let cx = (target.left + target.right) / 2;
    let y = match edge {
        DockEdge::Bottom => target.bottom,
        DockEdge::Top => target.top,
        DockEdge::Left | DockEdge::Right => (target.top + target.bottom) / 2,
    };
    Rect::new(cx - w / 2, y, cx - w / 2 + w, y)
}

/// Shows what the model says: rises, changes size, or shrinks back.
fn refresh(cx: &mut App) {
    refresh_with_notice(None, cx);
}

fn show_notice(mut notice: Notice, now: u64, cx: &mut App) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    // A lookup can outlive even the Dock window. Never attach its result to a later snip.
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let actions = std::mem::take(&mut notice.actions);
    let app = notice.app.clone();
    let Some(h) = hyper_mut(cx) else { return };
    h.notice_id = id;
    h.model.tick(now);
    h.model.push(Activity::AddOn(notice), now);

    // The pipe has its answer already. A slow share must not hold up the other button.
    for (index, action) in actions.into_iter().enumerate() {
        let app = app.clone();
        cx.spawn(async move |cx| {
            let checked = cx.background_executor().spawn(async move {
                open::available(&app, &action).then_some(action)
            }).await;
            let Some(action) = checked else { return };
            cx.update(|cx| {
                let Some(h) = hyper_mut(cx) else { return };
                if h.notice_id != id || !h.model.add_notice_action(index, action) {
                    return;
                }
                // Only the first button changes the size. Let the spring finish its trip.
                if let Some(Activity::AddOn(n)) = h.model.compact() && h.model.form() != Form::Hidden {
                    if n.actions.len() == 1 { refresh(cx) } else { redraw(cx) }
                }
            });
        }).detach();
    }
}

fn hover_notice(id: usize, over: bool, cx: &mut App) {
    if let Some(h) = hyper_mut(cx) && h.notice_id == id {
        h.model.hover_notice(over, backdrop::now_ms());
        schedule(cx);
    }
}

fn press_notice(id: usize, action: Action, cx: &mut App) {
    let Some(h) = hyper_mut(cx) else { return };
    let Some(Activity::AddOn(n)) = h.model.compact() else { return };
    if h.notice_id != id || h.model.form() == Form::Hidden || !n.actions.contains(&action) {
        return;
    }
    let notice = n.clone();
    h.model.dismiss_notice(backdrop::now_ms());
    cx.background_executor().spawn(async move { open::follow(notice, Some(action)) }).detach();
    refresh(cx);
}

/// Decide on the same monitor and full-screen rule as the other alerts. Dropping a request
/// before accepting it answers "off" and leaves nothing to pop up later.
fn refresh_with_notice(request: Option<rules::pipe::Request>, cx: &mut App) {
    let now = backdrop::now_ms();
    let Some(h) = hyper_mut(cx) else { return };
    let (hwnd, shown, closing) = (h.hwnd, h.shown, h.closing);
    if request.is_some() {
        if hwnd == 0 || h.model.form() == Form::Expanded {
            return;
        }
    } else {
        h.model.tick(now);
        if h.model.form() == Form::Hidden {
            if shown && !closing {
                close(cx);
            }
            return;
        }
    }
    // the monitor the user is looking at: the one of the window in front (unless a panel is open on another monitor's dock)
    let docks: Vec<(host::MonId, Rect)> = host::dock_monitors(cx).into_iter().map(|(m, info)| (m, info.rect)).collect();
    let rects: Vec<Rect> = docks.iter().map(|(_, r)| *r).collect();
    let primary = docks.iter().find(|(m, _)| m.is_home()).or(docks.first()).map(|(_, r)| *r).unwrap_or(Rect::new(0, 0, 1, 1));
    let target_mon = rules::target_monitor(rf_win::dock::fullscreen::foreground().map(|f| f.rect), &rects, primary);
    if let Some((mon, _)) = docks.iter().find(|(_, r)| *r == target_mon) {
        host::claim_active(*mon, cx);
    }
    let mon = host::active(cx);
    let full_screen = host::is_fullscreen_on(mon, cx);
    if full_screen && rf_win::dock::fullscreen::exclusive_full_screen() {
        // (never over exclusive full screen: a game drawing straight to the screen would break or drop out of it; the times still run)
        schedule(cx);
        return;
    }
    let Some((scale, work)) = host::monitor_work(cx) else { return };
    // where the user puts it (Settings > Dock > HyperIsland): above the Dock as ever, or on an edge of the work area
    let place = match LIVE_PLACE.load(std::sync::atomic::Ordering::Relaxed) {
        u8::MAX => cx.try_global::<crate::settings::Settings>().map_or(rules::PLACE_DOCK, |s| s.dock_hyperisland_place.min(rules::PLACE_RIGHT)),
        live => live,
    };
    let edge = if place != rules::PLACE_DOCK {
        match place {
            rules::PLACE_TOP => DockEdge::Top,
            rules::PLACE_LEFT => DockEdge::Left,
            rules::PLACE_RIGHT => DockEdge::Right,
            _ => DockEdge::Bottom,
        }
    } else if full_screen {
        DockEdge::Bottom
    } else {
        host::dock_edge(cx)
    };
    let anchor = if place != rules::PLACE_DOCK {
        work
    } else if full_screen {
        docks.iter().find(|(m, _)| *m == mon).map_or(target_mon, |(_, r)| *r)
    } else {
        let Some(glass) = host::visible_glass_rect(Kind::Middle, cx) else { return };
        glass
    };
    if let Some(request) = request {
        if host::island_glass(Kind::Middle, cx).is_none() {
            return;
        }
        let Some(notice) = request.accept() else { return };
        show_notice(notice, now, cx);
    }
    let Some(model) = model(cx) else { return };
    let Some(a) = model.compact() else { return };
    // Borrow the expanded form's space for the button row without taking focus or freezing all timers.
    let size = if matches!(a, Activity::AddOn(n) if !n.actions.is_empty()) { Form::Expanded } else { model.form() };
    let target = if place == rules::PLACE_DOCK {
        rules::rect_sized(size, a.kind(), rules::content_width(a), anchor, scale, full_screen)
    } else {
        rules::placed(size, a.kind(), rules::content_width(a), work, scale, place)
    };
    // the window: centred on the capsule's place, as large as the largest capsule, standing on the same edge
    let (fw, fh) = frame_size();
    let (target, frame) = if place != rules::PLACE_DOCK {
        (target, rules::placed_size((fw, fh), work, scale, place))
    } else if edge == DockEdge::Bottom {
        let (fw, fh) = ((fw * scale).round() as i32, (fh * scale).round() as i32);
        let mid = (target.left + target.right) / 2;
        (target, Rect::new(mid - fw / 2, target.bottom - fh, mid - fw / 2 + fw, target.bottom))
    } else {
        let (fw, fh) = ((fw * scale).round() as i32, (fh * scale).round() as i32);
        let place = |size| rules::beside_dock(anchor, work, edge, scale, size);
        (place((target.width(), target.height())), place((fw, fh)))
    };
    let animate = crate::settings::animations();
    let Some(h) = hyper_mut(cx) else { return };
    let moved = h.mon.is_some_and(|m| m != mon) || h.edge != edge;
    h.edge = edge;
    let rising = !shown || moved || closing;
    let from = if rising && !(closing && !moved) { seed_of(target, scale, edge) } else { h.motion.at(now) };
    // (a target that changes while it moves — a size step, another alert — goes on at the speed it had, never from a standstill)
    h.motion = if !animate { Motion::instant(from, target) } else if rising { Motion::new(from, target, now) } else { Motion::keeping_speed(&h.motion, target, now) };
    let place = h.frame != frame || !shown || moved;
    h.frame = frame;
    h.scale = scale;
    h.mon = Some(mon);
    h.closing = false;
    h.hide = None;
    h.shown = true;
    let window = h.window;
    if place {
        let first = !shown || moved;
        let dark = host::island_glass(Kind::Middle, cx).is_some_and(|i| i.borrow().dark());
        cx.spawn(async move |cx| {
            if first {
                rf_win::window::set_dark_mode(hwnd, dark);
                rf_win::dock::grow::set_frameless(hwnd, true);
            }
            geo::show_at(hwnd, frame);
            if first {
                cx.update(|cx| {
                    let _ = window.update(cx, |v, window, cx| v.on_shown(dark, window, cx));
                });
            }
        })
        .detach();
    }
    redraw(cx);
    schedule(cx);
}

/// The last activity is over (or the user closed it): the capsule shrinks back into its pill, then the window is hidden.
fn close(cx: &mut App) {
    let now = backdrop::now_ms();
    let animate = crate::settings::animations();
    let Some(h) = hyper_mut(cx) else { return };
    let from = h.motion.at(now);
    let seed = seed_of(from, h.scale, h.edge);
    h.motion = if !animate { Motion::instant(from, seed) } else { Motion::keeping_speed(&h.motion, seed, now) };
    h.closing = true;
    h.timer = None;
    let wait = h.motion.duration_ms();
    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_millis(wait + 20)).await;
        cx.update(hide_now);
    });
    if let Some(h) = hyper_mut(cx) {
        h.hide = Some(task);
    }
    redraw(cx);
}

fn hide_now(cx: &mut App) {
    let Some(h) = hyper_mut(cx) else { return };
    // (something came while it was shrinking: `refresh` turned it round and dropped this task; a late run changes nothing)
    if !h.closing {
        return;
    }
    h.shown = false;
    h.closing = false;
    h.hide = None;
    h.mon = None;
    let (hwnd, window) = (h.hwnd, h.window);
    // (a window call from the message loop, never inside an update of the app: hiding moves the window, and GPUI's own handling of
    // that move borrows the app; made here it found the app borrowed, seen in a try dock's log)
    cx.spawn(async move |_| geo::hide(hwnd)).detach();
    let _ = window.update(cx, |v, window, cx| v.on_hidden(window, cx));
}

/// How often a held notice checks that the pointer is still on it.
const HOVER_CHECK_MS: u64 = 400;

/// A notice held by the pointer lets go when the pointer is no longer over the capsule.
fn release_unheld_hover(cx: &mut App) {
    let now = backdrop::now_ms();
    let Some(h) = hyper_mut(cx) else { return };
    if !h.model.notice_hovered() {
        return;
    }
    let cap = h.motion.at(now);
    let over = rf_win::dock::panel::cursor().is_some_and(|(x, y)| x >= cap.left && x < cap.right && y >= cap.top && y < cap.bottom);
    if !over {
        h.model.hover_notice(false, now);
    }
}

/// One timer, to the model's next deadline (none while nothing will change by itself).
fn schedule(cx: &mut App) {
    let Some(h) = cx.try_global::<Hyper>() else { return };
    let Some(at) = h.model.next_deadline() else {
        if let Some(h) = hyper_mut(cx) {
            h.timer = None;
        }
        return;
    };
    let mut wait = at.saturating_sub(backdrop::now_ms()) + 5;
    // While a notice waits for the pointer resting on it, look where the pointer really is now and then: the island never takes
    // the focus, and a quick move off it can leave no "pointer out" behind, which held the notice on the screen.
    let held = h.model.notice_hovered();
    if held {
        wait = wait.min(HOVER_CHECK_MS);
    }
    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_millis(wait)).await;
        cx.update(|cx| {
            if held {
                release_unheld_hover(cx);
            }
            refresh(cx);
        });
    });
    if let Some(h) = hyper_mut(cx) {
        h.timer = Some(task);
    }
}

/// The view draws again (every change of the model or the motion).
fn redraw(cx: &mut App) {
    if let Some(window) = cx.try_global::<Hyper>().map(|h| h.window) {
        let _ = window.update(cx, |_, _, cx| cx.notify());
    }
}

// ---------------------------------------------------------------- the capsule's motion

/// The capsule's rectangle on the spring (screen device px): the spring a grown panel's change of size moves on (`grow::RESIZE_MS`,
/// `grow::RESIZE_BOUNCE`).
///
/// A new target in mid flight keeps the speed of the moment ([`Motion::keeping_speed`]): a dragged slider or a title that changes the
/// width goes on from where it is at the speed it had, instead of stopping dead and easing in again at every step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    from: Rect,
    to: Rect,
    /// The speed each edge had when this motion began, device px per ms.
    speed: [f32; 4],
    start_ms: u64,
    /// The first time the spring is within half a pixel of its target (and falling), worked out once.
    settle_ms: u64,
    instant: bool,
}

impl Motion {
    fn spring() -> rf_win::dock::spring::Spring {
        rf_win::dock::spring::Spring::new(rf_win::dock::grow::RESIZE_MS, rf_win::dock::grow::RESIZE_BOUNCE)
    }

    fn edges(r: Rect) -> [i32; 4] {
        [r.left, r.top, r.right, r.bottom]
    }

    fn settle(from: Rect, to: Rect, speed: [f32; 4]) -> u64 {
        let spring = Self::spring();
        let (from, to) = (Self::edges(from), Self::edges(to));
        (0..4)
            .map(|i| spring.settle_ms((from[i] - to[i]) as f32, speed[i], 0.5))
            .fold(0.0f32, f32::max)
            .ceil() as u64
    }

    fn make(from: Rect, to: Rect, speed: [f32; 4], start_ms: u64, instant: bool) -> Motion {
        Motion { from, to, speed, start_ms, instant, settle_ms: if instant { 0 } else { Self::settle(from, to, speed) } }
    }

    pub fn new(from: Rect, to: Rect, start_ms: u64) -> Motion {
        Motion::make(from, to, [0.0; 4], start_ms, false)
    }

    /// With "Animations" off: one step.
    pub fn instant(from: Rect, to: Rect) -> Motion {
        Motion::make(from, to, [0.0; 4], 0, true)
    }

    /// As [`Motion::new`], from where `prev` is now and at the speed it has now: a target that changes mid flight does not stop
    /// the capsule and start it again (a size slider's steps, a title that grows it).
    pub fn keeping_speed(prev: &Motion, to: Rect, now_ms: u64) -> Motion {
        Motion::make(prev.at(now_ms), to, prev.speed_at(now_ms), now_ms, false)
    }

    /// The speed of each edge `now_ms` after it began (px per ms): 0 once it has settled.
    fn speed_at(&self, now_ms: u64) -> [f32; 4] {
        if self.instant || now_ms.saturating_sub(self.start_ms) >= self.settle_ms {
            return [0.0; 4];
        }
        let t = now_ms.saturating_sub(self.start_ms) as f32;
        let spring = Self::spring();
        let (from, to) = (Self::edges(self.from), Self::edges(self.to));
        std::array::from_fn(|i| spring.at((from[i] - to[i]) as f32, self.speed[i], t).1)
    }

    /// How long the motion takes before it lands exactly (the spring is well within half a pixel by then).
    pub fn duration_ms(&self) -> u64 {
        self.settle_ms
    }

    /// The motion has landed.
    pub fn done(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.start_ms) >= self.settle_ms
    }

    pub fn at(&self, now_ms: u64) -> Rect {
        let t = now_ms.saturating_sub(self.start_ms);
        if self.instant || t >= self.settle_ms {
            return self.to;
        }
        let spring = Self::spring();
        let (from, to) = (Self::edges(self.from), Self::edges(self.to));
        let at = |i: usize| (to[i] as f32 + spring.at((from[i] - to[i]) as f32, self.speed[i], t as f32).0).round() as i32;
        Rect::new(at(0), at(1), at(2), at(3))
    }
}

#[cfg(test)]
mod tests {
    use super::{preview_wanted, Motion};
    use rf_win::dock::layout::Rect;

    #[test]
    fn the_full_screen_form_moves_on_the_spring_and_lands_exactly() {
        let (from, to) = (Rect::new(1170, 1410, 1390, 1410), Rect::new(1170, 1374, 1390, 1410));
        let m = Motion::new(from, to, 0);
        assert_eq!(m.at(0), from);
        assert_eq!(m.at(m.duration_ms() + 1000), to);
        let mid = m.at(m.duration_ms() / 2);
        assert!(mid.top < from.top && mid.top >= to.top - 12, "on its way, a little past at most: {mid:?}");
    }

    #[test]
    fn with_animations_off_the_motion_is_one_step() {
        let m = Motion::instant(Rect::new(0, 0, 0, 0), Rect::new(0, 0, 220, 36));
        assert_eq!(m.at(0), Rect::new(0, 0, 220, 36));
    }

    #[test]
    fn volume_indicator_follows_its_setting_in_shell_mode() {
        use super::{Mode, want_mode};
        use rf_win::shellhost::ShellMode;
        assert_eq!(want_mode(false, false, false, Some(ShellMode::Beside)), Mode::Off);
        assert_eq!(want_mode(false, false, false, None), Mode::Off);
        assert_eq!(want_mode(false, false, false, Some(ShellMode::Shell)), Mode::Off);
        assert_eq!(want_mode(false, true, false, Some(ShellMode::Beside)), Mode::Off);
        assert_eq!(want_mode(false, true, false, None), Mode::Off);
        assert_eq!(want_mode(false, true, false, Some(ShellMode::Shell)), Mode::VolumeOnly);
        assert_eq!(want_mode(true, false, false, Some(ShellMode::Beside)), Mode::Full);
        assert_eq!(want_mode(true, false, false, Some(ShellMode::Shell)), Mode::Full);
        assert_eq!(want_mode(true, true, false, Some(ShellMode::Shell)), Mode::Full);
        assert_eq!(want_mode(true, true, true, Some(ShellMode::Shell)), Mode::Off);
        assert_eq!(want_mode(false, true, true, Some(ShellMode::Shell)), Mode::Off);
    }

    /// A target that changes mid flight keeps the speed of the moment: the capsule goes on instead of stopping dead and easing in
    /// again at every step of a dragged slider.
    #[test]
    fn a_new_target_in_mid_flight_keeps_the_speed_of_the_moment() {
        let from = Rect::new(300, 100, 400, 140);
        let m = Motion::new(from, Rect::new(-100, 100, 0, 140), 0);
        let now = m.duration_ms() / 3;
        let before = m.at(now);
        let to = Rect::new(-400, 100, -300, 140);
        let kept = Motion::keeping_speed(&m, to, now);
        let fresh = Motion::new(before, to, now);
        let step = 30;
        let kept_moved = (before.left - kept.at(now + step).left).abs();
        let fresh_moved = (before.left - fresh.at(now + step).left).abs();
        assert!(kept_moved > fresh_moved, "kept {kept_moved} px, from rest {fresh_moved} px in {step} ms");
    }

    #[test]
    fn the_first_read_shows_no_preview_and_a_moved_value_does() {
        assert!(!preview_wanted(u8::MAX, u8::MAX, 1, 0), "a start is not a change");
        assert!(!preview_wanted(1, 0, 1, 0), "the same values again");
        assert!(preview_wanted(1, 0, 2, 0), "the size slider");
        assert!(preview_wanted(1, 0, 1, 3), "the place row");
        assert!(preview_wanted(2, 0, 2, 4), "both, one of them moved");
    }
}
