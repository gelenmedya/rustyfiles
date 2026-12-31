//! Our own screen snip (Win+Shift+S is Explorer's, so without Explorer there was none). The Windows half is `rf_win::snip` (capture,
//! geometry, the pictures' bytes, the clipboard, the file); this is the interface: one borderless window per monitor that shows the
//! frozen screen dimmed, the small toolbar, and the notice that follows.
//!
//! HOW TO START IT
//! * Win+Shift+S, through the key layer (`shell/keylayer.rs`), only while Explorer is not the shell;
//! * the "Ekran alıntısı" button of the dock's control centre;
//! * the shortcut for text (`text_key.rs`), which opens it with "Metin" on;
//! * `rustyfiles.exe --snip`: the running dock, or the running rustyfiles without a dock, is asked for the snip and the new process
//!   ends at once ([`hand_over`], issue 2810).
//!   With none running it is a process of its own that does only this and ends when it is over ([`run_standalone`]); it needs neither
//!   the dock nor the key layer.
//!
//! WHAT RUNS WHEN. Nothing exists until a snip is asked for: no thread, no hook, no window, no memory. A snip is: one thread takes the
//! picture of every monitor (`BitBlt`, tens of milliseconds) and ends; the pictures live inside the textures the overlays draw (once:
//! the cut reads the same bytes); a timer of 30 ms looks at the Escape key while the overlay is up; on release the windows close and
//! a thread cuts, encodes, copies and (with the setting) saves; the notice stays six seconds. Then nothing is left.
//!
//! FOR THE TEXT ("Metin") the overlay stays after the area is drawn: the area is read on a thread, its words are marked, and the ones
//! the user drags over are copied, or all of them (the toolbar's buttons, Ctrl+C, Enter). One word alone is copied at once.
//!
//! NOTHING TAKES THE FOREGROUND. Every window here is `WS_EX_NOACTIVATE` and answers a click's activation with `MA_NOACTIVATE` itself
//! (the toolkit answers `MA_ACTIVATE`): the program the user was in keeps the keyboard, a click does not raise an overlay over its own
//! toolbar, and there is nothing to give back. (The one exception is a game that holds the pointer: it lets go only when it is not in
//! front, so there an overlay comes to the front and the game gets it back at the end, `Session::held_by`.) So Escape is not read from a focused window. While the overlay is up a hook for that one
//! key (`rf_win::snip::escape`) reports it AND swallows it, so the same Escape does not also cancel the dialog or leave the full-screen
//! video underneath; if the hook cannot be installed the key's state is looked at instead (`place::escape_down`) and the key does reach
//! the other program. Every other key still goes to the program underneath.
//!
//! NOTHING STAYS UP BY ITSELF. An overlay that is up is taken away when another program comes to the front (Alt+Tab, a call, a lock
//! screen), when a monitor is plugged or unplugged, and after two minutes (`plan::SessionWatch`); a picture that has not come in ten
//! seconds is given up. Every failure before the overlay stands ends in the notice "Alıntı alınamadı", never in silence. A second start
//! while an overlay is up closes it and begins again.
//!
//! THE FILES
//! | file | what |
//! |---|---|
//! | `plan.rs` | pure: where the toolbar and the notice go, what is dimmed, the notice's words and rules, the Escape edge |
//! | `finish.rs` | the cut, the formats, the clipboard and the file, over a clipboard trait |
//! | `overlay.rs` | the window of one monitor |
//! | `toolbar.rs` | Bölge / Pencere / Tam ekran and the close button, on HyperGlass |
//! | `pick.rs` | pure: which words of an area drawn for its text are picked |
//! | `notice.rs` | "Panoya kopyalandı" and Kaydet, in the dock's tone |
//! | `files.rs` | the text of picture files and PDFs to the clipboard |
//! | `links.rs` | pure: an address in the picked text that can be opened |
//! | `texts.rs` | the last copied texts and the window to put one right in |
//! | `text_key.rs` | the global shortcut that takes the text of an area instead of its picture |

pub mod files;
mod finish;
mod links;
pub mod notice;
mod overlay;
pub mod pick;
pub mod plan;
pub mod text_key;
mod texts;
mod toolbar;

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use gpui::*;
use rf_core::desktop::geom::Rect;
use rf_win::desktop::monitors::MonitorInfo;
use rf_win::snip::capture::Captured;
use rf_win::snip::escape::{EscapeGrab, WordKey};
use rf_win::snip::geom::Monitor;
use rf_win::snip::model::Model;
use rf_win::snip::pointer::Pointer;

use crate::settings::Settings;
use crate::t;
use finish::Source;
use notice::NoticeView;
use overlay::OverlayView;
use toolbar::ToolbarView;

/// `rustyfiles.exe --snip`.
pub const ARG: &str = "--snip";

/// Whether the first command-line argument asks for the standalone snip.
pub fn is_arg(first: Option<&str>) -> bool {
    first == Some(ARG)
}

/// A picture is being taken (between the key and the overlay).
static CAPTURING: AtomicBool = AtomicBool::new(false);
/// Threads that are cutting and copying (between the release and the notice).
static WORKING: AtomicUsize = AtomicUsize::new(0);
/// This process is `--snip`: it ends when the snip is over.
static STANDALONE: AtomicBool = AtomicBool::new(false);

/// What the overlay's windows share: the model (the mode, the drag, the highlight) and the pictures.
pub struct State {
    pub model: Model,
    /// One per monitor, in the model's order.
    pub sources: Vec<Source>,
    /// The text of the area is wanted, not its picture (the toolbar's "Metin").
    pub text: bool,
    /// The area whose words are being picked.
    pub pick: Option<pick::Pick>,
    /// The last text of [`State::pick`] that was put on the clipboard, and what came of it (`None` while it is on its way).
    pub copied: Option<(String, Option<plan::TextRead>)>,
}

/// The text is copied without its line breaks (the button "Tek satır"). It stays so until it is pressed again.
static ONE_LINE: AtomicBool = AtomicBool::new(false);
/// The one language the text is read in (its tag); `None`: all that Windows has here.
static LANGUAGE: Mutex<Option<String>> = Mutex::new(None);
/// The languages Windows can read here, as the last reading found them.
static LANGUAGES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// Asks Windows which languages it reads. Blocks: a worker thread only.
fn note_languages() {
    *LANGUAGES.lock().unwrap_or_else(|e| e.into_inner()) = rf_win::ocr::languages();
}

fn language() -> Option<String> {
    LANGUAGE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The language after the one in use: all of them, then each by itself.
fn next_language(now: Option<&str>, all: &[(String, String)]) -> Option<String> {
    let next = now.map_or(0, |now| all.iter().position(|(tag, _)| tag == now).map_or(all.len(), |i| i + 1));
    all.get(next).map(|(tag, _)| tag.clone())
}

/// The names of the languages Windows can read here ("English (United States), العربية"), without the countries when that is enough.
fn language_names() -> String {
    let all = LANGUAGES.lock().unwrap_or_else(|e| e.into_inner());
    let mut names: Vec<&str> = all.iter().map(|(_, name)| name.split(" (").next().unwrap_or(name)).collect();
    names.dedup();
    names.join(", ")
}

impl State {
    /// What goes to the clipboard: the picked words or all of them, on one line when that is wanted.
    fn wanted(&self) -> Option<String> {
        let text = self.pick.as_ref()?.wanted()?;
        Some(if ONE_LINE.load(Ordering::Relaxed) { rf_win::ocr::one_line(&text) } else { text })
    }
}

/// The overlay that is up.
struct Session {
    state: Entity<State>,
    overlays: Vec<WindowHandle<OverlayView>>,
    toolbar: Option<WindowHandle<ToolbarView>>,
    /// The toolbar's window and the monitor it is on.
    toolbar_at: Option<(isize, Monitor)>,
    // (kept alive: dropping them stops them)
    _tasks: Vec<Task<()>>,
    /// The hook that takes Escape from the program underneath; it goes off with the session.
    _escape: Option<EscapeGrab>,
    /// The window in front that held the pointer, a game (Discord 2026-12-28: the area could not be picked, the mouse stayed in the
    /// middle). An overlay took the front from it; it gets it back when the overlay goes.
    held_by: Option<isize>,
}

impl Global for Session {}

/// The notice that is up.
struct NoticeHost {
    handle: WindowHandle<NoticeView>,
}

impl Global for NoticeHost {}

/// Whether anything of a snip is going on in this process: a picture being taken, the overlay, a copy being made, the notice. The main
/// app asks it when a window closes: in the notification area the overlay's windows are the only ones, and the first of them to
/// close would take the others and the notice with it as left-overs of the last window (`last_window::settle`).
pub fn going_on(cx: &App) -> bool {
    !plan::nothing_left(CAPTURING.load(Ordering::Relaxed), WORKING.load(Ordering::Relaxed), cx.has_global::<Session>(), cx.has_global::<NoticeHost>() || texts::is_open())
}

/// A snip is over; a `--snip` process has nothing more to do when nothing of it is left.
fn ended(cx: &mut App) {
    if STANDALONE.load(Ordering::Relaxed) && !going_on(cx) {
        cx.quit();
    }
}

/// Work that has to finish whatever becomes of the windows (a write to the disk) is counted from here...
fn work_begin() {
    WORKING.fetch_add(1, Ordering::Relaxed);
}

/// ... to here.
fn work_end(cx: &mut App) {
    WORKING.fetch_sub(1, Ordering::Relaxed);
    ended(cx);
}

/// `--snip` while rustyfiles runs (issue 2810): the running one is asked for the snip over its pipe and this process ends, so a snip
/// from a hotkey tool comes as fast as from the dock's own button (a new process has the program, its settings and the graphics
/// devices to load first). False when nobody answers (none runs, or it runs as administrator and this one does not): this process
/// takes the snip itself, as before. Called before anything else of the start-up.
pub fn hand_over() -> bool {
    // (a copy started for a test never hands over)
    if std::env::var_os("RUSTYFILES_MULTI_INSTANCE").is_some() {
        return false;
    }
    // the dock first: its own panels stay open while a snip of its own is up, so they can be in the picture (see `active`); then the
    // main app, which may have no window at all (the notification area)
    use rf_win::single_instance::{instance_name, send_to};
    send_to(crate::dock::control::APP, ARG) || send_to(&instance_name(), ARG)
}

/// `--snip`: the process is only this. Called once the application runs.
pub fn run_standalone(cx: &mut App) {
    STANDALONE.store(true, Ordering::Relaxed);
    // (the hand-over to HyperSnip is decided here and now: this process has nothing else to do, and `start`'s hand-over runs on a task
    // that `ended` below would not wait for, so the process ended before HyperSnip was started)
    if cx.try_global::<Settings>().is_some_and(|s| s.hypersnip_snip) && hand_to_hypersnip() {
        cx.quit();
        return;
    }
    start_own(false, cx);
    // (nothing started: nothing to wait for)
    ended(cx);
}

/// Win+Shift+S as a registered hotkey too, while the keyboard layer takes the Windows-key chords (no Explorer is the shell) or
/// beside Explorer when desktop cover and hidden taskbar are both running (issue 6350).
///
/// WHY: the layer's hook runs without administrator rights, and Windows does not give such a hook the keys pressed while a program
/// running as administrator is in front (UIPI). With Explorer the shell that only meant Windows' own snipping tool answered; with no
/// Explorer nothing did, and Win+Shift+S did nothing over an elevated window. Beside Explorer with desktop cover and hidden taskbar
/// active, Explorer also leaves Win+Shift+S unregistered. A hotkey registered with Windows is answered whatever is in front; the two
/// never both fire (when the hook sees the chord it swallows the S, and Windows never matches the hotkey), and if Explorer still owns
/// the chord Windows refuses the duplicate registration. Registering waits for the hotkey thread's answer, so it is done off the
/// interface thread.
pub fn set_backup_hotkey(on: bool, cx: &mut App) {
    static WANT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
    let want = if on { 2 } else { 1 };
    if WANT.swap(want, std::sync::atomic::Ordering::Relaxed) == want {
        return;
    }
    if on {
        static ROUTED: std::sync::Once = std::sync::Once::new();
        ROUTED.call_once(|| {
            let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
            rf_win::hotkey::set_third_handler(move || {
                let _ = tx.unbounded_send(());
            });
            cx.spawn(async move |cx| {
                use futures::StreamExt;
                while rx.next().await.is_some() {
                    log::info!("win+shift+s: the registered hotkey answered (the keyboard hook did not see the chord)");
                    cx.update(start);
                }
            })
            .detach();
        });
    }
    let _ = std::thread::Builder::new().name("snip-hotkey".into()).spawn(move || {
        if let Err(e) = rf_win::hotkey::set_third(on.then_some("win-shift-s")) {
            log::warn!("win+shift+s could not be registered as a hotkey: {e:?}");
        }
    });
}

/// Starts a snip after `wait` (the control centre's button: its panel is put away first, so that it is not in the picture).
pub fn start_after(wait: Duration, cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(wait).await;
        cx.update(start);
    })
    .detach();
}

/// A snip is being handed to HyperSnip (its program is being looked for and started): a second press meanwhile is not a second
/// hand-over.
static HANDING: AtomicBool = AtomicBool::new(false);

/// HyperSnip's id in `addons.json`.
pub const HYPERSNIP_ADDON: &str = "hypersnip";

/// Starts a snip. With the HyperSnip add-on installed (and its switch on, as it is once installed) the snip is HyperSnip's: Win+Shift+S,
/// the control centre's button and `--snip` all start `hypersnip.exe --snip`, which asks a running HyperSnip or takes one snip itself.
/// Looking for the program and starting it happen off the interface thread; if either fails the built-in snip runs as before, so the
/// keys never do nothing.
pub fn start(cx: &mut App) {
    let wanted = cx.try_global::<Settings>().is_some_and(|s| s.hypersnip_snip);
    if !wanted {
        return start_own(false, cx);
    }
    if HANDING.swap(true, Ordering::Relaxed) {
        return;
    }
    cx.spawn(async move |cx| {
        let handed = cx.background_executor().spawn(async { hand_to_hypersnip() }).await;
        cx.update(|cx| {
            HANDING.store(false, Ordering::Relaxed);
            if !handed {
                start_own(false, cx);
            }
        });
    })
    .detach();
}

/// Starts `hypersnip.exe --snip` when the add-on is installed; false when it is not, or did not start.
fn hand_to_hypersnip() -> bool {
    let Some(exe) = crate::addons::program(HYPERSNIP_ADDON) else {
        // (a warning, not a note: the switch is on, so the user expects HyperSnip, and the log must say why the built-in came)
        log::warn!("snip: HyperSnip is not installed where rustyfiles looks ({:?}), the built-in snip runs", crate::addons::root());
        return false;
    };
    match std::process::Command::new(&exe).arg("--snip").spawn() {
        Ok(_) => {
            log::info!("snip: handed to HyperSnip");
            true
        }
        Err(e) => {
            log::warn!("snip: HyperSnip did not start ({e}), the built-in snip runs");
            false
        }
    }
}

/// Starts the built-in snip for the text of an area ([`text_key`]).
pub fn start_text(cx: &mut App) {
    start_own(true, cx);
}

/// The built-in snip: the screen is captured on a thread, then the overlay opens, for text instead of a picture with `text`. An overlay that is already up is closed and the
/// snip begins again; nothing is done while a picture is being taken or a copy is being made.
fn start_own(text: bool, cx: &mut App) {
    let had_session = close_session(cx).is_some();
    if busy_for_start(cx) {
        log::info!("snip: one is already going on");
        return;
    }
    // the last snip's notice (or overlay) is put away first; the screen needs a moment to show the desktop without it
    let settle = cx.has_global::<NoticeHost>() || had_session;
    close_notice_window(cx);
    CAPTURING.store(true, Ordering::Relaxed);
    let (tx, rx) = futures::channel::oneshot::channel();
    let spawned = std::thread::Builder::new().name("rf-snip-capture".into()).spawn(move || {
        if settle {
            std::thread::sleep(Duration::from_millis(90));
        }
        let _ = tx.send(rf_win::snip::capture::capture_all());
    });
    if let Err(e) = spawned {
        CAPTURING.store(false, Ordering::Relaxed);
        return fail(&format!("the capture thread could not be started: {e}"), &[], cx);
    }
    cx.spawn(async move |cx| {
        // (a picture that never comes must not hold every later snip back: after the ceiling the wait is given up, and the thread, if
        // it ever answers, finds nobody)
        let timer = cx.background_executor().timer(Duration::from_millis(plan::CAPTURE_MAX_MS));
        let res = match futures::future::select(rx, timer).await {
            futures::future::Either::Left((r, _)) => Some(r),
            futures::future::Either::Right(_) => None,
        };
        cx.update(|cx| {
            CAPTURING.store(false, Ordering::Relaxed);
            match res {
                Some(Ok(Ok(captured))) => begin(captured, text, cx),
                Some(Ok(Err(e))) => fail(&format!("the screen could not be captured: {e}"), &[], cx),
                Some(Err(_)) => fail("the capture thread ended without a picture", &[], cx),
                None => fail("the capture did not finish in time", &[], cx),
            }
        });
    })
    .detach();
}

/// Something went wrong before the overlay could stand. The user pressed a key (or a button) and must hear that nothing came of it:
/// the notice says "Alıntı alınamadı" on the monitor under the pointer. `monitors` may be empty (the capture did not get far enough to
/// know them); they are read then.
fn fail(why: &str, monitors: &[Monitor], cx: &mut App) {
    log::warn!("snip: {why}");
    let owned;
    let monitors = if monitors.is_empty() {
        owned = rf_win::snip::capture::monitors();
        &owned[..]
    } else {
        monitors
    };
    if monitors.is_empty() {
        return ended(cx);
    }
    let on = plan::toolbar_monitor(rf_win::snip::place::cursor(), monitors);
    open_notice(finish::Made::failed(why), on, monitors, cx);
}

/// Whether a capture or an interactive snip overlay is currently active.
pub fn active(cx: &App) -> bool {
    CAPTURING.load(Ordering::Relaxed) || cx.has_global::<Session>()
}

/// A snip may start unless a picture is being taken, an overlay is up or a copy is being made (a notice does not hold one back).
fn busy_for_start(cx: &App) -> bool {
    CAPTURING.load(Ordering::Relaxed) || WORKING.load(Ordering::Relaxed) > 0 || cx.has_global::<Session>()
}

fn display_of(m: &Monitor, infos: &[MonitorInfo], cx: &App) -> Option<DisplayId> {
    let info = infos.iter().find(|i| i.rect == m.rect)?;
    cx.displays()
        .into_iter()
        .find(|d| {
            let b = d.bounds();
            crate::shell::cover::is_same_display((f32::from(b.origin.x), f32::from(b.origin.y), f32::from(b.size.width), f32::from(b.size.height)), info)
        })
        .map(|d| d.id())
}

/// A pop-up of the toolkit made hidden: it is shown by `rf_win::snip::place` once it has its place, so it does not flash in the wrong one.
fn hidden_popup(x: f32, y: f32, w: f32, h: f32, display: Option<DisplayId>, background: WindowBackgroundAppearance) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(point(px(x), px(y)), size(px(w), px(h))))),
        display_id: display,
        titlebar: None,
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: background,
        ..Default::default()
    }
}

fn begin(captured: Captured, text: bool, cx: &mut App) {
    let Captured { shot, monitors, windows, took } = captured;
    log::info!("snip: {} monitor(s) captured in {} ms, {} window(s) listed", monitors.len(), took.as_millis(), windows.len());
    let mut sources = Vec::with_capacity(shot.parts.len());
    for (rect, f) in shot.parts {
        // (the bytes move into the picture: no second copy of a screen)
        let Some(source) = Source::from_frame(rect, f) else {
            return fail("a captured picture is not the size it says", &monitors, cx);
        };
        sources.push(source);
    }
    if sources.len() != monitors.len() {
        return fail(&format!("{} pictures for {} monitors", sources.len(), monitors.len()), &monitors, cx);
    }
    let infos = rf_win::desktop::monitors::list();
    // (read before our own windows are there)
    let held_by = Some(rf_win::snip::place::foreground()).filter(|&w| w != 0 && !rf_win::snip::place::is_ours(w) && rf_win::switcher::pointer_is_held());
    let pointer = rf_win::snip::place::cursor();
    let on = plan::toolbar_monitor(pointer, &monitors);
    let state = cx.new(|_| State { model: Model::new(monitors.clone(), windows), sources: sources.clone(), text, pick: None, copied: None });
    rf_win::snip::pointer::set(Pointer::Cross);

    let mut overlays = Vec::new();
    let mut placed: Vec<(isize, Rect)> = Vec::new();
    for (i, m) in monitors.iter().enumerate() {
        let (x, y, w, h) = crate::shell::cover::logical_bounds(m.rect, m.scale);
        let opts = hidden_popup(x, y, w, h, display_of(m, &infos, cx), WindowBackgroundAppearance::Opaque);
        let (st, image) = (state.clone(), sources[i].image.clone());
        match cx.open_window_sync(opts, move |_, cx| cx.new(|cx| OverlayView::new(i, st, image, cx))) {
            Ok(h) => {
                if let Ok(hwnd) = h.update(cx, |_, window, _| crate::look::window::hwnd_of(window)) {
                    placed.push((hwnd, m.rect));
                    overlays.push(h);
                }
            }
            Err(e) => log::warn!("snip: a window for a monitor could not be made: {e:#}"),
        }
    }
    if overlays.is_empty() {
        return fail("no overlay window could be made", &monitors, cx);
    }
    // the sources are held by the state and the views; this local copy is not needed any more
    drop(sources);

    let bar = plan::toolbar_rect(&monitors[on]);
    let (bx, by, bw, bh) = crate::shell::cover::logical_bounds(bar, monitors[on].scale);
    let toolbar_hwnd_and_handle = {
        let opts = hidden_popup(bx, by, bw, bh, display_of(&monitors[on], &infos, cx), WindowBackgroundAppearance::Transparent);
        let st = state.clone();
        match cx.open_window_sync(opts, move |window, cx| cx.new(|cx| ToolbarView::new(st, window, cx))) {
            Ok(h) => h.update(cx, |_, window, _| crate::look::window::hwnd_of(window)).ok().map(|hwnd| (hwnd, h)),
            Err(e) => {
                log::warn!("snip: the toolbar could not be made: {e:#}");
                None
            }
        }
    };
    let toolbar = toolbar_hwnd_and_handle.as_ref().map(|(_, h)| *h);
    let toolbar_hwnd = toolbar_hwnd_and_handle.map(|(hwnd, _)| hwnd);

    // Escape: taken away from the program underneath by a hook for that one key while the overlay is up. If the hook cannot be installed
    // the keyboard's state is looked at instead (and the key then also reaches the other program).
    let grab = EscapeGrab::start();
    if grab.is_none() {
        log::warn!("snip: the Escape hook could not be installed; Escape cancels but also reaches the program underneath");
    }
    let started = Instant::now();
    let fg0 = rf_win::snip::place::foreground();
    let fg0_ours = fg0 != 0 && rf_win::snip::place::is_ours(fg0);
    let mut popup = !fg0_ours && fg0 != 0 && rf_win::snip::place::is_our_popup(fg0);
    let mut guard = plan::SessionWatch::new_with_ours(fg0, fg0_ours, rf_win::snip::place::screen_signature());
    let esc = cx.spawn(async move |cx| {
        let mut watch = plan::EscWatch::default();
        loop {
            cx.background_executor().timer(Duration::from_millis(30)).await;
            let keep_going = cx.update(|cx| {
                if !cx.has_global::<Session>() {
                    return false;
                }
                let pressed = if rf_win::snip::escape::active() { rf_win::snip::escape::take_pressed() } else { watch.feed(rf_win::snip::place::escape_down()) };
                if pressed {
                    cancel(cx);
                    return false;
                }
                // nothing else ends an overlay nobody is looking at
                let fg = rf_win::snip::place::foreground();
                let ours = fg != 0 && rf_win::snip::place::is_ours(fg);
                match rf_win::snip::escape::take_word_key() {
                    Some(WordKey::Copy) => {
                        copy_words(cx);
                        return cx.has_global::<Session>();
                    }
                    Some(WordKey::All) => pick_all(cx),
                    None => {}
                }
                let dragging = cx.try_global::<Session>().map(|s| s.state.read(cx)).is_some_and(|s| s.model.dragging() || s.pick.as_ref().is_some_and(pick::Pick::dragging));
                if fg != 0 && !ours && fg != guard.foreground() {
                    popup = rf_win::snip::place::is_our_popup(fg);
                }
                if let Some(why) = guard.check_drag(started.elapsed().as_millis() as u64, fg, ours, popup, dragging, rf_win::snip::place::screen_signature()) {
                    log::info!("snip: ended by the watch: {why:?}");
                    cancel(cx);
                    return false;
                }
                true
            });
            if !keep_going {
                break;
            }
        }
    });
    let toolbar_at = toolbar_hwnd.map(|hwnd| (hwnd, monitors[on]));
    cx.set_global(Session { state, overlays, toolbar, toolbar_at, _tasks: vec![esc], _escape: grab, held_by });

    // the style, the procedure, the place and the show: from the message loop, the overlays first and the toolbar above them
    let bar_handle = toolbar;
    cx.spawn(async move |cx| {
        let mut shown = 0usize;
        let first = placed.first().map(|&(hwnd, _)| hwnd);
        for (hwnd, rect) in placed {
            if let Err(e) = rf_win::snip::place::prepare(hwnd) {
                log::warn!("snip: {e:#}");
                continue;
            }
            if rf_win::snip::place::place(hwnd, rect) {
                shown += 1;
            } else {
                log::warn!("snip: Windows refused to place an overlay");
            }
        }
        if shown == 0 {
            // nothing the user can see stands: the session is not kept (it would be invisible and hold every later snip back)
            cx.update(|cx| {
                close_session(cx);
                fail("no overlay window could be shown", &monitors, cx);
            });
            return;
        }
        // (before the toolbar, which then stands above it)
        if let (Some(_), Some(hwnd)) = (held_by, first) {
            rf_win::window::bring_to_front_quietly(hwnd);
        }
        if let (Some(hwnd), Some(h)) = (toolbar_hwnd, bar_handle) {
            rf_win::snip::place::prepare_small(hwnd);
            rf_win::snip::place::place_small(hwnd, bar);
            cx.update(|cx| {
                let _ = h.update(cx, |v, _, cx| v.start_glass(cx));
            });
        }
    })
    .detach();
}

/// The overlay's windows close and the session ends. Returns what it held, so that the caller can still use its state.
fn close_session(cx: &mut App) -> Option<Session> {
    if !cx.has_global::<Session>() {
        return None;
    }
    let s = cx.remove_global::<Session>();
    if let Some((text, Some(plan::TextRead::Copied { .. }))) = &s.state.read(cx).copied {
        texts::remember(text.clone());
    }
    // (only while the front is still ours: a program that came up meanwhile keeps it)
    if let Some(game) = s.held_by.filter(|_| rf_win::snip::place::is_ours(rf_win::snip::place::foreground())) {
        rf_win::window::bring_to_front_quietly(game);
    }
    for h in &s.overlays {
        let _ = h.update(cx, |v, window, _| {
            v.release_picture(window);
            window.remove_window();
        });
    }
    if let Some(h) = &s.toolbar {
        let _ = h.update(cx, |v, window, _| {
            v.release_glass();
            window.remove_window();
        });
    }
    Some(s)
}

/// Escape, a right click or the close button.
pub fn cancel(cx: &mut App) {
    if close_session(cx).is_some() {
        log::info!("snip: cancelled");
        ended(cx);
    }
}

/// Even in the dock process a snip uses the chosen family, independent of Start's search field.
pub(crate) fn ui_font(cx: &App) -> gpui::SharedString {
    cx.global::<rf_ui::Theme>().font_family.clone()
}

/// The user took `region` (device px of the virtual screen): the overlay goes away at once and the rest happens on a thread. For its
/// text it stays, see [`read_words`].
fn take(region: Rect, cx: &mut App) {
    if cx.try_global::<Session>().is_some_and(|s| s.state.read(cx).text) {
        return read_words(region, cx);
    }
    let Some(session) = close_session(cx) else { return };
    let (sources, monitors) = {
        let st = session.state.read(cx);
        (st.sources.clone(), st.model.monitors().to_vec())
    };
    drop(session);
    let on = plan::notice_monitor(&region, &monitors);
    let autosave = cx.try_global::<Settings>().is_some_and(|s| s.snip_autosave);
    if cx.try_global::<Settings>().is_some_and(|s| s.snip_sound) {
        rf_win::sound::shutter();
    }
    work_begin();
    let (tx, rx) = futures::channel::oneshot::channel();
    let spawned = std::thread::Builder::new().name("rf-snip-copy".into()).spawn(move || {
        let made = finish::run(&sources, region, autosave);
        // (the pictures go with this thread: the memory is back before the notice has been read)
        drop(sources);
        let _ = tx.send(made);
    });
    if let Err(e) = spawned {
        // (the failure notice first: a `--snip` process ends when nothing is left, and the notice is what is left)
        fail(&format!("the copy thread could not be started: {e}"), &monitors, cx);
        return work_end(cx);
    }
    cx.spawn(async move |cx| {
        let made = rx.await;
        cx.update(|cx| {
            WORKING.fetch_sub(1, Ordering::Relaxed);
            match made {
                Ok(m) => open_notice(m, on, &monitors, cx),
                Err(_) => ended(cx),
            }
        });
    })
    .detach();
}

/// The area `region` was drawn for its text: it is read on a thread while the overlay stands, then its words can be picked.
fn read_words(region: Rect, cx: &mut App) {
    static ID: AtomicU64 = AtomicU64::new(0);
    let Some(state) = cx.try_global::<Session>().map(|s| s.state.clone()) else { return };
    let id = ID.fetch_add(1, Ordering::Relaxed);
    let sources = state.update(cx, |s, cx| {
        s.pick = Some(pick::Pick::new(id, region));
        s.copied = None;
        cx.notify();
        s.sources.clone()
    });
    rf_win::snip::pointer::set(Pointer::Busy);
    place_toolbar(Some(region), cx);
    let (tx, rx) = futures::channel::oneshot::channel();
    let spawned = std::thread::Builder::new().name("rf-snip-ocr".into()).spawn(move || {
        let answer = finish::for_text(&sources, region, language().as_deref());
        note_languages();
        let _ = tx.send(answer);
    });
    if let Err(e) = spawned {
        return end_with(finish::Made::failed(&format!("the reading thread could not be started: {e}")), region, cx);
    }
    // (an overlay that went away meanwhile, or another area: the answer is nobody's)
    let state = state.downgrade();
    cx.spawn(async move |cx| {
        let answer = rx.await;
        cx.update(|cx| {
            let Some(state) = state.upgrade().filter(|_| cx.has_global::<Session>()) else { return };
            if state.read(cx).pick.as_ref().is_none_or(|p| p.id != id) {
                return;
            }
            let Ok((made, read)) = answer else {
                return end_with(finish::Made::failed("the reading thread ended without an answer"), region, cx);
            };
            match read {
                Ok(text) if text.words().count() > 1 || text.doubtful().0 > 0 => {
                    rf_win::snip::escape::watch_words(true);
                    state.update(cx, |s, cx| {
                        if let Some(p) = &mut s.pick {
                            p.set_text(text);
                        }
                        cx.notify();
                    });
                    rf_win::snip::pointer::set(Pointer::Text);
                    // (all of it at once: whoever wants no more than the text is done here)
                    copy_picked(cx);
                }
                // one word: there is nothing to pick; none: the notice says so
                Ok(text) => copy_and_end(text.all(), made, region, cx),
                Err(e) => end_with(finish::Made { text: Some(notice::unread(&e)), ..made }, region, cx),
            }
        });
    })
    .detach();
}

/// The overlay goes away and the notice comes, on the monitor of `region`.
fn end_with(made: finish::Made, region: Rect, cx: &mut App) {
    let Some(session) = close_session(cx) else { return };
    let monitors = session.state.read(cx).model.monitors().to_vec();
    drop(session);
    open_notice(made, plan::notice_monitor(&region, &monitors), &monitors, cx);
}

/// The picked words (all of them when none is picked) go to the clipboard, and the overlay stays for other ones.
pub fn copy_picked(cx: &mut App) {
    let Some(state) = cx.try_global::<Session>().map(|s| s.state.clone()) else { return };
    let Some(text) = state.read(cx).wanted() else { return };
    // (there already, or on its way; one that another program kept out is tried again)
    if state.read(cx).copied.as_ref().is_some_and(|(t, said)| *t == text && *said != Some(plan::TextRead::NotCopied)) {
        return;
    }
    state.update(cx, |s, cx| {
        s.copied = Some((text.clone(), None));
        cx.notify();
    });
    let state = state.downgrade();
    work_begin();
    cx.spawn(async move |cx| {
        let said = notice::copy(text.clone()).await;
        cx.update(|cx| {
            if let Some(state) = state.upgrade() {
                state.update(cx, |s, cx| {
                    if let Some((_, answer)) = s.copied.as_mut().filter(|(t, _)| *t == text) {
                        *answer = Some(said);
                        cx.notify();
                    }
                });
            }
            work_end(cx);
        });
    })
    .detach();
}

/// The picking is over: the overlay goes away and the notice says what is on the clipboard. Nothing while the area is read.
pub fn copy_words(cx: &mut App) {
    let Some(state) = cx.try_global::<Session>().map(|s| s.state.clone()) else { return };
    let Some((text, area)) = state.read(cx).wanted().zip(state.read(cx).pick.as_ref().map(|p| p.area)) else { return };
    let size = (area.width() as u32, area.height() as u32);
    let outcome = plan::Outcome { size: Some(size), copied: Err("only the text was wanted".into()), saved: None, has_png: false };
    if cx.try_global::<Settings>().is_some_and(|s| s.snip_sound) {
        rf_win::sound::shutter();
    }
    let made = finish::Made { outcome, png: None, text: None };
    // (it is there already, unless another program kept the clipboard to itself)
    let there = state.read(cx).copied.as_ref().filter(|(t, _)| *t == text).and_then(|(_, said)| said.clone()).filter(|said| matches!(said, plan::TextRead::Copied { .. }));
    match there {
        Some(said) => end_with(finish::Made { text: Some(said), ..made }, area, cx),
        None => copy_and_end(text, made, area, cx),
    }
}

/// Puts `text` on the clipboard, then the overlay goes away and the notice says what came of it.
fn copy_and_end(text: String, made: finish::Made, region: Rect, cx: &mut App) {
    let Some(state) = cx.try_global::<Session>().map(|s| s.state.downgrade()) else { return };
    work_begin();
    cx.spawn(async move |cx| {
        let said = notice::copy(text.clone()).await;
        if matches!(said, plan::TextRead::Copied { .. }) {
            texts::remember(text);
        }
        cx.update(|cx| {
            // (the overlay may be gone by now, or be another one's)
            if state.upgrade().is_some_and(|s| cx.try_global::<Session>().is_some_and(|now| now.state == s)) {
                end_with(finish::Made { text: Some(said), ..made }, region, cx);
            }
            work_end(cx);
        });
    })
    .detach();
}

/// Ctrl+A.
fn pick_all(cx: &mut App) {
    let Some(state) = cx.try_global::<Session>().map(|s| s.state.clone()) else { return };
    state.update(cx, |s, cx| {
        if let Some(p) = &mut s.pick {
            p.pick_all();
        }
        cx.notify();
    });
    copy_picked(cx);
}

/// The button "Tek satır": the same words again, with or without their line breaks.
fn toggle_one_line(cx: &mut App) {
    ONE_LINE.fetch_xor(true, Ordering::Relaxed);
    copy_picked(cx);
}

/// The button with the languages: the area is read again in the next one.
fn read_in_next_language(cx: &mut App) {
    let Some(area) = cx.try_global::<Session>().and_then(|s| s.state.read(cx).pick.as_ref().filter(|p| !p.reading()).map(|p| p.area)) else { return };
    let next = next_language(language().as_deref(), &LANGUAGES.lock().unwrap_or_else(|e| e.into_inner()));
    *LANGUAGE.lock().unwrap_or_else(|e| e.into_inner()) = next;
    rf_win::snip::escape::watch_words(false);
    read_words(area, cx);
}

/// The overlay goes without a notice, and `then` runs: the text is on the clipboard, and something else shows it now.
fn leave_for(cx: &mut App, then: impl FnOnce(&mut App)) {
    // (counted as work, so that a `--snip` process does not end between the two)
    work_begin();
    close_session(cx);
    then(cx);
    work_end(cx);
}

/// The pencil: the text in a window, to put it right before it is copied again.
fn edit_words(cx: &mut App) {
    let Some(text) = cx.try_global::<Session>().and_then(|s| s.state.read(cx).wanted()) else { return };
    leave_for(cx, |cx| {
        texts::remember(text);
        texts::open(cx);
    });
}

/// Windows' page for its languages: the text recognition is a part of a language.
fn add_language(cx: &mut App) {
    leave_for(cx, |cx| open_address("ms-settings:regionlanguage".into(), cx));
}

/// Opens an address with the program Windows opens such with, off this thread.
fn open_address(address: String, cx: &mut App) {
    rf_win::look::win::allow_any_foreground();
    work_begin();
    cx.spawn(async move |cx| {
        let open = move || crate::dock::panel_parts::open_now("snip: the address was not opened", move || rf_win::shell::open(std::path::Path::new(&address)));
        cx.background_executor().spawn(async move { open() }).await;
        cx.update(work_end);
    })
    .detach();
}

/// Looks for the text on the web, with the search engine of the Settings. The first 300 characters: more is no question.
fn search_web(text: &str, cx: &mut App) {
    let engine = cx.try_global::<Settings>().map(|s| s.web_search).unwrap_or(crate::settings::WebSearch::Google);
    let text: String = rf_win::ocr::one_line(text).chars().take(300).collect();
    if !text.is_empty() {
        open_address(crate::quick_search::web_url(engine, &text), cx);
    }
}

fn search_words(cx: &mut App) {
    let Some(text) = cx.try_global::<Session>().and_then(|s| s.state.read(cx).wanted()) else { return };
    leave_for(cx, |cx| search_web(&text, cx));
}

fn open_words(cx: &mut App) {
    let Some(link) = cx.try_global::<Session>().and_then(|s| s.state.read(cx).wanted()).and_then(|t| links::link_in(&t)) else { return };
    leave_for(cx, |cx| open_address(link, cx));
}

/// Back from the words to drawing an area.
pub fn draw_again(cx: &mut App) {
    let Some(state) = cx.try_global::<Session>().map(|s| s.state.clone()) else { return };
    rf_win::snip::escape::watch_words(false);
    state.update(cx, |s, cx| {
        s.pick = None;
        s.copied = None;
        cx.notify();
    });
    rf_win::snip::pointer::set(Pointer::Cross);
    place_toolbar(None, cx);
}

/// The toolbar at its place, or out of the way of the area whose words are picked.
fn place_toolbar(area: Option<Rect>, cx: &mut App) {
    let Some((hwnd, m)) = cx.try_global::<Session>().and_then(|s| s.toolbar_at) else { return };
    let rect = area.map_or_else(|| plan::toolbar_rect(&m), |a| plan::toolbar_rect_beside(&m, &a));
    if rf_win::snip::place::rect_of(hwnd) == Some(rect) {
        return;
    }
    // (from the message loop, as at the start)
    cx.spawn(async move |cx| {
        cx.update(|cx| {
            if cx.has_global::<Session>() {
                rf_win::snip::place::place_small(hwnd, rect);
            }
        });
    })
    .detach();
}

fn open_notice(made: finish::Made, on: usize, monitors: &[Monitor], cx: &mut App) {
    let Some(m) = monitors.get(on) else { return ended(cx) };
    let o: &plan::Outcome = &made.outcome;
    log::info!("snip: copied {}, saved {}", o.copied.is_ok(), matches!(o.saved, Some(Ok(_))));
    let infos = rf_win::desktop::monitors::list();
    let work = infos.iter().find(|i| i.rect == m.rect).map_or(m.rect, |i| i.work);
    let rect = plan::notice_rect(m, &work);
    let (x, y, w, h) = crate::shell::cover::logical_bounds(rect, m.scale);
    let opts = hidden_popup(x, y, w, h, display_of(m, &infos, cx), WindowBackgroundAppearance::Transparent);
    let handle = match cx.open_window_sync(opts, move |window, cx| cx.new(|cx| NoticeView::new(made, window, cx))) {
        Ok(h) => h,
        Err(e) => {
            log::warn!("snip: the notice could not be made: {e:#}");
            return ended(cx);
        }
    };
    let Ok(hwnd) = handle.update(cx, |_, window, _| crate::look::window::hwnd_of(window)) else { return ended(cx) };
    cx.set_global(NoticeHost { handle });
    cx.spawn(async move |cx| {
        rf_win::snip::place::prepare_small(hwnd);
        rf_win::snip::place::place_small(hwnd, rect);
        cx.update(|cx| {
            if let Some(h) = cx.try_global::<NoticeHost>().map(|n| n.handle) {
                let _ = h.update(cx, |v, _, cx| v.begin(cx));
            }
        });
    })
    .detach();
}

/// Puts the notice's window away (if there is one) without looking at what ends.
fn close_notice_window(cx: &mut App) {
    if !cx.has_global::<NoticeHost>() {
        return;
    }
    let host = cx.remove_global::<NoticeHost>();
    let _ = host.handle.update(cx, |v, window, _| {
        v.release_glass();
        window.remove_window();
    });
}

/// The notice goes for what one of its buttons opens.
fn leave_notice_for(cx: &mut App, then: impl FnOnce(&mut App)) {
    work_begin();
    close_notice_window(cx);
    then(cx);
    work_end(cx);
}

/// The notice goes (its time is over, or its close button).
fn close_notice(cx: &mut App) {
    close_notice_window(cx);
    ended(cx);
}

/// The Settings page's card for the one setting.
pub fn settings_cards(p: &crate::theme::Palette, s: &Settings) -> Vec<AnyElement> {
    use rf_ui::IconName as L;
    vec![
        crate::settings_view::section(p, t!("Ekran alıntısı (rustyfiles'ın kendi)")),
        // (when the key starts it, once for the group, not inside the first card's line: keylayer.rs `combos_wanted` takes
        // Win+Shift+S only in shell mode, design 2.4, F8)
        crate::settings_spec::note_line(p, t!("Win+Shift+S onu yalnızca rustyfiles Windows kabuğuyken başlatır; öbür durumda denetim merkezindeki düğmeyi ya da rustyfiles.exe --snip'i kullanın."), false).into_any_element(),
        crate::settings_view::card(
            p,
            L::Scissors,
            t!("Her alıntıyı Resimler içindeki Ekran Görüntüleri klasörüne kaydet"),
            Some(t!("Kapalıyken alıntı yalnızca panoya kopyalanır; bildirimdeki Kaydet düğmesi onu elle kaydeder. Açıkken her alıntı ayrıca Ekran alıntısı YYYY-AA-GG SSddss.png adıyla kaydedilir.")),
            crate::settings_view::sw("snip-autosave", p, s.snip_autosave, |s, v| s.snip_autosave = v),
        ),
        crate::settings_view::card(
            p,
            L::Camera,
            t!("Alıntı alınınca ses çal"),
            Some(t!("Bir alan seçip bırakınca kısa, yumuşak bir ses duyulur.")),
            crate::settings_view::sw("snip-sound", p, s.snip_sound, |s, v| s.snip_sound = v),
        ),
    ]
}

#[cfg(test)]
mod tests {
    // (explicit names: a glob would bring in the toolkit's `test` attribute)
    use super::{Settings, WindowBackgroundAppearance, hidden_popup, is_arg, next_language};

    #[test]
    fn the_languages_come_round() {
        let all = [("en-US".to_string(), "English (United States)".to_string()), ("ar-SA".to_string(), "العربية".to_string())];
        let next = |now: Option<&str>| next_language(now, &all);
        assert_eq!([next(None).as_deref(), next(Some("en-US")).as_deref(), next(Some("ar-SA")).as_deref()], [Some("en-US"), Some("ar-SA"), None]);
        assert_eq!(next(Some("fr-FR")), None, "one that is gone: all of them");
        assert_eq!(next_language(None, &[]), None);
    }

    #[test]
    fn only_the_exact_argument_starts_the_standalone_snip() {
        assert!(is_arg(Some("--snip")));
        assert!(!is_arg(Some("--snip-x")));
        assert!(!is_arg(Some("C:\\snip")));
        assert!(!is_arg(None));
    }

    #[test]
    fn the_overlay_windows_are_made_hidden_and_never_take_the_focus() {
        let o = hidden_popup(1.0, 2.0, 300.0, 200.0, None, WindowBackgroundAppearance::Opaque);
        assert!(!o.show && !o.focus, "shown by `place` once placed, never focused");
        assert!(o.titlebar.is_none() && !o.is_movable && !o.is_resizable && !o.is_minimizable);
    }

    #[test]
    fn the_shortcut_for_text_is_on_by_default_and_is_one_windows_can_hold() {
        let s = Settings::default();
        assert!(!s.snip_text_hotkey, "off until it is switched on");
        // (a settings file from before it was there has it too)
        assert!(!serde_json::from_str::<Settings>("{}").unwrap().snip_text_hotkey);
        assert_eq!(crate::keymap_editor::pretty(&s.snip_text_keys), "Win+Shift+T");
        #[cfg(windows)]
        assert!(rf_win::hotkey::parse(&s.snip_text_keys).is_some_and(|(_, vk)| vk == u32::from(b'T')));
        let mut s = s;
        s.snip_text_hotkey = true;
        s.snip_text_keys = "ctrl-alt-o".into();
        let back: Settings = serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
        assert!(back.snip_text_hotkey && back.snip_text_keys == "ctrl-alt-o");
    }

    #[test]
    fn the_settings_card_is_off_by_default_and_changes_its_own_field() {
        let mut s = Settings::default();
        assert!(!s.snip_autosave, "nothing changes for a user who does not ask");
        assert!(s.snip_sound, "the snip sound is on until turned off");
        s.snip_autosave = true;
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(json["snip_autosave"], true);
    }
}
