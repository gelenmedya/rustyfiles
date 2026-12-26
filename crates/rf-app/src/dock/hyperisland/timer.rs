//! The countdown in HyperIsland (`dock_timer`): started from HyperSearch or Start ("timer 10", "focus 25"), shown in the compact form
//! while it runs, with pause, one more minute and stop in the expanded form. What is typed and the counting are `rf_win::dock::timer`.
//!
//! It runs in the Dock's process, whose pipe takes the request from any rustyfiles (`control::start_timer`). It steps aside in full
//! screen: a clock over a film is not wanted, and its end still shows there.
//!
//! FOCUS turns Windows' "Do not disturb" on for its time and off again at its end, unless it was on before. A file beside the settings
//! remembers that it is ours to turn off: a Dock that was ended in the middle leaves it, and the next one puts the notifications back.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use gpui::*;
use rf_win::dock::hyperisland::{Activity, TimerState};
use rf_win::dock::timer::{Request, Timer};

use super::Event;

struct Running {
    timer: Timer,
    _tick: Task<()>,
}

impl Global for Running {}

/// (Windows' performance counter goes on while the PC sleeps, and so does the countdown.)
fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn marker() -> Option<PathBuf> {
    Some(crate::settings::app_dir()?.join("focus-timer-muted"))
}

/// "Do not disturb" on. Blocks: the caller's own thread.
fn mute() {
    use rf_win::toasts::mute;
    // (on already: the user's own choice, which stays when the timer ends)
    if !mute::banners_enabled() {
        return;
    }
    let Some(file) = marker() else { return };
    if std::fs::write(&file, b"").is_ok() && !mute::set_banners_enabled(false) {
        let _ = std::fs::remove_file(file);
    }
}

/// "Do not disturb" off again, if a focus timer turned it on. Blocks.
fn unmute() {
    let Some(file) = marker().filter(|f| f.exists()) else { return };
    if rf_win::toasts::mute::set_banners_enabled(true) {
        let _ = std::fs::remove_file(file);
    }
}

/// Asks for "Do not disturb" on (`true`) or off on one thread of its own, in the order asked for: a focus timer stopped right after
/// its start must not leave the switch on. What comes back is told when it is done.
fn set_quiet(on: bool) -> Receiver<()> {
    static ASK: OnceLock<Sender<(bool, Sender<()>)>> = OnceLock::new();
    let ask = ASK.get_or_init(|| {
        let (tx, rx) = channel::<(bool, Sender<()>)>();
        let spawned = std::thread::Builder::new().name("rf-focus".into()).spawn(move || {
            for (on, done) in rx {
                if on { mute() } else { unmute() }
                let _ = done.send(());
            }
        });
        if let Err(e) = spawned {
            log::warn!("timer: \"do not disturb\" cannot be changed: {e}");
        }
        tx
    });
    let (done, told) = channel();
    let _ = ask.send((on, done));
    told
}

/// HyperIsland starts: a focus timer that an ended Dock left behind is over.
pub(super) fn on_start() {
    if marker().is_some_and(|f| f.exists()) {
        set_quiet(false);
    }
}

pub fn start(request: Request, cx: &mut App) {
    if !cx.has_global::<super::Hyper>() {
        log::info!("timer: HyperIsland is off, nothing to show it in");
        return;
    }
    let was_focus = cx.has_global::<Running>() && cx.global::<Running>().timer.focus;
    if request.focus {
        set_quiet(true);
    } else if was_focus {
        set_quiet(false);
    }
    let timer = Timer::start(request, now_ms());
    cx.set_global(Running { timer, _tick: Task::ready(()) });
    super::apply(Event::Push(activity(&timer)), cx);
    tick(cx);
}

fn activity(t: &Timer) -> Activity {
    let now = now_ms();
    let state = if t.paused() { TimerState::Paused } else { TimerState::Running };
    Activity::Timer { focus: t.focus, text: t.text(now), share: t.share(now), state }
}

/// Shows the time left and sleeps until the shown second changes. Paused, it still tells the island now and then: an activity that
/// is not told of again goes after its few seconds.
fn tick(cx: &mut App) {
    let Some(timer) = cx.try_global::<Running>().map(|r| r.timer) else { return };
    let now = now_ms();
    if timer.over(now) {
        end(cx);
        super::apply(Event::Push(Activity::Timer { focus: timer.focus, text: String::new(), share: 0.0, state: TimerState::Done }), cx);
        if std::env::var_os("RUSTYFILES_MUTE").is_none() {
            rf_win::sound::notify();
        }
        return;
    }
    if !super::target_is_fullscreen(cx) {
        super::apply(Event::Update(activity(&timer)), cx);
    }
    let wait = if timer.paused() { 1000 } else { timer.next_change_ms(now) };
    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_millis(wait)).await;
        cx.update(tick);
    });
    cx.global_mut::<Running>()._tick = task;
}

pub fn toggle(cx: &mut App) {
    if cx.has_global::<Running>() {
        cx.global_mut::<Running>().timer.toggle(now_ms());
        tick(cx);
    }
}

pub fn add_minute(cx: &mut App) {
    if cx.has_global::<Running>() {
        cx.global_mut::<Running>().timer.add(60_000, now_ms());
        tick(cx);
    }
}

/// The user's stop: the capsule goes at once.
pub fn stop(cx: &mut App) {
    if end(cx) {
        super::apply(Event::Remove(rf_win::dock::hyperisland::Kind::Timer), cx);
    }
}

/// The countdown is over, however it ended. False when none ran.
fn end(cx: &mut App) -> bool {
    if !cx.has_global::<Running>() {
        return false;
    }
    if cx.remove_global::<Running>().timer.focus {
        set_quiet(false);
    }
    true
}

/// HyperIsland ends (its switch, or the Dock closing): the timer goes with it, and the process waits a moment for the notifications to
/// be back. (If Windows does not answer, the file is still there for the next start.)
pub(super) fn shutdown(cx: &mut App) {
    if cx.has_global::<Running>() && cx.remove_global::<Running>().timer.focus {
        let _ = set_quiet(false).recv_timeout(Duration::from_millis(500));
    }
}
