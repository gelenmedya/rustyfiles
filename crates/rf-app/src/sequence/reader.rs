//! Reads a sequence's frames ahead of the one on the screen, on threads of its own, inside a fixed amount of memory.
//!
//! Every frame is always in one of four states, and the player only asks which: ready, being read, faulty, or not asked for yet. A
//! faulty frame is tried again the next time around, so a render that is still being written fills in by itself.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gpui::RenderImage;
use parking_lot::{Condvar, Mutex};
use rf_win::look::frame::{self, Fault, Pass};

use super::route::Route;
use super::timeline::{self, Slot, Stamp, Timeline};

/// Memory for the narrow preview pane, whose pictures are small: the ones waiting to be shown and the files being read, together.
pub const PANE_BUDGET: usize = 256 << 20;

/// The same for DirectLook: a sixteenth of what the computer has. Ten seconds of 4K frames for a window half as wide are 2 GB, and a
/// film that fits is read once, whatever the disk; it is all given back when the window is closed.
pub fn look_budget() -> usize {
    look_share(frame::memory().map(|m| m.total))
}

pub(super) fn look_share(total: Option<u64>) -> usize {
    (total.unwrap_or(0) / 16).clamp(512 << 20, 4 << 30) as usize
}

/// Left free for everything else before any picture is kept; of the memory beyond it the film takes at most half.
const LEFT_FREE: u64 = 1 << 30;
/// A film is held with this much even where there is next to nothing: a dozen small pictures, or a couple of large ones.
const LEAST: usize = 64 << 20;

/// While stopped, this many frames back are kept ready, for stepping and for dragging along the bar; and [`AHEAD`] forward.
const NEAR: usize = 12;

/// This many are ready before the film starts (see [`Mode::Ahead`]).
///
/// WHY: the frames begun when the film starts are ready half a second later (4K OpenEXR, 22 at once), all of them together. With twelve
/// frames the film ran out one to three frames before that; with twenty it never did.
const AHEAD: usize = 20;

/// While playing, a picture that waits ready is let go only for one that is due within this time. What was read stays for the next lap
/// that way; reading as far ahead as there is room would throw away the whole film once a lap when it is a little too long to fit.
const REACH: f64 = 2.;

/// The folder is listed again at least this often: a network drive does not always say that something changed.
const LOOK_AGAIN: Duration = Duration::from_secs(5);
/// ...and this often while the folder is not there.
const LOOK_FOR_FOLDER: Duration = Duration::from_secs(1);

/// What may be kept out of `limit` when `free` bytes of the computer's memory are free (or taken by the film itself).
pub(super) fn allowed(limit: usize, free: Option<u64>) -> usize {
    let Some(free) = free else { return limit };
    let half = usize::try_from(free.saturating_sub(LEFT_FREE) / 2).unwrap_or(usize::MAX);
    limit.min(half.max(LEAST))
}

/// Another layer takes the place of the one before when enough of it is ready to go on evenly. Where the files are read too slowly for that,
/// it does with the first of its frames that is ready when it is due, once this has passed: the user should see what was chosen.
const LONGEST_CHANGE: Duration = Duration::from_secs(2);

/// How a picture is made for the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    /// The longer side, in the screen's pixels.
    pub max_side: u32,
    /// Clockwise quarter turns.
    pub turned: u8,
    pub inverted: bool,
}

/// A frame ready to be drawn.
pub struct Shot {
    pub image: Arc<RenderImage>,
    /// The alphas of the file, turned like the picture, where they are not its own (see `frame::Picture`).
    pub file_alpha: Option<Vec<u8>>,
    /// The picture's own size, upright (before [`Shape::turned`]).
    pub size: (u32, u32),
    pub see_through: bool,
    pub shape: Shape,
    /// The layer it is of; `None`: the finished picture.
    pub pass: Option<Arc<Pass>>,
    /// It is one channel of it, in shades of grey (see `channel`).
    pub channel: Option<usize>,
    pub(super) bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    /// Nothing is read: a sequence nobody has played yet costs no more than the one picture that is open.
    Still,
    /// Nobody pressed play yet, but somebody has been looking at the frame for a moment: the first ones of the film are made ready, so
    /// that it starts at once. Only from a disk where that costs nothing (see [`Source::reads_unasked`]).
    Ahead,
    /// Stopped after playing or stepping: the frames around are kept, and a film that has played is read on as far as there is memory.
    Near,
    /// `rolling` once the clock runs. Before that the frames at the playhead matter most; after it a frame that cannot be ready
    /// when its time comes is not started at all, except where the film waits for every frame (`every_frame`).
    Play { fps: f32, rolling: bool, route: Route, every_frame: bool },
}

/// What the player is told about; what exactly happened it asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// A frame became ready or turned out faulty.
    Frame,
    /// Files came, went or changed.
    Folder,
}

/// What there is of one slot.
pub enum Found {
    Ready(Arc<Shot>),
    Faulty(Fault),
    Waiting,
}

/// Where the frames come from; the tests have a source of their own, with slow and failing files.
pub trait Source: Send + Sync + 'static {
    fn list(&self) -> std::io::Result<Vec<(String, Stamp)>>;
    /// The frame's picture, of the layer `pass` when it is not the finished one. `admit` is asked with the bytes it will take, waits for
    /// its turn, and is false when nobody wants the picture any more: then the answer is `None`. `unwanted` turns true as soon as that
    /// is known.
    fn read(&self, name: &str, shape: Shape, pass: Option<&Pass>, unwanted: &AtomicBool, admit: &dyn Fn(u64) -> bool) -> Option<Result<Shot, Fault>>;
    /// Whether the file may be read before anybody asked for it.
    fn reads_unasked(&self, name: &str) -> bool;
    /// Calls `changed` when something happens in the folder, for as long as the answer lives.
    fn watch(&self, changed: mpsc::Sender<()>) -> Option<Box<dyn std::any::Any>>;
    fn at_once(&self) -> usize;
    /// How many of them may be reading from the disk at the same time; the others decode what they have. Asked off the interface thread.
    fn from_disk_at_once(&self) -> usize;
    fn free_memory(&self) -> Option<u64>;
}

/// A folder on a disk.
pub struct Folder {
    pub dir: PathBuf,
    pub ext: String,
}

impl Source for Folder {
    fn list(&self) -> std::io::Result<Vec<(String, Stamp)>> {
        timeline::list(&self.dir)
    }

    fn read(&self, name: &str, shape: Shape, pass: Option<&Pass>, unwanted: &AtomicBool, admit: &dyn Fn(u64) -> bool) -> Option<Result<Shot, Fault>> {
        let opened = match frame::open(&self.dir.join(name), pass) {
            Ok(o) => o,
            Err(f) => return Some(Err(f)),
        };
        if !admit(opened.cost(shape.max_side)) {
            return None;
        }
        Some(opened.picture(shape.max_side, unwanted).and_then(|p| shot(p, shape).ok_or(Fault::Damaged)))
    }

    /// Not over a network, not from a disk that has to wake up or to move its head, and not a file that is only in the cloud: reading
    /// it would download it.
    fn reads_unasked(&self, name: &str) -> bool {
        rf_win::drives::seek_penalty(&self.dir) == Some(false) && !rf_win::drives::slow_to_read(&self.dir.join(name))
    }

    fn watch(&self, changed: mpsc::Sender<()>) -> Option<Box<dyn std::any::Any>> {
        let w = rf_win::watch::watch_dir(&self.dir, Duration::from_millis(100), move || {
            let _ = changed.send(());
        });
        w.ok().map(|w| Box::new(w) as Box<dyn std::any::Any>)
    }

    fn at_once(&self) -> usize {
        frame::at_once(&self.ext, std::thread::available_parallelism().map_or(4, |n| n.get()))
    }

    /// A spinning disk gives one file after another several times faster than twelve at once, between which its head goes to and fro;
    /// and the twelve are then ready at the same moment, after seconds without any. A share is asked for two, in case its answers
    /// take long to come. (A disk with no moving parts is not slowed down by it.)
    fn from_disk_at_once(&self) -> usize {
        match rf_win::drives::seek_penalty(&self.dir) {
            Some(true) => 1,
            Some(false) => usize::MAX,
            None => 2,
        }
    }

    fn free_memory(&self) -> Option<u64> {
        frame::memory().map(|m| m.free)
    }
}

pub fn shot(p: frame::Picture, shape: Shape) -> Option<Shot> {
    let size = (p.pixels.width, p.pixels.height);
    let file_alpha = p.file_alpha.and_then(|a| crate::look::viewers::image::turned::<image::Luma<u8>>(size, a, shape.turned));
    let mut pixels = crate::look::viewers::image::turn_pixels(p.pixels, shape.turned);
    if shape.inverted {
        crate::look::viewers::image::invert_pixels(&mut pixels.data);
    }
    let bytes = pixels.data.len() + file_alpha.as_ref().map_or(0, Vec::len);
    let buffer = image::RgbaImage::from_raw(pixels.width, pixels.height, pixels.data)?;
    let image = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
    Some(Shot { image, file_alpha, size: (p.width, p.height), see_through: p.see_through, shape, pass: None, channel: None, bytes })
}

impl Shot {
    /// One channel of it (0 to 3: red, green, blue, alpha) in shades of grey.
    pub fn one_channel(&self, channel: usize) -> Option<Shot> {
        let grey = crate::look::viewers::image::one_channel(&self.image, self.file_alpha.as_deref(), channel, self.shape.inverted)?;
        Some(Shot { image: grey, file_alpha: None, see_through: false, pass: self.pass.clone(), channel: Some(channel), bytes: self.bytes, ..*self })
    }
}

struct Busy {
    token: u64,
    cancel: Arc<AtomicBool>,
    distance_at_start: usize,
    stage: Stage,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Its file is being read.
    Reading,
    /// Its file is there, and it waits for its share of the memory.
    Waiting,
    /// It is being made into a picture.
    Admitted,
}

/// The pictures of the layer that was on show when another one was chosen. The film goes on with them until it can go on with the new
/// ones; the two never come in turn.
struct Before {
    pass: Option<Arc<Pass>>,
    ready: HashMap<i64, Arc<Shot>>,
    bytes: usize,
    since: Instant,
}

/// What a thread does next: the frame to read, the lap it is for, and the pictures to be let go to make room for it.
struct Next {
    slot: usize,
    lap: u64,
    go: Vec<i64>,
    go_before: Vec<i64>,
}

struct State {
    line: Arc<Timeline>,
    /// The folder cannot be listed.
    gone: bool,
    shape: Shape,
    /// The layer the frames are read of; `None`: the finished picture.
    pass: Option<Arc<Pass>>,
    before: Option<Before>,
    mode: Mode,
    /// The slot that is due, and how many times the end has been passed.
    head: usize,
    lap: u64,
    ready: HashMap<i64, Arc<Shot>>,
    ready_bytes: usize,
    busy: HashMap<i64, Busy>,
    tokens: u64,
    /// Files read since the sequence was opened.
    reads: u64,
    /// The memory of the frames being made, and the most that one has taken (its file, and the picture it becomes).
    in_flight: u64,
    takes: usize,
    /// The lap a faulty frame was last tried in.
    faults: HashMap<i64, (Fault, u64)>,
    /// How long one frame takes on one thread (seconds), and the bytes of one ready picture: averages of the last ones.
    pace: f64,
    shot_bytes: usize,
    at_once: usize,
    /// How long the disk takes for one file (an average too), how many files are being read from it now, and how many may be.
    disk_pace: f64,
    from_disk: usize,
    from_disk_at_once: usize,
    /// Where in the film the next file should be read from while playing (see [`State::position`]). It only matters when the frames do
    /// not come as fast as they are due: see [`State::stride`].
    read_on: f64,
    /// The most that may ever be kept, and what may be at the moment (see [`allowed`]).
    limit: usize,
    budget: usize,
    stop: bool,
    /// The threads are there: not before the first frame is wanted.
    started: bool,
    /// Play has been pressed: the whole film is wanted.
    played: bool,
    /// The files may be read before play is pressed (until one says no).
    unasked: bool,
}

/// Pictures that are not needed any more, to be freed where nobody waits for it: giving back a few hundred of them takes a good part of
/// a second.
type Old = Vec<Arc<Shot>>;

fn free_elsewhere(old: Old) {
    if old.len() > 1 {
        let _ = std::thread::Builder::new().name("rf-frames-free".into()).spawn(move || drop(old));
    }
}

impl State {
    /// How far a slot is from the playhead, in the order the frames will be wanted.
    fn distance(&self, slot: usize) -> usize {
        let n = self.line.len().max(1);
        match self.mode {
            Mode::Play { route, .. } => route.distance(self.head, slot, n),
            _ => slot.abs_diff(self.head),
        }
    }

    /// Whether a frame whose file has been read may be made into a picture now, or has to wait for room: the frames that are due before it
    /// have the first claim to it.
    ///
    /// WHY: where a dozen files come from the disk at the same moment and only half of them have room, the first ones to come would take
    /// it, whichever they are, and the film would run into a frame that still waits while later ones are ready.
    ///
    /// When nothing is being made there is always room for one, however large it is and whatever the others do: the nearest of those that
    /// wait. A file that does not come from the disk holds up nobody then.
    fn has_room(&self, number: i64, bytes: u64) -> bool {
        let mine = self.distance(self.line.slot_of(number));
        let before = |stage: Stage| self.busy.iter().filter(|(n, b)| b.stage == stage && self.distance(self.line.slot_of(**n)) < mine).count() as u64;
        let waiting = before(Stage::Waiting);
        if self.in_flight == 0 && waiting == 0 {
            return true;
        }
        let theirs = (waiting + before(Stage::Reading)).saturating_mul((self.takes as u64).max(bytes));
        (self.held() as u64 + self.in_flight + bytes).saturating_add(theirs) <= self.budget as u64
    }

    /// The memory of all the pictures that wait ready.
    fn held(&self) -> usize {
        self.ready_bytes + self.before.as_ref().map_or(0, |b| b.bytes)
    }

    /// Whether there is nothing to wait for at a slot: its picture is ready, or there will be none.
    fn is_settled(&self, slot: usize) -> bool {
        match self.line.slots.get(slot) {
            None | Some(Slot::Hole(_)) => true,
            Some(&Slot::Frame(i)) => {
                let number = self.line.files[i].number;
                self.ready.contains_key(&number) || self.faults.contains_key(&number)
            }
        }
    }

    /// Whether the film can go on with the layer that was chosen instead of the one before.
    fn may_change(&self, before: &Before) -> bool {
        let n = self.line.len();
        if n == 0 {
            return true;
        }
        let Mode::Play { fps, rolling: true, route, every_frame } = self.mode else { return self.is_settled(self.head) };
        // (a film that waits for every frame needs the next one, any other the one that is due)
        let first = usize::from(every_frame);
        let slot = |d: usize| route.after(self.head, d as u64, n).map(|p| p.slot);
        let room = self.budget.checked_div(self.shot_bytes).unwrap_or(usize::MAX).max(1);
        let enough = self.head_start(fps).min(n).min(room);
        if (first..first + enough).all(|d| slot(d).is_none_or(|s| self.is_settled(s))) {
            return true;
        }
        let soon = if every_frame { 1 } else { (fps / 2.).ceil().max(1.) as usize };
        let goes_on = (first..first + soon).filter_map(slot).filter_map(|s| self.line.number_at(s)).any(|number| before.ready.contains_key(&number));
        (!goes_on || before.since.elapsed() > LONGEST_CHANGE) && slot(first).is_some_and(|s| self.is_settled(s))
    }

    /// Lets the layer before go when the chosen one can take its place.
    #[must_use]
    fn change_over(&mut self) -> Old {
        match self.before.take() {
            Some(before) if !self.may_change(&before) => {
                self.before = Some(before);
                vec![]
            }
            before => before.map_or_else(Vec::new, |b| b.ready.into_values().collect()),
        }
    }

    /// How many frames should be ready before the clock starts: with fewer, the film would run out of them before the ones begun
    /// then are ready.
    fn head_start(&self, fps: f32) -> usize {
        self.lasting(fps).clamp(super::player::HEAD_START, AHEAD)
    }

    /// Frame numbers in the order they will be wanted, the last one last.
    fn in_turn(&self, ready: &HashMap<i64, Arc<Shot>>) -> Vec<(usize, i64)> {
        let mut out: Vec<(usize, i64)> = ready.keys().map(|&number| (self.distance(self.line.slot_of(number)), number)).collect();
        out.sort_unstable();
        out
    }

    /// How many frames of the film pass until one that is begun now is ready.
    fn lasting(&self, fps: f32) -> usize {
        (self.pace * f64::from(fps) * 1.25).ceil() as usize
    }

    /// A slot's place in the whole time the film has run, all laps in a row: the one the playhead will reach next.
    fn position(&self, slot: usize) -> f64 {
        let route = if let Mode::Play { route, .. } = self.mode { route } else { Route::default() };
        (route.passed(self.head, self.lap, self.line.len()) + self.distance(slot) as u64) as f64
    }

    /// How many frames are in work at the same time: a thread each, as far as there is memory for them.
    fn together(&self) -> usize {
        (self.budget / self.takes.max(1)).clamp(1, self.at_once)
    }

    /// How long it is from one picture to the next when every thread has work: the slower of the processor and the disk (seconds).
    fn each(&self) -> f64 {
        (self.pace / self.together() as f64).max(self.disk_pace / self.from_disk_at_once.min(self.at_once) as f64)
    }

    /// How many frames of the film pass while one is read: 1 when the reading keeps up.
    ///
    /// WHY: a 4K film from a spinning disk asks for several times what the disk gives. Reading one frame after another then shows the
    /// first dozen and nothing for the next three seconds. Reading only every third, evenly, shows eight frames a second from the
    /// start, and the next laps fill in the others. (A tenth is added, so that the reading stays ahead of the playhead.)
    fn stride(&self, fps: f32) -> f64 {
        let passed = self.each() * f64::from(fps);
        if passed <= 1. { 1. } else { passed * 1.1 }
    }

    /// The reading of a slot begins: where the one after it should be.
    fn read_from(&mut self, slot: usize) {
        let Mode::Play { fps, every_frame: false, .. } = self.mode else { return };
        let place = self.position(slot);
        if place >= self.read_on {
            // (the part of a frame is kept: with a stride of 2.5 it is every second one and every third in turn)
            let on = if place - self.read_on < 1. { self.read_on } else { place };
            self.read_on = on + self.stride(fps);
        }
    }

    /// The next frame to read.
    fn next(&self) -> Option<Next> {
        let n = self.line.len();
        // (the frame is chosen when the disk is free for it, not before: until then another one may matter more)
        if n == 0 || self.gone || self.busy.len() >= self.at_once || self.from_disk >= self.from_disk_at_once {
            return None;
        }
        let (head, lap) = (self.head, self.lap);
        let wanted = |&(slot, lap): &(usize, u64)| {
            let Slot::Frame(i) = self.line.slots[slot] else { return false };
            let number = self.line.files[i].number;
            let sharp = self.ready.get(&number).is_some_and(|s| s.shape.max_side >= self.shape.max_side);
            !sharp && !self.busy.contains_key(&number) && self.faults.get(&number).is_none_or(|(_, tried)| *tried < lap)
        };
        let ((slot, lap), reach) = match self.mode {
            Mode::Still => return None,
            Mode::Ahead if !self.unasked => return None,
            Mode::Ahead => ((0..AHEAD.min(n)).map(|d| ((head + d) % n, lap)).find(wanted)?, AHEAD),
            Mode::Near => {
                let around = (0..=AHEAD).flat_map(|d| [head.checked_add(d), (d > 0 && d <= NEAR).then(|| head.checked_sub(d)).flatten()]);
                match around.flatten().filter(|s| *s < n).map(|s| (s, lap)).find(wanted) {
                    Some(near) => (near, n),
                    // Then the rest of the film, in the order it will be played in, as long as nothing has to be let go for it (a reach of
                    // none). WHY: files that are read more slowly than they are due come in time once they wait in the memory, and a
                    // pause is the time to read them.
                    None if self.played => ((1..n).map(|d| ((head + d) % n, lap)).find(wanted)?, 0),
                    None => return None,
                }
            }
            Mode::Play { fps, rolling, route, every_frame } => {
                // A frame takes `pace` to read. One that is due sooner would come too late: the thread is better used further on.
                let lead = if rolling && !every_frame { self.lasting(fps) } else { 0 };
                let round = route.round(n);
                let from = lead.min(round - 1);
                let reach = from + (self.at_once * 2).max((REACH * f64::from(fps)).ceil() as usize);
                let due = |d: usize| route.after(head, d as u64, n).map(|p| (p.slot, lap + p.laps));
                // (a film that waits for its next frame needs that one and not one further on)
                let on = if self.stride(fps) > 1. && !every_frame { (self.read_on - self.position(head)).ceil().max(0.) as usize } else { 0 };
                // (when the evenly spaced ones are ready for long enough ahead, there is time for the nearest one between them)
                let even = || (on.max(from)..round.min(reach + 1)).map_while(due).find(wanted);
                // (until the clock runs the film waits for the frame at the playhead, which may be one that was left out before. With the
                // memory full of later ones it would never be read, and the film would stand for good)
                let first = due(0).filter(|place| !rolling && wanted(place));
                (first.or_else(even).or_else(|| (from..round).map_while(due).find(wanted))?, reach)
            }
        };
        // room: what is ready, what is being made, and this one (a single one is always let through, however large its file)
        // (before the first one has been read, its file's size is all that is known; of a file with many layers only a part is read)
        let file = self.line.file_at(slot).map_or(0, |f| usize::try_from(f.stamp.len).unwrap_or(usize::MAX));
        let one = if self.takes == 0 { file } else { self.takes }.max(self.shot_bytes);
        let work = if self.busy.is_empty() { self.shot_bytes } else { one.saturating_mul(self.busy.len() + 1) };
        let mut over = self.held().saturating_add(work).saturating_sub(self.budget);
        let (mut go, mut go_before) = (vec![], vec![]);
        // WHY: where there is not even room for two pictures, the one on show of the layer before would keep the first of the new one out
        // for ever. (It is let go here only; it stays on the screen until another one comes.)
        let alone = self.busy.is_empty() && self.ready.is_empty();
        // the layer that will soon not be shown any more makes room first
        if let Some(before) = self.before.as_ref().filter(|_| over > 0) {
            let mut far = self.in_turn(&before.ready);
            while over > 0 && let Some((_, number)) = far.pop().filter(|(distance, _)| alone || *distance > self.distance(slot)) {
                over = over.saturating_sub(before.ready[&number].bytes);
                go_before.push(number);
            }
        }
        if over == 0 || alone {
            return Some(Next { slot, lap, go, go_before });
        }
        // (a film that fits as a whole loses nothing for the sake of the work: what was let go would be read again every lap)
        if self.distance(slot) > reach || self.line.files.len() * self.shot_bytes <= self.budget {
            return None;
        }
        let mut far = self.in_turn(&self.ready);
        while over > 0 {
            let (_, number) = far.pop().filter(|(distance, _)| *distance > self.distance(slot))?;
            over = over.saturating_sub(self.ready[&number].bytes);
            go.push(number);
        }
        Some(Next { slot, lap, go, go_before })
    }

    #[must_use]
    fn let_go(&mut self, number: i64) -> Option<Arc<Shot>> {
        let shot = self.ready.remove(&number)?;
        self.ready_bytes -= shot.bytes;
        Some(shot)
    }

    #[must_use]
    fn let_go_before(&mut self, number: i64) -> Option<Arc<Shot>> {
        let before = self.before.as_mut()?;
        let shot = before.ready.remove(&number)?;
        before.bytes -= shot.bytes;
        Some(shot)
    }

    /// Another program may need the memory now: what is needed last is let go.
    fn fit_into(&mut self, free: Option<u64>) -> Old {
        self.budget = allowed(self.limit, free.map(|f| f + self.held() as u64 + self.in_flight));
        let mut old = vec![];
        let mut far = self.before.as_ref().map_or_else(Vec::new, |b| self.in_turn(&b.ready));
        while self.held() > self.budget && let Some((_, number)) = far.pop() {
            old.extend(self.let_go_before(number));
        }
        let mut far = self.in_turn(&self.ready);
        while self.held() > self.budget && self.ready.len() > 1 {
            let Some((_, number)) = far.pop() else { break };
            old.extend(self.let_go(number));
        }
        old
    }

    fn cancel(&mut self, number: i64) {
        if let Some(busy) = self.busy.get(&number) {
            busy.cancel.store(true, Ordering::Relaxed);
        }
        // (its thread sees that the token is not there any more, and throws away what it made)
        self.busy.remove(&number);
    }

    /// Nothing of what is being read is wanted any more, and what was wrong with a file may not be wrong now.
    fn begin_again(&mut self) {
        for busy in self.busy.values() {
            busy.cancel.store(true, Ordering::Relaxed);
        }
        self.busy.clear();
        self.faults.clear();
        self.read_on = 0.;
    }

    #[must_use]
    fn forget_all(&mut self) -> Old {
        self.begin_again();
        self.ready_bytes = 0;
        (self.shot_bytes, self.takes) = (0, 0);
        self.before.take().into_iter().flat_map(|b| b.ready).chain(self.ready.drain()).map(|(_, shot)| shot).collect()
    }

    /// Reads another layer from now on. What there is of the one before stays until the new one can take its place.
    #[must_use]
    fn change_pass(&mut self, pass: Option<Arc<Pass>>) -> Old {
        self.begin_again();
        let was = std::mem::replace(&mut self.pass, pass);
        let (ready, bytes) = (std::mem::take(&mut self.ready), std::mem::take(&mut self.ready_bytes));
        let since = Instant::now();
        match &mut self.before {
            // back to the one that is still on the screen: nothing of it has to be read again
            Some(before) if before.pass == self.pass => {
                (self.ready, self.ready_bytes) = (std::mem::take(&mut before.ready), before.bytes);
                self.before = None;
                ready.into_values().collect()
            }
            // a third one, before anything of the second was shown
            Some(before) => {
                before.since = since;
                ready.into_values().collect()
            }
            None => {
                self.before = (!ready.is_empty()).then_some(Before { pass: was, ready, bytes, since });
                vec![]
            }
        }
    }

    /// Takes over a new listing. Only what changed is forgotten.
    #[must_use]
    fn relist(&mut self, line: Timeline) -> Old {
        let before: HashMap<i64, (&str, Stamp)> = self.line.files.iter().map(|f| (f.number, (f.name.as_str(), f.stamp))).collect();
        let now: HashMap<i64, (&str, Stamp)> = line.files.iter().map(|f| (f.number, (f.name.as_str(), f.stamp))).collect();
        let changed: Vec<i64> = before.iter().filter(|(n, was)| now.get(n) != Some(was)).map(|(n, _)| *n).collect();
        // (a frame that came back must be read again too: its fault is of the time when it was away)
        let came: Vec<i64> = now.keys().filter(|n| !before.contains_key(n)).copied().collect();
        let mut old = vec![];
        for number in changed.into_iter().chain(came) {
            old.extend(self.let_go(number));
            old.extend(self.let_go_before(number));
            self.cancel(number);
            self.faults.remove(&number);
        }
        let number = self.line.number_at(self.head);
        self.line = Arc::new(line);
        self.head = number.map_or(0, |n| self.line.slot_of(n));
        self.read_on = 0.;
        old
    }
}

struct Shared {
    state: Mutex<State>,
    /// Something changed that a waiting thread may care about.
    turn: Condvar,
    source: Box<dyn Source>,
    events: UnboundedSender<Event>,
    /// The name the sequence was opened with: the set is found by it again.
    name: String,
}

pub struct Reader {
    shared: Arc<Shared>,
    rescan: mpsc::Sender<()>,
}

impl Drop for Reader {
    fn drop(&mut self) {
        let mut s = self.shared.state.lock();
        s.stop = true;
        let old = s.forget_all();
        drop(s);
        free_elsewhere(old);
        self.shared.turn.notify_all();
        let _ = self.rescan.send(());
        // The threads end by themselves. They are not waited for: one of them may be inside a read of a share that does not answer.
    }
}

impl Reader {
    pub fn new(line: Timeline, name: String, source: Box<dyn Source>, shape: Shape, budget: usize) -> (Reader, UnboundedReceiver<Event>) {
        let (events, received) = unbounded();
        let at_once = source.at_once().max(1);
        let state = State {
            line: Arc::new(line),
            gone: false,
            shape,
            pass: None,
            before: None,
            mode: Mode::Still,
            head: 0,
            lap: 0,
            ready: HashMap::new(),
            ready_bytes: 0,
            busy: HashMap::new(),
            tokens: 0,
            reads: 0,
            in_flight: 0,
            takes: 0,
            faults: HashMap::new(),
            pace: 0.,
            shot_bytes: 0,
            at_once,
            disk_pace: 0.,
            from_disk: 0,
            // (until the folder's thread has asked what kind of disk it is)
            from_disk_at_once: 1,
            read_on: 0.,
            limit: budget,
            budget: allowed(budget, source.free_memory()),
            stop: false,
            started: false,
            played: false,
            unasked: true,
        };
        let shared = Arc::new(Shared { state: Mutex::new(state), turn: Condvar::new(), source, events, name });
        let (rescan, wake) = mpsc::channel();
        let (looker, changed) = (shared.clone(), rescan.clone());
        let _ = std::thread::Builder::new().name("rf-frames-list".into()).spawn(move || looker.look_after_folder(&changed, &wake));
        (Reader { shared, rescan }, received)
    }

    pub fn line(&self) -> Arc<Timeline> {
        self.shared.state.lock().line.clone()
    }

    /// Whether the folder itself cannot be read (deleted, the disk taken out, the network gone).
    pub fn folder_gone(&self) -> bool {
        self.shared.state.lock().gone
    }

    /// Where the playhead is. Frames being read that will not be wanted for long are given up when it jumped.
    pub fn place(&self, mode: Mode, head: usize, lap: u64) {
        let mut s = self.shared.state.lock();
        let jumped = s.distance(head) > 2;
        let (was, ran) = (s.position(s.head), matches!(s.mode, Mode::Play { .. }));
        (s.mode, s.head, s.lap) = (mode, head, lap);
        s.played |= matches!(mode, Mode::Play { .. });
        if !ran || s.position(head) < was {
            s.read_on = 0.;
        }
        if jumped {
            let far: Vec<i64> = s.busy.iter().filter(|(n, b)| s.distance(s.line.slot_of(**n)) > b.distance_at_start.max(s.at_once * 2)).map(|(n, _)| *n).collect();
            for number in far {
                s.cancel(number);
            }
        }
        let start = if mode != Mode::Still && !std::mem::replace(&mut s.started, true) { s.at_once } else { 0 };
        let old = s.change_over();
        drop(s);
        free_elsewhere(old);
        for i in 0..start {
            let shared = self.shared.clone();
            let _ = std::thread::Builder::new().name(format!("rf-frames-{i}")).spawn(move || shared.work());
        }
        self.shared.turn.notify_all();
    }

    /// The size, the turn and the colours to make pictures in. Pictures that are only too small are shown until the sharper ones are
    /// there, so a film that is zoomed into runs on; pictures turned or coloured otherwise are let go.
    pub fn set_shape(&self, shape: Shape) {
        let mut s = self.shared.state.lock();
        if s.shape == shape {
            return;
        }
        let same = (s.shape.turned, s.shape.inverted) == (shape.turned, shape.inverted);
        s.shape = shape;
        let old = if same {
            (s.shot_bytes, s.takes) = (0, 0);
            s.read_on = 0.;
            vec![]
        } else {
            s.forget_all()
        };
        drop(s);
        free_elsewhere(old);
        self.shared.turn.notify_all();
    }

    /// The layer to read (`None`: the finished picture). A running film goes on with the one before until there is enough of the new one.
    pub fn set_pass(&self, pass: Option<Pass>) {
        let mut s = self.shared.state.lock();
        if s.pass.as_deref() == pass.as_ref() {
            return;
        }
        let old = s.change_pass(pass.map(Arc::new));
        drop(s);
        free_elsewhere(old);
        self.shared.turn.notify_all();
    }

    pub fn pass(&self) -> Option<Arc<Pass>> {
        self.shared.state.lock().pass.clone()
    }

    /// The pictures there are of a slot, of the layer that is shown and of the one that will be.
    pub fn shots(&self, slot: usize) -> Vec<Arc<Shot>> {
        let s = self.shared.state.lock();
        let Some(number) = s.line.number_at(slot) else { return vec![] };
        let before = s.before.as_ref().and_then(|b| b.ready.get(&number));
        before.into_iter().chain(s.ready.get(&number)).cloned().collect()
    }

    /// Whether the film would run as evenly in pictures of this size: all of them fit into the memory, or a second of them does beside
    /// the ones in work and the frames have been read fast enough so far (a larger picture takes up to a half longer to make).
    pub fn could_play_in(&self, size: (f32, f32), fps: f32) -> bool {
        let s = self.shared.state.lock();
        let one = (f64::from(size.0) * f64::from(size.1) * 4.).max(1.);
        let budget = s.budget as f64;
        let work = s.together() as f64 * (s.takes as f64 + one);
        budget / one >= s.line.files.len() as f64 || ((budget - work) / one >= f64::from(fps) && s.pace > 0. && s.each() * f64::from(fps) < 0.6)
    }

    /// Faulty frames are tried again at once (the user pressed play again).
    pub fn forgive(&self) {
        self.shared.state.lock().faults.clear();
        self.shared.turn.notify_all();
        let _ = self.rescan.send(());
    }

    pub fn at(&self, slot: usize) -> Found {
        let s = self.shared.state.lock();
        let Some(number) = s.line.number_at(slot) else { return Found::Waiting };
        if matches!(s.line.slots[slot], Slot::Hole(_)) {
            return Found::Faulty(Fault::Missing);
        }
        // (what is wrong with the frames of the new layer is said when it is shown)
        if let Some(before) = &s.before {
            return before.ready.get(&number).map_or(Found::Waiting, |shot| Found::Ready(shot.clone()));
        }
        if let Some(shot) = s.ready.get(&number) {
            return Found::Ready(shot.clone());
        }
        s.faults.get(&number).map_or(Found::Waiting, |(f, _)| Found::Faulty(*f))
    }

    /// The slots of faulty frames (the ones without a file are holes in the timeline already).
    pub fn faulty(&self) -> Vec<(usize, Fault)> {
        let s = self.shared.state.lock();
        let mut out: Vec<(usize, Fault)> = s.faults.iter().map(|(n, (f, _))| (s.line.slot_of(*n), *f)).collect();
        out.sort_unstable_by_key(|(slot, _)| *slot);
        out
    }

    /// Whether there is no frame at all that could be shown: every file has been tried and none of them reads.
    pub fn nothing_reads(&self) -> bool {
        let s = self.shared.state.lock();
        s.ready.is_empty() && s.line.files.iter().all(|f| s.faults.contains_key(&f.number))
    }

    /// How many of the next slots from `slot` on, in playing order, are settled (ready, faulty, or without a file), up to `most`.
    pub fn settled(&self, slot: usize, most: usize) -> usize {
        let s = self.shared.state.lock();
        let n = s.line.len();
        let most = most.min(n);
        let route = if let Mode::Play { route, .. } = s.mode { route } else { Route::default() };
        (0..most).take_while(|d| route.after(slot, *d as u64, n).is_none_or(|p| s.is_settled(p.slot))).count()
    }

    /// The runs of slots whose pictures wait ready, for the bar: first and how many.
    pub fn in_memory(&self) -> Vec<(usize, usize)> {
        let s = self.shared.state.lock();
        let mut slots: Vec<usize> = s.ready.keys().map(|n| s.line.slot_of(*n)).collect();
        slots.sort_unstable();
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for slot in slots {
            match runs.last_mut() {
                Some((first, n)) if *first + *n == slot => *n += 1,
                _ => runs.push((slot, 1)),
            }
        }
        runs
    }

    /// The memory held by ready pictures, and what is allowed.
    pub fn memory(&self) -> (usize, usize) {
        let s = self.shared.state.lock();
        (s.held(), s.budget)
    }

    pub fn reads(&self) -> u64 {
        self.shared.state.lock().reads
    }

    pub fn head_start(&self, fps: f32) -> usize {
        self.shared.state.lock().head_start(fps)
    }

    /// How many frames can wait ready at once, as far as is known by now.
    pub fn room(&self) -> usize {
        let s = self.shared.state.lock();
        if s.shot_bytes == 0 { usize::MAX } else { (s.budget / s.shot_bytes).max(1) }
    }
}

impl Shared {
    /// One reading thread.
    fn work(&self) {
        lower_priority();
        let mut s = self.state.lock();
        loop {
            if s.stop {
                return;
            }
            let Some(Next { slot, lap, go, go_before }) = s.next() else {
                self.turn.wait(&mut s);
                continue;
            };
            let Some(file) = s.line.file_at(slot).cloned() else { continue };
            let mut old: Old = go.into_iter().filter_map(|number| s.let_go(number)).collect();
            old.extend(go_before.into_iter().filter_map(|number| s.let_go_before(number)));
            let unasked = s.mode == Mode::Ahead;
            s.tokens += 1;
            let (token, cancel, shape, pass) = (s.tokens, Arc::new(AtomicBool::new(false)), s.shape, s.pass.clone());
            let distance_at_start = s.distance(slot);
            s.read_from(slot);
            s.busy.insert(file.number, Busy { token, cancel: cancel.clone(), distance_at_start, stage: Stage::Reading });
            s.from_disk += 1;
            drop(s);
            drop(old);

            if unasked && !self.source.reads_unasked(&file.name) {
                s = self.state.lock();
                (s.unasked, s.from_disk) = (false, s.from_disk - 1);
                if s.busy.get(&file.number).is_some_and(|b| b.token == token) {
                    s.busy.remove(&file.number);
                }
                self.turn.notify_all();
                continue;
            }

            let taken = std::cell::Cell::new(0u64);
            let off_disk = std::cell::Cell::new(false);
            let waited = std::cell::Cell::new(0f64);
            let begun = Instant::now();
            // (asked once the whole file is in memory)
            let admit = |bytes: u64| {
                let from = Instant::now();
                let mut s = self.state.lock();
                off_disk.set(true);
                s.from_disk -= 1;
                let took = from.duration_since(begun).as_secs_f64();
                s.disk_pace = if s.disk_pace == 0. { took } else { s.disk_pace * 0.8 + took * 0.2 };
                s.takes = s.takes.max(bytes as usize);
                self.turn.notify_all();
                // (the first ones are begun before it is known how much one takes)
                let stage = |s: &mut State, stage: Stage| {
                    if let Some(busy) = s.busy.get_mut(&file.number).filter(|b| b.token == token) {
                        busy.stage = stage;
                    }
                };
                stage(&mut s, Stage::Waiting);
                while !cancel.load(Ordering::Relaxed) && !s.has_room(file.number, bytes) {
                    self.turn.wait(&mut s);
                }
                waited.set(from.elapsed().as_secs_f64());
                if cancel.load(Ordering::Relaxed) {
                    return false;
                }
                s.in_flight += bytes;
                stage(&mut s, Stage::Admitted);
                taken.set(bytes);
                true
            };
            let got = self.source.read(&file.name, shape, pass.as_deref(), &cancel, &admit);
            let took = begun.elapsed().as_secs_f64();

            s = self.state.lock();
            s.from_disk -= usize::from(!off_disk.get());
            s.in_flight -= taken.get();
            s.reads += 1;
            // a picture of the time before a jump, a new size or a change of the file is of no use to anybody
            let wanted = s.busy.get(&file.number).is_some_and(|b| b.token == token);
            let mut old = vec![];
            if wanted {
                s.busy.remove(&file.number);
                match got {
                    Some(Ok(mut shot)) => {
                        shot.pass = pass;
                        // (waiting for room is not work: counted as such, a film that is read fast enough would seem too slow, and
                        // frames would be left out for nothing)
                        let took = took - waited.get();
                        s.pace = if s.pace == 0. { took } else { s.pace * 0.8 + took * 0.2 };
                        s.shot_bytes = s.shot_bytes.max(shot.bytes);
                        old.extend(s.let_go(file.number));
                        s.ready_bytes += shot.bytes;
                        s.faults.remove(&file.number);
                        s.ready.insert(file.number, Arc::new(shot));
                    }
                    Some(Err(fault)) => {
                        s.faults.insert(file.number, (fault, lap));
                    }
                    None => {}
                }
                old.extend(s.change_over());
                let _ = self.events.unbounded_send(Event::Frame);
            }
            self.turn.notify_all();
            if !old.is_empty() {
                drop(s);
                free_elsewhere(old);
                s = self.state.lock();
            }
        }
    }

    /// Lists the folder again whenever something happens in it, and now and then without that.
    fn look_after_folder(&self, changed: &mpsc::Sender<()>, wake: &mpsc::Receiver<()>) {
        lower_priority();
        let from_disk_at_once = self.source.from_disk_at_once().max(1);
        self.state.lock().from_disk_at_once = from_disk_at_once;
        self.turn.notify_all();
        let mut watch = self.source.watch(changed.clone());
        let mut pause = LOOK_AGAIN;
        loop {
            let _ = wake.recv_timeout(pause);
            while wake.try_recv().is_ok() {}
            if self.state.lock().stop {
                return;
            }
            let free = self.source.free_memory();
            let old = self.state.lock().fit_into(free);
            drop(old);
            let begun = Instant::now();
            let listed = self.source.list();
            let took = begun.elapsed();
            let mut old = vec![];
            let mut s = self.state.lock();
            if s.stop {
                return;
            }
            let news = match &listed {
                Ok(files) => {
                    let line = s.line.again(&self.name, files);
                    let back = std::mem::replace(&mut s.gone, false);
                    let news = back || line != *s.line;
                    if news {
                        old = s.relist(line);
                    }
                    if back {
                        // (what could not be read while the disk was away is not the files' fault)
                        s.faults.clear();
                    }
                    news
                }
                Err(e) => {
                    log::debug!("sequence folder: {e}");
                    !std::mem::replace(&mut s.gone, true)
                }
            };
            let gone = s.gone;
            // while playing, the next lap tries again; while stopped, this does
            if !matches!(s.mode, Mode::Play { .. }) && s.faults.values().any(|(f, _)| passing(*f)) {
                s.faults.retain(|_, (f, _)| !passing(*f));
                self.turn.notify_all();
            }
            drop(s);
            drop(old);
            if gone {
                // the watch belongs to the folder that is not there: a new one is needed when it is back
                watch = None;
            } else if watch.is_none() {
                watch = self.source.watch(changed.clone());
            }
            // a folder that takes a second to list is not listed every five
            pause = if gone { LOOK_FOR_FOLDER } else { LOOK_AGAIN.max(took * 20) };
            if news {
                self.turn.notify_all();
                let _ = self.events.unbounded_send(Event::Folder);
            }
        }
    }
}

/// A fault that goes away without the folder saying anything.
fn passing(f: Fault) -> bool {
    matches!(f, Fault::Locked | Fault::Unfinished | Fault::Unreachable)
}

/// Reading ahead must not slow down what the user does meanwhile.
fn lower_priority() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

/// Whether the name alone lets the file be a frame of a sequence.
pub fn may_be_frame(path: &Path) -> bool {
    let (name, ext) = (path.file_name().and_then(|n| n.to_str()), path.extension().and_then(|e| e.to_str()));
    name.is_some_and(rf_core::frames::may_be_frame) && ext.is_some_and(frame::playable)
}

/// The sequence a file belongs to, looked for off the interface thread; `None` for a file of its own.
pub fn find(path: &Path) -> Option<Timeline> {
    if !may_be_frame(path) {
        return None;
    }
    let name = path.file_name()?.to_str()?;
    let dir = path.parent()?;
    let line = Timeline::find(dir, name, &timeline::list(dir).ok()?)?;
    (!photos(&line)).then_some(line)
}

/// Numbered photos of a camera, by what is in them: at most three files are opened, and only their headers are read.
fn photos(line: &Timeline) -> bool {
    let n = line.files.len();
    let mut sizes = HashSet::new();
    for i in [0, n / 2, n - 1] {
        let Some(facts) = frame::facts(&line.dir.join(&line.files[i].name)) else { continue };
        if facts.camera {
            return true;
        }
        sizes.insert(facts.size);
    }
    // (one frame of another size is a mistake worth seeing; three sizes in three files are three pictures)
    sizes.len() == 3
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_alpha_of_the_file_turns_with_the_picture() {
        // the alpha of the picture numbers its pixels, and the file has the same numbers and 100 more
        let picture = |file_alpha| frame::Picture {
            pixels: rf_win::thumbs::Bgra { width: 3, height: 2, data: (1..=6u8).flat_map(|n| [0, 0, 0, n]).collect() },
            file_alpha,
            width: 3,
            height: 2,
            see_through: true,
            exif: vec![],
        };
        let alphas = |shot: &Shot| shot.one_channel(3).unwrap().image.as_bytes(0).unwrap().chunks_exact(4).map(|p| p[0]).collect::<Vec<u8>>();
        for turned in 0..4 {
            let shape = Shape { max_side: 64, turned, inverted: false };
            let (plain, glow) = (shot(picture(None), shape).unwrap(), shot(picture(Some((101..=106).collect())), shape).unwrap());
            assert_eq!(alphas(&glow), alphas(&plain).iter().map(|n| n + 100).collect::<Vec<_>>(), "turned {turned}");
            // (it counts as memory, and only where it is)
            assert_eq!((plain.bytes, glow.bytes), (24, 30));
        }
    }

    /// Twelve frames of 20 MB in 64 MB of memory, all begun at once, and the playhead on frame 7: which of them may be made now.
    fn admitted(back: bool, stage: Stage, in_flight: u64) -> Vec<i64> {
        let files: Vec<(String, Stamp)> = (1..=12).map(|n| (format!("a.{n:04}.png"), Stamp { len: 1, modified: None })).collect();
        let line = Timeline::find(Path::new("d"), "a.0001.png", &files).unwrap();
        let shape = Shape { max_side: 64, turned: 0, inverted: false };
        let folder = Folder { dir: "d".into(), ext: "png".into() };
        let (reader, _events) = Reader::new(line, "a.0001.png".into(), Box::new(folder), shape, 64 << 20);
        let mut s = reader.shared.state.lock();
        s.mode = Mode::Play { fps: 24., rolling: false, route: Route { back, ..Route::default() }, every_frame: false };
        (s.head, s.budget, s.in_flight, s.takes) = (6, 64 << 20, in_flight, 20 << 20);
        for n in 1..=12 {
            s.busy.insert(n, Busy { token: 0, cancel: Arc::default(), distance_at_start: 0, stage });
        }
        let mut out: Vec<i64> = (1..=12).filter(|n| s.has_room(*n, 20 << 20)).collect();
        out.sort_by_key(|n| s.distance(s.line.slot_of(*n)));
        out
    }

    #[test]
    fn the_frames_due_first_have_the_first_claim_to_the_memory() {
        // whether their files are there or still on the way
        for stage in [Stage::Reading, Stage::Waiting] {
            assert_eq!(admitted(false, stage, 20 << 20), [7, 8], "room for two beside the one in work");
            assert_eq!(admitted(false, stage, 40 << 20), [7]);
            assert!(admitted(false, stage, 60 << 20).is_empty());
            assert_eq!(admitted(true, stage, 20 << 20), [7, 6], "backwards the way goes to the smaller numbers");
        }
        // nothing is being made: the nearest of those that wait goes, whatever its size; when none waits, whichever comes first
        assert_eq!(admitted(false, Stage::Waiting, 0), [7, 8, 9], "all of them fit");
        assert_eq!(admitted(false, Stage::Reading, 0).len(), 12);
    }
}
