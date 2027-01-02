//! Our own window switcher (shell plan increment G1), the app's side: a centred glass panel with one card per window, a live picture
//! through DWM on each card, opened by a command or by a function the shell host calls. The model, the rules, the chord, the layout
//! and the activation sequence are `rf_win::switcher` (pure where they can be, tested there); this module makes the window.
//!
//! HOW IT IS OPENED IN THIS TRACK. Only `rustyfiles --switcher-preview` (see [`open_preview`]): the switcher is shown once, as if
//! the chord had been pressed, and stays until a window is chosen (Enter, a click), Escape, Alt+F4, or the window loses the
//! foreground (a click outside it, or a foreground that stays somebody else's, also put it away: `rf_win::switcher::watch`).
//! Tab / Shift+Tab step, the arrows move over the grid. NO global hotkey and NO keyboard hook is registered by anything
//! that runs here. The shell host, later, calls [`open`] when its chord fires and feeds the chord's effects to [`apply_effect`]
//! (the chord and the hook are `rf_win::switcher::{chord, hook}`).
//!
//! WHAT EXISTS WHEN. Nothing while the switcher is closed: no window, no thumbnails, no timer (one idle thread stays: `sta::call_desktops`). [`open`] makes
//! the window (a transparent pop-up, created when needed, not kept hidden: creating it is the cost, measured live and logged at
//! info level as "switcher: opened in ..."), lists the windows once, and registers one DWM picture per live card; [`close`] removes
//! all of it. Only a few dozen small icon bitmaps are kept in memory between two openings (`view::forget_icons` lets go of them).
//!
//! WHERE IT OPENS. On the monitor under the pointer (with `dock_switcher_this_monitor` on, it lists only that monitor's windows),
//! centred in its work area, sized by `rf_win::switcher::layout` for the number of
//! windows (up to about 12 at full size, more scale the cards down). It takes the foreground (the click or the chord that opened
//! it was ours), so choosing a window can bring that window forward by the ordinary rules; Escape and losing the foreground give
//! the window that was in front before its place back.

pub mod keys;
mod plate;
mod view;

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::*;
use rf_win::dock::panel as geo;
use rf_win::switcher::activate::{self, Outcome, Win32Ops};
use rf_win::switcher::chord::{Effect, Scope};
use rf_win::switcher::layout;
use rf_win::switcher::session::Session;
use rf_win::switcher::{ComRoute, Options};

pub use view::{SwitcherView, forget_icons};

/// The command-line argument that shows the switcher once.
pub const ARG: &str = "--switcher-preview";

/// Which layout and behaviour the switcher opens with (issue 4151).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SwitcherMode {
    #[default]
    AltTab,
    TaskView,
}

/// What the switcher is asked to open with.
#[derive(Clone)]
pub struct OpenRequest {
    pub mode: SwitcherMode,
    pub scope: Scope,
    /// Shift+Tab opened it: start on the oldest window instead of the previous one.
    pub backwards: bool,
    /// The keys come from the host's keyboard hook ([`apply_effect`]), so the switcher's window is not expected to be the one in
    /// front: only a click outside puts it away on its own (the host ends it on Alt's release, Escape and so on). False for a
    /// switcher opened by a command, which also goes when the foreground stays somebody else's.
    pub hooked: bool,
    /// Called once, after the switcher has closed for ANY reason (a card chosen, Escape, a click, the foreground lost), so that a
    /// host can tell its chord (`Chord::closed_elsewhere`): otherwise its chord would stay open and go on swallowing Tab, the
    /// arrows, Enter and Escape for a switcher that is gone.
    pub on_closed: Option<Rc<dyn Fn(Closing, &mut App)>>,
}

impl Default for OpenRequest {
    fn default() -> Self {
        OpenRequest { mode: SwitcherMode::AltTab, scope: Scope::AllWindows, backwards: false, hooked: false, on_closed: None }
    }
}

/// Chooses the layout for `mode`: compact floating grid for Alt+Tab, full work area for Task View (issue 4151).
pub(crate) fn layout_for(mode: SwitcherMode, count: usize, work: rf_win::dock::Rect, scale: f32) -> layout::Layout {
    match mode {
        SwitcherMode::AltTab => layout::plan(count, work, scale),
        SwitcherMode::TaskView => layout::plan_task_view(count, work, scale),
    }
}

/// Window background material for Task View: uses Windows 11 Acrylic (`Blurred`) when
/// "Glass behind the switcher" is on, HyperGlass is not active, and system materials are
/// available; otherwise `Transparent` (with `dock_switcher_glass` off, the view paints an
/// opaque solid panel matching Alt+Tab, issue 1874, issue 4151).
pub(crate) fn task_view_window_background(glass_setting: bool, use_hyperglass: bool, materials_available: bool) -> WindowBackgroundAppearance {
    if glass_setting && !use_hyperglass && materials_available {
        WindowBackgroundAppearance::Blurred
    } else {
        WindowBackgroundAppearance::Transparent
    }
}

fn preview_mode(arg: Option<&str>) -> SwitcherMode {
    if arg.is_some_and(|a| a.eq_ignore_ascii_case("taskview")) {
        SwitcherMode::TaskView
    } else {
        SwitcherMode::AltTab
    }
}

/// When replacing an open switcher (such as Task View -> Alt+Tab), the dismissed switcher window may still
/// hold foreground until Windows finishes removing it, leaving `front_listed` false. Promotes the previously
/// active window back to index 0 so Alt+Tab skips it and Alt+` scopes to its app (issue 4151).
fn restore_front_from_previous(
    items: &mut [rf_win::switcher::SwitchItem],
    front_listed: &mut bool,
    inherited_previous: Option<isize>,
) {
    if *front_listed {
        return;
    }
    let Some(prev) = inherited_previous else { return };
    if let Some(idx) = items.iter().position(|it| it.hwnd == prev) {
        items[..=idx].rotate_right(1);
        *front_listed = true;
    }
}

/// What `open()` does when a switcher is already open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AlreadyOpenAction {
    /// Leave the active switcher open and report success.
    KeepOpen,
    /// Dismiss the active switcher synchronously and open the requested mode (issue 4151).
    Replace,
}

fn action_when_already_open(active_mode: SwitcherMode, req_mode: SwitcherMode) -> AlreadyOpenAction {
    if active_mode != req_mode {
        AlreadyOpenAction::Replace
    } else {
        AlreadyOpenAction::KeepOpen
    }
}

/// Whether replacing an open switcher must hand foreground back to its remembered window before
/// removing the old window: true when the replacement stays backgrounded (Task View -> hooked
/// Alt+Tab), false when the replacement takes foreground itself (Alt+Tab -> Task View) (issue 4151).
fn should_restore_foreground_on_replace(incoming_takes_front: bool) -> bool {
    !incoming_takes_front
}

/// Foreground handle passed to `geo::restore_to` when closing or replacing the switcher: a
/// non-passive card menu is a separate focused window of our process, so `foreground_root()`
/// reports the menu instead of the switcher window while it is open (issue 4151).
fn foreground_for_restore(fg: isize, panel: isize, had_focused_menu: bool) -> isize {
    if had_focused_menu { panel } else { fg }
}

/// Why the switcher closes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closing {
    /// A window was chosen: it is brought to the front.
    Chosen(isize),
    /// Escape, Alt+F4: the window that was in front gets its place back.
    Cancelled,
    /// Another window took the foreground: the foreground is left alone.
    LostForeground,
}

struct Active {
    handle: WindowHandle<SwitcherView>,
    mode: SwitcherMode,
    on_closed: Option<Rc<dyn Fn(Closing, &mut App)>>,
}
impl Global for Active {}

/// Whether the switcher is open.
pub fn is_open(cx: &App) -> bool {
    cx.has_global::<Active>()
}

/// Tears down the currently open switcher synchronously so another mode can open cleanly without
/// colliding with its thumbnails, glass, or foreground window. When `restore_foreground` is true
/// (replacing Task View with a backgrounded hooked Alt+Tab), hands foreground back to the remembered
/// window while the old switcher still owns Win32 foreground permission, before removing it. Returns
/// the previous foreground window remembered by the dismissed switcher, if any (issue 4151).
fn dismiss_active_now(restore_foreground: bool, cx: &mut App) -> Option<isize> {
    let (active, on_closed) = cx.try_global::<Active>().map(|a| (a.handle, a.on_closed.clone()))?;
    cx.remove_global::<Active>();
    let ids = active
        .update(cx, |v, window, cx| {
            let menu_open = crate::fluent_menu::is_open_for(window.window_handle().window_id(), cx);
            let had_focused_menu = menu_open && v.menu_took_focus();
            if menu_open {
                crate::fluent_menu::close(window, cx);
            }
            let ids = (v.hwnd(), v.previous(), had_focused_menu);
            v.teardown(cx);
            ids
        })
        .ok();
    if let Some((old_hwnd, prev, had_focused_menu)) = ids {
        if restore_foreground {
            // Run outside `active.update` so a synchronous WM_ACTIVATE from SetForegroundWindow never
            // re-enters a borrowed SwitcherView, while `old_hwnd` (or its card menu) still holds
            // foreground (issue 4151).
            let fg = foreground_for_restore(rf_win::dock::foreground_root(), old_hwnd, had_focused_menu);
            if let Some(target) = geo::restore_to(prev, fg, old_hwnd, geo::exists(prev)) {
                geo::give_back(target);
            }
        }
        let _ = active.update(cx, |_, window, _| window.remove_window());
    }
    if let Some(f) = on_closed {
        f(Closing::Cancelled, cx);
    }
    ids.map(|(_, prev, _)| prev)
}

/// `--switcher-preview` (Alt+Tab) or `--switcher-preview taskview` (Task View, issue 4151): shows the switcher once,
/// as if the chord had been pressed. False when no window could be made (the caller then ends the process:
/// a preview without a window would stay in memory with nothing to see and nothing to click).
pub fn open_preview(cx: &mut App) -> bool {
    let mode = preview_mode(std::env::args().nth(2).as_deref());
    open(OpenRequest { mode, ..Default::default() }, cx)
}

/// Win+Tab with no Explorer (issue 4151, issue 4366): opens Task View when closed, toggles it closed when Task View
/// is already open, and replaces Alt+Tab cleanly when Alt+Tab is open.
pub fn open_task_view(cx: &mut App) -> bool {
    if cx.try_global::<Active>().is_some_and(|a| a.mode == SwitcherMode::TaskView) {
        close(Closing::Cancelled, cx);
        return true;
    }
    open(OpenRequest { mode: SwitcherMode::TaskView, ..Default::default() }, cx)
}

/// Opens the switcher (replaces an open switcher of the other mode; leaves an open switcher of the
/// same mode open while updating any new `on_closed` callback). The windows are listed now, the panel
/// is made on the monitor under the pointer and shown, and the pictures are registered once it is on
/// the screen. False when it could not be opened (no monitor under the pointer, the window could not
/// be made); true when it is open, already or now.
pub fn open(req: OpenRequest, cx: &mut App) -> bool {
    let hooked = req.hooked;
    // (read before the switcher's own window is there)
    let take_front = !hooked || rf_win::switcher::pointer_is_held();
    let mut inherited_previous = None;
    if let Some(active_mode) = cx.try_global::<Active>().map(|a| a.mode) {
        match action_when_already_open(active_mode, req.mode) {
            AlreadyOpenAction::KeepOpen => {
                if let Some(on_closed) = req.on_closed {
                    // Pressing Alt+Tab again while Alt+Tab is open (e.g. sticky after a right-click)
                    // attaches the new chord's close callback so Escape or clicking ends that chord cleanly.
                    let prev_cb = cx.update_global::<Active, _>(|a, _| a.on_closed.replace(on_closed));
                    if let Some(f) = prev_cb {
                        f(Closing::Cancelled, cx);
                    }
                }
                return true;
            }
            AlreadyOpenAction::Replace => {
                let restore_foreground = should_restore_foreground_on_replace(take_front);
                inherited_previous = dismiss_active_now(restore_foreground, cx).filter(|&h| h != 0 && geo::exists(h));
            }
        }
    }
    // Hand off any active internal desktop file drag to Windows OLE drag while the desktop window
    // still holds foreground and mouse capture, so switching windows via Alt+Tab keeps the drag alive.
    super::cover::handoff_drag(cx);
    let started = Instant::now();
    let Some(mon) = rf_win::switcher::monitor_at_cursor() else {
        log::warn!("switcher: no monitor under the pointer");
        return false;
    };
    let mut listing = rf_win::switcher::list(ComRoute::OwnThread, Options::default());
    // (only the windows of the monitor the switcher opens on; Alt+` keeps all of the front app's windows)
    if req.scope == Scope::AllWindows && cx.try_global::<crate::settings::Settings>().is_some_and(|s| s.dock_switcher_this_monitor) {
        listing.keep_monitor(mon.handle, rf_win::dock::monitors::monitor_of_window);
    }
    let listed_at = started.elapsed();
    restore_front_from_previous(&mut listing.items, &mut listing.front_listed, inherited_previous);
    let previous = inherited_previous.unwrap_or_else(rf_win::dock::foreground_root);
    let mut session = Session::open_from(listing.items, req.scope, req.backwards, listing.front_listed);
    let mode = req.mode;
    let plan = layout_for(mode, session.items().len(), mon.work, mon.scale());
    session.fit(&plan);
    let dark = rf_win::accent::system_is_dark();
    let glass = cx.try_global::<crate::settings::Settings>().is_none_or(|s| s.dock_switcher_glass);
    let use_hyperglass = glass && crate::glass_watch::PopupGlass::dock_panel_gets_glass();
    let window_background = match mode {
        SwitcherMode::AltTab => WindowBackgroundAppearance::Transparent,
        SwitcherMode::TaskView => task_view_window_background(glass, use_hyperglass, crate::settings::materials_available()),
    };
    let use_acrylic = window_background == WindowBackgroundAppearance::Blurred;

    let display = DisplayId::new(mon.handle as u64);
    let (w, h) = plan.window_logical();
    let bounds = Bounds::centered(Some(display), size(px(w), px(h)), cx);
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id: Some(display),
        titlebar: None,
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background,
        // (opened by the hook it is never the active window, and GPUI would draw it at 30 frames a second: the selection slides)
        inactive_frame_interval: None,
        ..Default::default()
    };
    let only_monitor = (req.scope == Scope::AllWindows && cx.try_global::<crate::settings::Settings>().is_some_and(|s| s.dock_switcher_this_monitor)).then_some(mon.handle);
    let opened = cx.open_window_sync(opts, move |window, cx| {
        cx.new(|cx| {
            let mut view = SwitcherView::new(mode, session, plan, mon.work, previous, dark, hooked, use_acrylic, window, cx);
            view.only_monitor = only_monitor;
            view
        })
    });
    let handle = match opened {
        Ok(h) => h,
        Err(e) => {
            log::error!("switcher: cannot make the window: {e:#}");
            return false;
        }
    };
    let created_at = started.elapsed();
    let Ok(hwnd) = handle.update(cx, |v, _, _| v.hwnd()) else { return false };
    if hooked {
        // a hooked switcher stands over a full-screen program: a click on a card must still choose, never activate
        // the switcher and take the foreground at the press (choosing activates the target itself)
        rf_win::window::answer_no_activate(hwnd);
    }
    cx.set_global(Active { handle, mode, on_closed: req.on_closed });
    let counts = listing.counts;
    let took = listing.took;
    // (showing, ordering and focusing a window send it messages: from a task, with nothing borrowed, like the dock's panels)
    cx.spawn(async move |cx| {
        let still_active = cx.update(|cx| cx.try_global::<Active>().is_some_and(|a| a.handle == handle));
        if !still_active || !rf_win::window::exists(hwnd) {
            return;
        }
        rf_win::window::set_dark_mode(hwnd, dark);
        if mode == SwitcherMode::TaskView {
            if use_acrylic {
                // Full-work-area Acrylic overlay: remove GPUI's rounded corners and border without turning off DWM backdrop (issue 4151).
                rf_win::window::set_square_no_border(hwnd);
            } else {
                rf_win::window::set_no_system_frame(hwnd);
            }
        }
        rf_win::switcher::mark_shell_window(hwnd);
        // (it stands there cloaked until its glass and its pictures are drawn: `SwitcherView::reveal_when_drawn`)
        rf_win::glass::set_opening(hwnd, true);
        rf_win::window::set_cloaked(hwnd, true);
        geo::show_at(hwnd, plan.window);
        // Again: on a monitor whose scale is not the one the window was made at, the first move changes the window's DPI, and the
        // size Windows suggests for the new DPI (which GPUI takes) is the old one scaled, so the cards were cut off (issue 282:
        // 125 % and 100 % monitors). The second time the DPI is the monitor's and the size stays as planned.
        geo::show_at(hwnd, plan.window);
        // A switcher the keyboard hook opened leaves the window in front where it is, so a full-screen program is not disturbed. A game
        // that holds the pointer is the exception: it has to go to the back to let go of it, as with Windows' own Alt+Tab.
        if take_front {
            // (the quiet kind: no tap of the Alt key into the program that is in front)
            rf_win::window::bring_to_front_quietly(hwnd);
        }
        let shown_at = started.elapsed();
        let (cards, live) = cx.update(|cx| handle.update(cx, |v, window, cx| {
            v.on_shown(window, cx);
            v.counts()
        })
        .unwrap_or((0, 0)));
        log::info!(
            "switcher: opened in {:?}: listing {:?} (facts {:?}, desktops {:?}, items {:?}; {} windows seen, {} listed, {} minimized, {} suspended, {} on other desktops), window made at {:?}, shown at {:?}, pictures and glass done at {:?}; {cards} cards, {live} live pictures",
            started.elapsed(),
            listed_at,
            took.facts,
            took.desktops,
            took.items,
            counts.windows_seen,
            counts.listed,
            counts.minimized,
            counts.suspended,
            counts.on_other_desktop,
            created_at,
            shown_at,
            started.elapsed(),
        );
    })
    .detach();
    true
}

/// An effect of the chord, from the shell host's keyboard feed (the keys never reach the switcher's window then: the hook swallowed
/// them). Does nothing when the switcher is closed.
pub fn apply_effect(effect: Effect, cx: &mut App) {
    let Some(active) = cx.try_global::<Active>().map(|a| a.handle) else { return };
    let _ = active.update(cx, |v, _, cx| v.apply(effect, cx));
}

/// How long the switcher waits for the chosen window to come forward. The ordinary waits of `activate` end within about half a second.
const ACTIVATE_LIMIT: Duration = Duration::from_millis(1500);

/// What `answer` brings before `limit` is over, or nothing.
async fn within<T>(answer: impl Future<Output = T>, limit: impl Future<Output = ()>) -> Option<T> {
    match futures::future::select(std::pin::pin!(answer), std::pin::pin!(limit)).await {
        futures::future::Either::Left((t, _)) => Some(t),
        futures::future::Either::Right(_) => None,
    }
}

/// Closes the switcher: a chosen window is brought to the front (while the switcher still holds the foreground), the pictures are
/// unregistered, the glass is let go and the window removed; then the request's `on_closed` is called. Does nothing when it is
/// closed.
pub fn close(how: Closing, cx: &mut App) {
    let Some((active, on_closed)) = cx.try_global::<Active>().map(|a| (a.handle, a.on_closed.clone())) else { return };
    // from here on the switcher counts as closed: a second close, a key or a click does nothing
    cx.remove_global::<Active>();
    cx.spawn(async move |cx| {
        // The activation can wait for a minimised window to restore and for a cloaked window to show itself. That wait
        // runs off the interface thread. The switcher window is removed only after it ends so the switcher still holds
        // the foreground while the chosen window is brought forward.
        // (never without an end: from here on nothing else can close the switcher's window, and a chosen program that hung kept it on
        // the screen until the Dock was ended, issue 5515. On a thread of its own, as such a call may stay for as long as the program)
        let outcome = match how {
            Closing::Chosen(hwnd) => {
                let (tx, rx) = futures::channel::oneshot::channel();
                std::thread::spawn(move || {
                    let _ = tx.send(activate::activate(&mut Win32Ops, hwnd));
                });
                let limit = cx.background_executor().timer(ACTIVATE_LIMIT);
                let came = within(rx, limit).await;
                if came.is_none() {
                    log::warn!("switcher: the chosen window's program does not answer; the switcher goes without waiting for it");
                }
                came.and_then(Result::ok)
            }
            _ => None,
        };
        cx.update(|cx| {
            let gone = active
                .update(cx, |v, window, cx| {
                    let menu_open = crate::fluent_menu::is_open_for(window.window_handle().window_id(), cx);
                    let had_focused_menu = menu_open && v.menu_took_focus();
                    if menu_open {
                        crate::fluent_menu::close(window, cx);
                    }
                    let ids = (v.hwnd(), v.previous(), had_focused_menu);
                    v.teardown(cx);
                    ids
                })
                .ok();
            if let Some((hwnd, previous, had_focused_menu)) = gone {
                if how == Closing::Cancelled {
                    // Escape or Win+Tab toggle: hand foreground back while the switcher (or its card
                    // menu) still holds foreground permission, before removing the window (issue 4151).
                    let fg = foreground_for_restore(rf_win::dock::foreground_root(), hwnd, had_focused_menu);
                    if let Some(target) = geo::restore_to(previous, fg, hwnd, geo::exists(previous)) {
                        geo::give_back(target);
                    }
                }
                let _ = active.update(cx, |_, window, _| window.remove_window());
            }
        });
        match outcome {
            Some(Outcome::Done) | None => {}
            Some(Outcome::Gone) => log::debug!("switcher: the chosen window is gone"),
            Some(Outcome::Flashed) => log::info!("switcher: the chosen window would not come forward; its button flashes"),
        }
        if let Some(f) = on_closed {
            cx.update(|cx| f(how, cx));
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    /// Issue 5515: a chosen program that never answers does not keep the switcher on the screen.
    #[test]
    fn the_switcher_does_not_wait_for_ever_for_the_chosen_window() {
        use super::within;
        use futures::executor::block_on;
        use std::future::{pending, ready};
        assert_eq!(block_on(within(pending::<u8>(), ready(()))), None);
        assert_eq!(block_on(within(ready(7u8), pending())), Some(7));
    }

    #[test]
    fn opening_the_other_mode_replaces_the_open_switcher_while_the_same_mode_stays_open() {
        use super::{AlreadyOpenAction, SwitcherMode, action_when_already_open};
        assert_eq!(
            action_when_already_open(SwitcherMode::TaskView, SwitcherMode::AltTab),
            AlreadyOpenAction::Replace,
            "Alt+Tab replaces an open Task View"
        );
        assert_eq!(
            action_when_already_open(SwitcherMode::AltTab, SwitcherMode::TaskView),
            AlreadyOpenAction::Replace,
            "Win+Tab replaces an open Alt+Tab"
        );
        assert_eq!(
            action_when_already_open(SwitcherMode::AltTab, SwitcherMode::AltTab),
            AlreadyOpenAction::KeepOpen,
            "pressing Alt+Tab again while Alt+Tab is open keeps it open instead of giving up the chord"
        );
        assert_eq!(
            action_when_already_open(SwitcherMode::TaskView, SwitcherMode::TaskView),
            AlreadyOpenAction::KeepOpen,
            "opening Task View again keeps it open"
        );
    }

    #[test]
    fn replacing_task_view_with_hooked_alt_tab_restores_foreground_while_replacing_with_task_view_does_not() {
        use super::should_restore_foreground_on_replace;
        assert!(
            should_restore_foreground_on_replace(false),
            "backgrounded hooked Alt+Tab asks the dismissed Task View to hand foreground back first"
        );
        assert!(
            !should_restore_foreground_on_replace(true),
            "a replacement that takes foreground itself does not restore the old foreground first"
        );
    }

    #[test]
    fn switcher_preview_opens_task_view_only_when_taskview_is_passed() {
        use super::{SwitcherMode, preview_mode};
        assert_eq!(preview_mode(None), SwitcherMode::AltTab, "plain --switcher-preview opens Alt+Tab");
        assert_eq!(preview_mode(Some("alttab")), SwitcherMode::AltTab, "other arguments open Alt+Tab");
        assert_eq!(preview_mode(Some("taskview")), SwitcherMode::TaskView, "taskview opens Task View");
        assert_eq!(preview_mode(Some("TaskView")), SwitcherMode::TaskView, "taskview matching is case-insensitive");
    }

    #[test]
    fn task_view_requests_acrylic_only_when_glass_setting_is_on_hyperglass_is_off_and_materials_exist() {
        use super::task_view_window_background;
        use gpui::WindowBackgroundAppearance;
        assert_eq!(
            task_view_window_background(true, false, true),
            WindowBackgroundAppearance::Blurred,
            "Acrylic is used when glass setting is on, HyperGlass is off, and system materials are available"
        );
        assert_eq!(
            task_view_window_background(false, false, true),
            WindowBackgroundAppearance::Transparent,
            "turning off glass behind the switcher never requests Acrylic even when system materials exist"
        );
        assert_eq!(
            task_view_window_background(false, true, true),
            WindowBackgroundAppearance::Transparent,
            "turning off glass behind the switcher stays transparent"
        );
        assert_eq!(
            task_view_window_background(true, true, true),
            WindowBackgroundAppearance::Transparent,
            "HyperGlass keeps the window transparent"
        );
        assert_eq!(
            task_view_window_background(true, false, false),
            WindowBackgroundAppearance::Transparent,
            "without system materials the window stays transparent"
        );
        assert_eq!(
            task_view_window_background(true, true, false),
            WindowBackgroundAppearance::Transparent,
            "HyperGlass without system materials stays transparent"
        );
    }

    #[test]
    fn replacing_task_view_promotes_the_previous_window_when_foreground_was_not_listed() {
        use super::restore_front_from_previous;
        use rf_win::switcher::SwitchItem;

        let item = |hwnd| SwitchItem {
            hwnd,
            title: format!("win {hwnd}"),
            pid: hwnd as u32,
            exe: None,
            app_id: None,
            group: format!("app-{hwnd}"),
            minimized: false,
            suspended: false,
            other_desktop: false,
        };

        let mut items = vec![item(10), item(20), item(30)];
        let mut front_listed = false;
        restore_front_from_previous(&mut items, &mut front_listed, Some(20));
        assert!(front_listed, "previous window found in the list counts as the front window");
        assert_eq!(
            items.iter().map(|i| i.hwnd).collect::<Vec<_>>(),
            vec![20, 10, 30],
            "previous window rotates to index 0 while preserving the order of the rest"
        );

        let mut already_front = vec![item(10), item(20)];
        let mut listed = true;
        restore_front_from_previous(&mut already_front, &mut listed, Some(20));
        assert_eq!(
            already_front.iter().map(|i| i.hwnd).collect::<Vec<_>>(),
            vec![10, 20],
            "an already listed foreground window is not reordered"
        );

        let mut from_desktop = vec![item(10), item(20)];
        let mut desktop_listed = false;
        restore_front_from_previous(&mut from_desktop, &mut desktop_listed, Some(99));
        assert!(!desktop_listed, "a previous window outside the list leaves front_listed false");
    }

    #[test]
    fn a_focused_card_menu_still_lets_cancel_restore_the_previous_window() {
        use super::foreground_for_restore;
        use rf_win::dock::panel as geo;

        let panel = 100;
        let menu = 200;
        let prev = 300;
        let other = 400;

        let fg_with_menu = foreground_for_restore(menu, panel, true);
        assert_eq!(
            geo::restore_to(prev, fg_with_menu, panel, true),
            Some(prev),
            "closing or replacing while a focused card menu holds foreground restores the previous window"
        );

        let fg_other_app = foreground_for_restore(other, panel, false);
        assert_eq!(
            geo::restore_to(prev, fg_other_app, panel, true),
            None,
            "without a focused card menu, another program in front is left alone"
        );

        let fg_panel = foreground_for_restore(panel, panel, false);
        assert_eq!(
            geo::restore_to(prev, fg_panel, panel, true),
            Some(prev),
            "with the switcher itself in front, cancel restores the previous window"
        );
    }
}
