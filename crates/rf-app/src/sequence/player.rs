//! The player of one sequence: where it is, whether it runs, what is on the screen and what is wrong. It draws nothing: the picture is
//! drawn by the viewer that owns it, the controls by `bar`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use futures::channel::mpsc::UnboundedReceiver;
use gpui::{AppContext as _, Context, Entity, EventEmitter, FocusHandle, Task, Window};
use parking_lot::Mutex;
use rf_ui::input::InputState;
use rf_win::look::frame::Fault;

use super::bar::{Field, note_text};
use super::bubble::{Smalls, Under};
use super::clock::{Clock, Rate};
use super::route::Route;
use super::reader::{Event, Folder, Found, Mode, Reader, Shape, Shot, Source};
use super::timeline::{Stamp, Timeline};
use crate::settings::SequenceEnd;

/// The speeds offered, in frames per second.
pub const SPEEDS: &[f32] = &[12., 15., 23.976, 24., 25., 29.97, 30., 50., 60.];

/// Frames that are ready before the clock starts, so that the film does not stumble on its first steps; but the user pressed play and
/// does not wait longer than this for them.
pub(super) const HEAD_START: usize = 8;
const LONGEST_START: Duration = Duration::from_millis(500);

/// Somebody who stays at a picture for this long may press play; walking through the files with the arrows reads nothing ahead.
const LOOKED_AT: Duration = Duration::from_millis(300);

/// A film that was opened starts by itself after this long. An arrow key held down in the list goes on to the next file sooner, so the
/// films it passes read nothing and take nothing from the disk of the one it stops at.
const PASSED_BY: Duration = Duration::from_millis(120);

/// The letters the player has (the viewer knows them before the player is there).
pub const LETTERS: &[&str] = &["j", "k", "l", "p", "n", "f"];

/// Those of them that play and pause, backwards and forwards too: they are a video's too, and can come from the file list.
pub const PLAY_LETTERS: &[&str] = &["k", "p", "j", "l"];

/// How long what was wrong with a frame stays readable: at 24 a second the frame itself is over in no time.
const NOTE_FOR: Duration = Duration::from_millis(1800);

/// A film whose controls were not drawn for this long is not on any screen.
const UNSEEN: Duration = Duration::from_secs(2);

/// A running film asks to be drawn after this long without it. While it waits for a frame nothing changes on the screen, and a window
/// that everybody sees would be taken for one that nobody does.
const ASK_TO_BE_SEEN: Duration = Duration::from_millis(250);

/// Shift and an arrow go this far.
const STRIDE: isize = 10;

/// What the user chose about playing; it is remembered.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    pub fps: f32,
    pub end: SequenceEnd,
    /// Every frame is shown, and the film runs slower where they do not come in time. Else late ones are left out and the tempo stays.
    pub every_frame: bool,
}

/// The slowest and the fastest speed that can be typed.
pub const SPEED_LIMITS: std::ops::RangeInclusive<f32> = 1.0..=240.0;

/// The film since its clock was last started.
#[derive(Clone, Copy)]
struct Run {
    clock: Clock,
    /// Where it was then, and in which direction it went.
    from: usize,
    back: bool,
    /// How many frames of it have been gone through.
    steps: u64,
}

enum Phase {
    Stopped,
    /// Play is on, the first frames are being read.
    Starting { since: Instant },
    Rolling(Run),
}

/// Why the film stopped by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Halt {
    /// The folder is not there: the disk is out, the network is gone, the folder was deleted.
    FolderGone,
    /// Every frame was tried and none of them can be read.
    NothingReads,
}

/// What is wrong with a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Note {
    pub number: i64,
    pub fault: Fault,
}

pub enum PlayerEvent {
    /// The user settled on a frame: the whole picture of it can be loaded.
    Settled,
    Options(Options),
}

pub struct Player {
    reader: Reader,
    line: Arc<Timeline>,
    phase: Phase,
    slot: usize,
    lap: u64,
    /// The frame on the screen, and the slot it belongs to.
    shown: Option<(i64, Arc<Shot>)>,
    options: Options,
    /// The direction the film goes in.
    back: bool,
    note: Option<(Note, Instant)>,
    /// A file whose picture is there but which does not read to its end: the frame, the file's state, and what is wrong.
    cut: Option<(i64, Stamp, Fault)>,
    /// A frame number that was typed and has no file; the nearest one is on the screen.
    asked: Option<i64>,
    halt: Option<Halt>,
    /// The film goes on by itself when the folder is back.
    go_on: bool,
    /// Dragging along the bar; true when the film ran before.
    scrubbing: Option<bool>,
    hidden: bool,
    /// When the controls were last drawn.
    drawn: Instant,
    /// The frame that was on the screen then.
    drawn_number: Option<i64>,
    rate: Rate,
    /// When the log last said how the film runs.
    logged: Instant,
    /// The field for a frame number or a speed, while it is open.
    entry: Option<Entry>,
    ticker: Option<Ticker>,
    settle: Option<Task<()>>,
    forget: Option<Task<()>>,
    /// The slot under the pointer, and whether the list of speeds is open (the bar's own).
    hover: Option<usize>,
    /// The small pictures for the bubble over the bar.
    pub(super) smalls: Smalls,
    pub(super) speeds_open: bool,
    /// When a press outside closed the list: the same press on its button does not open it again.
    speeds_closed: Option<Instant>,
    /// Which frame of how many is on the screen, for the bar's hint.
    pub(super) count: std::rc::Rc<std::cell::Cell<(i64, i64)>>,
    /// The bar's place on the screen, for the pointer.
    pub(super) track: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    _listen: Task<()>,
}

struct Entry {
    field: Field,
    input: Entity<InputState>,
    /// What had the keyboard before.
    before: Option<FocusHandle>,
}

impl EventEmitter<PlayerEvent> for Player {}

/// Wakes the player when a frame is due, on a thread of its own: the interface's timers come up to 15 ms late on Windows.
struct Ticker {
    stop: Arc<AtomicBool>,
    clock: Arc<Mutex<Clock>>,
    _task: Task<()>,
}

impl Drop for Ticker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Ticker {
    fn new(clock: Clock, cx: &mut Context<Player>) -> Ticker {
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
        let clock = Arc::new(Mutex::new(clock));
        let (stopped, now_is) = (stop.clone(), clock.clone());
        let _ = std::thread::Builder::new().name("rf-frames-clock".into()).spawn(move || {
            while !stopped.load(Ordering::Relaxed) {
                let now = Instant::now();
                let next = now_is.lock().next(now);
                std::thread::sleep(next.saturating_duration_since(now));
                if tx.unbounded_send(()).is_err() {
                    return;
                }
            }
        });
        let task = cx.spawn(async move |this, cx| {
            while rx.next().await.is_some() {
                // (when the interface was busy for a while, the ticks that piled up are one)
                while rx.try_recv().is_ok() {}
                if this.update(cx, |p, cx| p.tick(Instant::now(), cx)).is_err() {
                    return;
                }
            }
        });
        Ticker { stop, clock, _task: task }
    }
}

impl Player {
    pub fn new(line: Timeline, name: &str, shape: Shape, budget: usize, options: Options, cx: &mut Context<Self>) -> Self {
        let ext = std::path::Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_string();
        let source = Folder { dir: line.dir.clone(), ext };
        Self::with_source(line, name, Box::new(source), shape, budget, options, cx)
    }

    fn with_source(line: Timeline, name: &str, source: Box<dyn Source>, shape: Shape, budget: usize, options: Options, cx: &mut Context<Self>) -> Self {
        let slot = line.slot_of_name(name).unwrap_or(0);
        let (reader, events) = Reader::new(line, name.to_string(), source, shape, budget);
        let line = reader.line();
        cx.on_release(|p, cx| {
            if let Some((_, shot)) = p.shown.take() {
                cx.drop_image(shot.image.clone(), None);
            }
            p.smalls.let_go(cx);
        })
        .detach();
        let listen = Self::listen(events, cx);
        Self {
            reader,
            line,
            phase: Phase::Stopped,
            slot,
            lap: 0,
            shown: None,
            options: Options { fps: if SPEED_LIMITS.contains(&options.fps) { options.fps } else { 24. }, ..options },
            back: false,
            note: None,
            cut: None,
            asked: None,
            halt: None,
            go_on: false,
            scrubbing: None,
            hidden: false,
            drawn: Instant::now(),
            drawn_number: None,
            rate: Rate::default(),
            logged: Instant::now(),
            entry: None,
            ticker: None,
            settle: None,
            forget: None,
            hover: None,
            smalls: Smalls::default(),
            count: Default::default(),
            speeds_open: false,
            speeds_closed: None,
            track: Default::default(),
            _listen: listen,
        }
    }

    fn listen(mut events: UnboundedReceiver<Event>, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                let mut folder = event == Event::Folder;
                while let Ok(more) = events.try_recv() {
                    folder |= more == Event::Folder;
                }
                let done = this.update(cx, |p, cx| {
                    if folder {
                        p.folder_changed(cx);
                    }
                    p.frames_came(cx);
                });
                if done.is_err() {
                    return;
                }
            }
        })
    }

    // ---- what the viewer and the bar ask ----

    pub fn line(&self) -> &Arc<Timeline> {
        &self.line
    }

    pub fn slot(&self) -> usize {
        self.slot
    }

    pub fn number(&self) -> i64 {
        self.line.number_at(self.slot).unwrap_or(0)
    }

    pub fn options(&self) -> Options {
        self.options
    }

    pub fn fps(&self) -> f32 {
        self.options.fps
    }

    fn route(&self) -> Route {
        Route { end: self.options.end, back: self.back }
    }

    /// A film that goes there and back and stands at the end it was going to is on its way back already. Told only by the next step, the
    /// turn would not be counted as one, and the reader would take the film for a whole length earlier than it is.
    fn turn_at_the_end(&mut self) {
        self.back = self.route().after(self.slot, 0, self.line.len()).map_or(self.back, |p| p.back);
    }

    /// What the reader is told while the film plays.
    fn mode(&self, rolling: bool) -> Mode {
        Mode::Play { fps: self.options.fps, rolling, route: self.route(), every_frame: self.options.every_frame }
    }

    pub fn in_memory(&self) -> Vec<(usize, usize)> {
        self.reader.in_memory()
    }

    pub fn halt(&self) -> Option<Halt> {
        self.halt
    }

    /// Whether the button says pause.
    pub fn playing(&self) -> bool {
        !matches!(self.phase, Phase::Stopped) || self.scrubbing == Some(true)
    }

    /// Whether the picture changes by itself or under the pointer: then the player's quick picture is shown and not the whole one.
    pub fn moving(&self) -> bool {
        self.playing() || self.scrubbing.is_some()
    }

    pub fn shot(&self) -> Option<&Arc<Shot>> {
        self.shown.as_ref().map(|(_, s)| s)
    }

    /// The picture of the frame the player stands on, when that is the one on the screen.
    pub fn shot_here(&self) -> Option<&Arc<Shot>> {
        self.shown.as_ref().filter(|(number, _)| *number == self.number()).map(|(_, s)| s)
    }

    /// The file of the frame the player stands on; `None` where one is missing.
    pub fn path(&self) -> Option<PathBuf> {
        self.line.path_at(self.slot)
    }

    pub fn note(&self) -> Option<Note> {
        let cut = self.cut.filter(|(number, stamp, _)| {
            !self.moving() && *number == self.number() && self.line.file_at(self.slot).is_some_and(|f| f.stamp == *stamp)
        });
        let asked = self.asked.map(|number| Note { number, fault: Fault::Missing });
        asked.or(self.note.map(|(n, _)| n)).or(cut.map(|(number, _, fault)| Note { number, fault }))
    }

    /// The frame that stands could not be read whole. Its picture from the film stays on the screen: only the bar says so.
    pub fn not_whole(&mut self, stamp: Stamp, fault: Fault, cx: &mut Context<Self>) {
        self.cut = Some((self.number(), stamp, fault));
        cx.notify();
    }

    pub fn field(&self) -> Option<(Field, Entity<InputState>)> {
        self.entry.as_ref().map(|e| (e.field, e.input.clone()))
    }

    pub fn faulty(&self) -> Vec<(usize, Fault)> {
        self.reader.faulty()
    }

    /// The frames that really came to the screen in the last second, when they are fewer than they should be.
    pub fn too_slow(&mut self, now: Instant) -> Option<usize> {
        if !matches!(self.phase, Phase::Rolling(_)) {
            return None;
        }
        // (holes and faulty frames are not the computer's fault; one frame of tolerance for where the second is cut)
        let slots = self.line.len().max(1);
        let good = self.line.files.len().saturating_sub(self.reader.faulty().len());
        let expected = self.options.fps * good as f32 / slots as f32;
        self.rate.per_second(now).filter(|n| (*n as f32) < expected * 0.93 - 1.)
    }

    // ---- what the user does ----

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.playing() { self.pause(cx) } else { self.play(cx) }
    }

    /// Plays on; a film that goes there and back keeps its direction, any other goes forwards.
    pub fn play(&mut self, cx: &mut Context<Self>) {
        self.play_towards(self.back && self.options.end == SequenceEnd::BackAndForth, cx);
    }

    pub fn play_towards(&mut self, back: bool, cx: &mut Context<Self>) {
        self.back = back;
        // a film that has played to its end begins again
        let (first, last) = (0, self.line.len().saturating_sub(1));
        if self.options.end == SequenceEnd::Once && self.slot == if back { first } else { last } {
            self.slot = if back { last } else { first };
        }
        self.settle = None;
        self.asked = None;
        if self.halt.take().is_some() {
            self.reader.forgive();
        }
        self.start(cx);
    }

    pub fn play_from_start(&mut self, cx: &mut Context<Self>) {
        self.slot = 0;
        self.play_towards(false, cx);
    }

    /// Plays a film that was just opened, when the user stays here.
    pub fn play_soon(&mut self, from_start: bool, cx: &mut Context<Self>) {
        self.settle = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PASSED_BY).await;
            // (whatever the user does with the film meanwhile takes this task away)
            let _ = this.update(cx, |p, cx| {
                p.settle = None;
                // (typing a frame number)
                if p.entry.is_some() {
                    return;
                }
                if from_start { p.play_from_start(cx) } else { p.play(cx) }
            });
        }));
    }

    /// Makes the first frames ready before play is pressed, when the user stays here for a moment.
    pub fn get_ready(&mut self, cx: &mut Context<Self>) {
        self.settle = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LOOKED_AT).await;
            // (whatever the user does with the film meanwhile takes this task away)
            let _ = this.update(cx, |p, _| {
                p.settle = None;
                p.reader.place(Mode::Ahead, p.slot, p.lap);
            });
        }));
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.line.len() < 2 {
            return;
        }
        self.drawn = Instant::now();
        if self.hidden {
            self.go_on = true;
            return;
        }
        let now = Instant::now();
        self.go_on = false;
        self.phase = Phase::Starting { since: now };
        self.turn_at_the_end();
        self.reader.place(self.mode(false), self.slot, self.lap);
        // (the ticker runs while starting too: it is what ends the wait when no more frames come)
        self.ticker = Some(Ticker::new(Clock { start: now, fps: 60. }, cx));
        self.frames_came(cx);
        cx.notify();
    }

    pub fn pause(&mut self, cx: &mut Context<Self>) {
        // what is on the screen is where it stops, not a frame that was due and did not come in time
        if let Some((number, _)) = &self.shown
            && matches!(self.reader.at(self.slot), Found::Waiting)
        {
            self.slot = self.line.slot_of(*number);
        }
        self.halt = None;
        self.go_on = false;
        self.stop();
        self.look_at(self.slot, cx);
        self.settle_soon(cx);
    }

    fn stop(&mut self) {
        self.phase = Phase::Stopped;
        self.ticker = None;
        self.reader.place(Mode::Near, self.slot, self.lap);
    }

    /// One frame on or back; the film stops there.
    pub fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.line.len().max(1) as isize;
        if !matches!(self.phase, Phase::Stopped) {
            self.stop();
        }
        self.halt = None;
        self.go_on = false;
        self.look_at((self.slot as isize + by).rem_euclid(n) as usize, cx);
        self.settle_soon(cx);
    }

    /// To a slot: the film goes on from there when it was running.
    pub fn jump(&mut self, slot: usize, cx: &mut Context<Self>) {
        let ran = !matches!(self.phase, Phase::Stopped);
        self.look_at(slot, cx);
        if ran {
            self.start(cx);
        } else {
            self.settle_soon(cx);
        }
    }

    /// The pointer drags along the bar.
    pub fn scrub(&mut self, slot: usize, cx: &mut Context<Self>) {
        if self.scrubbing.is_none() {
            self.scrubbing = Some(!matches!(self.phase, Phase::Stopped));
            self.stop();
        }
        self.settle = None;
        self.halt = None;
        self.look_at(slot, cx);
    }

    pub fn end_scrub(&mut self, cx: &mut Context<Self>) {
        match self.scrubbing.take() {
            Some(true) => self.start(cx),
            Some(false) => self.settle_soon(cx),
            None => {}
        }
        cx.notify();
    }

    pub(super) fn close_speeds(&mut self, cx: &mut Context<Self>) {
        self.speeds_open = false;
        self.speeds_closed = Some(Instant::now());
        cx.notify();
    }

    pub(super) fn toggle_speeds(&mut self, cx: &mut Context<Self>) {
        self.speeds_open = !self.speeds_open && self.speeds_closed.is_none_or(|t| t.elapsed() > Duration::from_millis(400));
        self.speeds_closed = None;
        cx.notify();
    }

    pub(super) fn set_hover(&mut self, slot: Option<usize>, cx: &mut Context<Self>) {
        if self.hover != slot {
            self.hover = slot;
            cx.notify();
        }
    }

    /// The frame under the pointer, for the bubble over it. Nothing is read for it, and what is kept in memory does not depend on it: a
    /// picture is made only of a frame the film has there anyway.
    pub(super) fn under_the_pointer(&mut self, pictures: bool, cx: &mut Context<Self>) -> Option<Under> {
        let under = self.hover.and_then(|slot| self.line.number_at(slot).map(|number| (slot, number)));
        if under.is_none() || !pictures {
            self.smalls.let_go(cx);
        }
        let (slot, number) = under?;
        let found = self.reader.at(slot);
        let picture = match &found {
            // (while the pointer drags, the frame itself is on the screen)
            _ if !pictures || self.scrubbing.is_some() => None,
            Found::Ready(shot) => self.small_picture(number, Some(shot), cx),
            Found::Waiting => self.small_picture(number, None, cx),
            Found::Faulty(_) => None,
        };
        let (text, wrong) = match found {
            Found::Faulty(fault) => (note_text(&self.line, Note { number, fault }), true),
            _ => (self.line.number_text(number), false),
        };
        Some(Under { slot, text: text.into(), wrong, picture })
    }

    pub fn scrubbing(&self) -> bool {
        self.scrubbing.is_some()
    }

    /// To the next frame that is missing or faulty, from the start again after the last one.
    pub fn next_problem(&mut self, cx: &mut Context<Self>) {
        let mut slots: Vec<usize> = (0..self.line.len()).filter(|s| self.line.file_at(*s).is_none()).collect();
        // (a hole is one place, however many frames it is long)
        slots = slots.iter().copied().filter(|s| *s == 0 || self.line.file_at(s - 1).is_some()).collect();
        slots.extend(self.reader.faulty().into_iter().map(|(s, _)| s));
        slots.sort_unstable();
        let next = slots.iter().find(|s| **s > self.slot).or(slots.first()).copied();
        if let Some(slot) = next {
            if !matches!(self.phase, Phase::Stopped) {
                self.stop();
            }
            self.jump(slot, cx);
        }
    }

    pub fn choose(&mut self, options: Options, cx: &mut Context<Self>) {
        // (a new speed leaves the film its direction)
        if options.end != self.options.end && options.end != SequenceEnd::BackAndForth {
            self.back = false;
        }
        self.options = options;
        if matches!(self.phase, Phase::Rolling(_)) {
            self.roll(Instant::now(), cx);
        }
        cx.emit(PlayerEvent::Options(options));
        cx.notify();
    }

    /// To a frame number the user typed. One without a file leads to the nearest frame that has one, and the bar says so.
    pub fn go_to(&mut self, number: i64, cx: &mut Context<Self>) {
        let Some((slot, nearest)) = self.line.nearest(number) else { return };
        if !matches!(self.phase, Phase::Stopped) {
            self.stop();
        }
        self.halt = None;
        self.go_on = false;
        self.jump(slot, cx);
        if nearest != number {
            self.asked = Some(number);
            self.forget = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(NOTE_FOR * 2).await;
                let _ = this.update(cx, |p, cx| {
                    p.asked = None;
                    cx.notify();
                });
            }));
        }
    }

    /// Opens the field for a frame number, for which the film stops, or for a speed.
    pub fn open_entry(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        if self.entry.is_some() {
            return;
        }
        if field == Field::Frame && self.playing() {
            self.pause(cx);
        }
        let before = window.focused(cx);
        let number = match field {
            Field::Frame => self.number().to_string(),
            Field::Speed => super::bar::speed_text(self.options.fps),
        };
        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |i, cx| {
            i.set_value(number, window, cx);
            i.select_all(window, cx);
            i.focus(window, cx);
        });
        self.entry = Some(Entry { field, input, before });
        cx.notify();
    }

    /// Closes the field; `go`: to the number in it, when it is one.
    pub fn close_entry(&mut self, go: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.entry.take() else { return };
        if let Some(before) = entry.before {
            window.focus(&before, cx);
        }
        // (a comma is what many keyboards have for 23,976)
        let typed = entry.input.read(cx).value().trim().replace(',', ".");
        match entry.field {
            _ if !go => {}
            Field::Frame => {
                if let Ok(number) = typed.parse() {
                    self.go_to(number, cx);
                }
            }
            Field::Speed => {
                if let Some(fps) = typed.parse().ok().filter(|f| SPEED_LIMITS.contains(f)) {
                    self.speeds_open = false;
                    self.choose(Options { fps, ..self.options }, cx);
                }
            }
        }
        cx.notify();
    }

    /// A key the window has no use for; false when neither has the player.
    pub fn key(&mut self, key: &str, shift: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.entry.is_some() {
            return false;
        }
        match key {
            "left" => self.step(if shift { -STRIDE } else { -1 }, cx),
            "right" => self.step(if shift { STRIDE } else { 1 }, cx),
            _ if shift => return false,
            "k" | "p" => self.toggle(cx),
            "j" => self.play_towards(true, cx),
            "l" => self.play_towards(false, cx),
            "n" => self.next_problem(cx),
            // (R, G, B, A, Z and D belong to the channels of an EXR)
            "f" => self.open_entry(Field::Frame, window, cx),
            "home" => self.jump(0, cx),
            "end" => self.jump(self.line.len().saturating_sub(1), cx),
            // The film does not stop where the finger meant: the first press stops it, and the second deletes the frame that is seen.
            "delete" if self.playing() => self.pause(cx),
            _ => return false,
        }
        true
    }

    /// The controls are being drawn, so somebody can see the film.
    pub(super) fn seen(&mut self, cx: &mut Context<Self>) {
        self.drawn = Instant::now();
        // (counted here and not when a frame is given out: only what is drawn was seen)
        let number = self.shown.as_ref().map(|(n, _)| *n);
        if number != self.drawn_number {
            self.drawn_number = number;
            self.rate.count(self.drawn);
        }
        self.set_hidden(false, cx);
    }

    /// The window is minimised or the pane is closed: nothing is played for nobody, and it goes on when it is seen again.
    fn set_hidden(&mut self, hidden: bool, cx: &mut Context<Self>) {
        if self.hidden == hidden {
            return;
        }
        self.hidden = hidden;
        if hidden && !matches!(self.phase, Phase::Stopped) {
            self.stop();
            self.go_on = true;
        } else if !hidden && self.go_on && self.halt.is_none() {
            self.start(cx);
        }
    }

    pub fn set_shape(&mut self, shape: Shape, cx: &mut Context<Self>) {
        if self.reader.set_shape(shape) {
            self.smalls.let_go(cx);
        }
    }

    /// Whether pictures of this size would not make the film stumble. While it stands there is nothing to stumble.
    pub fn could_play_in(&self, size: (f32, f32)) -> bool {
        self.reader.could_play_in(size, self.options.fps)
    }

    // ---- what happens by itself ----

    fn tick(&mut self, now: Instant, cx: &mut Context<Self>) {
        // when the controls have not been drawn for this long, there is no window to draw in
        let undrawn = now.saturating_duration_since(self.drawn);
        if undrawn > ASK_TO_BE_SEEN {
            // (also when it gives up now: after a moment in which the whole interface stood still there is a window, and drawing it
            // starts the film again)
            cx.notify();
        }
        if undrawn > UNSEEN {
            return self.set_hidden(true, cx);
        }
        match &self.phase {
            Phase::Stopped => {}
            Phase::Starting { .. } => self.frames_came(cx),
            Phase::Rolling(run) => {
                let mut run = *run;
                let n = self.line.len();
                let mut steps = run.clock.steps(now);
                if steps <= run.steps {
                    return;
                }
                let route = Route { back: run.back, ..self.route() };
                if self.options.every_frame {
                    // (nor is one left out because the screen draws less often than they are due)
                    if self.shown.as_ref().map(|(number, _)| *number) != self.drawn_number {
                        return;
                    }
                    let next = route.after(run.from, run.steps + 1, n);
                    if next.is_some_and(|p| matches!(self.reader.at(p.slot), Found::Waiting)) {
                        // (it is shown as soon as it comes, see `frames_came`)
                        return;
                    }
                    steps = run.steps + 1;
                    let was_due = run.clock.after(steps).start;
                    let late = now.saturating_duration_since(was_due);
                    if late.as_secs_f32() * self.options.fps > 0.3 {
                        // the film's time stood still: the frame after this one is due a whole frame's time from now
                        run.clock.start += late;
                        self.set_ticker(run.clock);
                    }
                }
                let Some(place) = route.after(run.from, steps, n) else {
                    self.stop();
                    self.look_at(if run.back { 0 } else { n.saturating_sub(1) }, cx);
                    self.settle_soon(cx);
                    return;
                };
                // the frames that became due since the last tick, the newest first
                let due: Vec<usize> = (run.steps + 1..=steps).rev().take(n).filter_map(|s| route.after(run.from, s, n)).map(|p| p.slot).collect();
                (self.slot, self.back) = (place.slot, place.back);
                self.lap += place.laps;
                run.steps = steps;
                if place.laps > 0 {
                    // every lap counts from its own beginning
                    run = Run { clock: run.clock.after(steps), from: place.slot, back: place.back, steps: 0 };
                }
                self.phase = Phase::Rolling(run);
                self.reader.place(self.mode(true), self.slot, self.lap);
                self.show_due(&due, now, cx);
                if now.saturating_duration_since(self.logged) >= Duration::from_secs(1) {
                    self.logged = now;
                    if let Some(n) = self.rate.per_second(now) {
                        let (usual, longest) = self.rate.gaps().unwrap_or_default();
                        let (reads, ready) = (self.reader.reads(), self.reader.memory().0 >> 20);
                        log::debug!("{n} of {} frames a second, gaps {usual:.1} ms, longest {longest:.1} ms, {reads} files read, {ready} MB ready, frame {}", self.options.fps, self.number());
                    }
                }
                if self.reader.nothing_reads() {
                    self.stop_because(Halt::NothingReads, cx);
                }
                cx.notify();
            }
        }
    }

    fn set_ticker(&self, clock: Clock) {
        if let Some(ticker) = &self.ticker {
            *ticker.clock.lock() = clock;
        }
    }

    /// Puts the due frame on the screen, or the newest one that is ready when that one is not. A faulty one leaves the picture as it is.
    fn show_due(&mut self, due: &[usize], now: Instant, cx: &mut Context<Self>) {
        for &slot in due {
            match self.reader.at(slot) {
                Found::Ready(shot) => {
                    self.show(slot, shot, cx);
                    return;
                }
                Found::Faulty(fault) => self.say(slot, fault, now),
                Found::Waiting => {}
            }
        }
    }

    fn say(&mut self, slot: usize, fault: Fault, now: Instant) {
        if let Some(number) = self.line.number_at(slot) {
            if self.note.is_none_or(|(n, _)| n.number != number || n.fault != fault) {
                log::debug!("frame {number}: {fault:?}");
            }
            self.note = Some((Note { number, fault }, now));
        }
    }

    fn show(&mut self, slot: usize, shot: Arc<Shot>, cx: &mut Context<Self>) {
        let Some(number) = self.line.number_at(slot) else { return };
        if self.note.is_some_and(|(_, at)| at.elapsed() > NOTE_FOR) {
            self.note = None;
        }
        if let Some((_, old)) = self.shown.replace((number, shot.clone()))
            && !Arc::ptr_eq(&old, &shot)
        {
            // only its place in the graphics card's memory: the picture itself stays ready for the next lap
            cx.drop_image(old.image.clone(), None);
        }
    }

    /// Goes to a slot without playing: its frame, or what is wrong with it.
    fn look_at(&mut self, slot: usize, cx: &mut Context<Self>) {
        self.slot = slot.min(self.line.len().saturating_sub(1));
        self.note = None;
        self.asked = None;
        if matches!(self.phase, Phase::Stopped) {
            self.reader.place(Mode::Near, self.slot, self.lap);
        }
        self.show_here(cx);
        cx.notify();
    }

    fn show_here(&mut self, cx: &mut Context<Self>) {
        match self.reader.at(self.slot) {
            Found::Ready(shot) => {
                self.note = None;
                self.show(self.slot, shot, cx);
            }
            Found::Faulty(fault) => self.say(self.slot, fault, Instant::now()),
            Found::Waiting => {}
        }
    }

    fn frames_came(&mut self, cx: &mut Context<Self>) {
        match self.phase {
            Phase::Stopped => {
                if self.shown.is_some() || self.scrubbing.is_some() || self.settle.is_some() || self.note.is_some() {
                    self.show_here(cx);
                    cx.notify();
                }
            }
            Phase::Starting { since } => {
                let now = Instant::now();
                if self.reader.nothing_reads() {
                    self.stop_because(Halt::NothingReads, cx);
                    return;
                }
                let enough = self.reader.head_start(self.options.fps).min(self.line.len()).min(self.reader.room());
                let settled = self.reader.settled(self.slot, enough);
                if settled >= enough || (settled > 0 && now.duration_since(since) > LONGEST_START) {
                    log::debug!("starts at frame {} after {} ms, {settled} ready", self.number(), now.duration_since(since).as_millis());
                    self.show_here(cx);
                    self.rate.restart(now);
                    self.roll(now, cx);
                }
            }
            // (a film that waits for its next frame goes on with it)
            Phase::Rolling(_) if self.options.every_frame => self.tick(Instant::now(), cx),
            Phase::Rolling(_) => {}
        }
    }

    /// The clock runs from here on.
    fn roll(&mut self, now: Instant, cx: &mut Context<Self>) {
        self.turn_at_the_end();
        let clock = Clock { start: now, fps: self.options.fps };
        self.phase = Phase::Rolling(Run { clock, from: self.slot, back: self.back, steps: 0 });
        self.reader.place(self.mode(true), self.slot, self.lap);
        self.ticker = Some(Ticker::new(clock, cx));
        cx.notify();
    }

    fn stop_because(&mut self, why: Halt, cx: &mut Context<Self>) {
        self.go_on = why == Halt::FolderGone && self.playing();
        self.stop();
        self.halt = Some(why);
        log::debug!("stops: {why:?}");
        cx.notify();
    }

    fn folder_changed(&mut self, cx: &mut Context<Self>) {
        let number = self.line.number_at(self.slot);
        self.line = self.reader.line();
        if let Some(number) = number {
            self.slot = self.line.slot_of(number);
        }
        if self.reader.folder_gone() {
            if self.halt != Some(Halt::FolderGone) {
                self.stop_because(Halt::FolderGone, cx);
            }
            return;
        }
        match self.halt {
            Some(Halt::FolderGone) => {
                self.halt = None;
                if std::mem::take(&mut self.go_on) {
                    self.start(cx);
                }
            }
            // (this comes only when the sequence's own files changed, so what was said about them is old)
            Some(Halt::NothingReads) => {
                self.halt = None;
                self.reader.forgive();
            }
            None => {}
        }
        if let Phase::Rolling(Run { clock, .. }) = self.phase {
            // the film may be longer or shorter now: the clock counts on from this frame, in step with the ticks
            let now = Instant::now();
            let next = clock.next(now);
            let start = next.checked_sub(Duration::from_secs_f64(1. / f64::from(clock.fps))).unwrap_or(now);
            self.turn_at_the_end();
            self.phase = Phase::Rolling(Run { clock: Clock { start, ..clock }, from: self.slot, back: self.back, steps: 0 });
        } else {
            self.show_here(cx);
        }
        cx.notify();
    }

    /// The whole picture is loaded only when the user stays at a frame: holding the step key walks through quick ones.
    fn settle_soon(&mut self, cx: &mut Context<Self>) {
        self.settle = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(160)).await;
            let _ = this.update(cx, |p, cx| {
                p.settle = None;
                if !p.moving() {
                    cx.emit(PlayerEvent::Settled);
                }
            });
        }));
    }
}
