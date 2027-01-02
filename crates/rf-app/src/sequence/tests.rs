//! The reader and its threads against files that are slow, broken, held, deleted and written over while the film runs.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use rf_win::look::frame::{Fault, Pass, Picture};
use rf_win::thumbs::Bgra;

use crate::settings::SequenceEnd;

use super::reader::{Folder, allowed, look_share, Found, Mode, Reader, Shape, Shot, Source, shot};
use super::route::Route;
use super::timeline::{Stamp, Timeline, list};

const SHAPE: Shape = Shape { max_side: 64, turned: 0, inverted: false };
const PLAY: Mode = play(24., false);
const ROUND: Route = Route { end: SequenceEnd::Loop, back: false };
const PLENTY: usize = 64 << 20;

const fn play(fps: f32, rolling: bool) -> Mode {
    Mode::Play { fps, rolling, route: ROUND, every_frame: false }
}

/// Waits for something the threads do; a test that waits in vain says for what.
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let begun = Instant::now();
    while !done() {
        assert!(begun.elapsed() < Duration::from_secs(20), "never happened: {what}");
        std::thread::sleep(Duration::from_millis(3));
    }
}

// ---- a source that only pretends ----

#[derive(Clone)]
struct Pretend(Arc<Inside>);

struct Inside {
    /// Frame number → what reading it gives (its grey, or a fault), and the state of its file.
    files: Mutex<HashMap<i64, (Result<u8, Fault>, u64)>>,
    gone: Mutex<bool>,
    takes: Duration,
    cost: u64,
    /// The bytes of a file, as the folder tells them.
    len: u64,
    side: u32,
    threads: usize,
    /// How long the disk takes for a file, how many files it may give at once, and how many it has given at once at most.
    disk: Duration,
    /// Single frames that are different: what they cost, and the ones the disk does not give as long as they stand here.
    cost_for: HashMap<i64, u64>,
    held: Mutex<Vec<i64>>,
    from_disk_at_once: usize,
    disk_now: AtomicUsize,
    disk_most: AtomicUsize,
    free: Mutex<Option<u64>>,
    /// The files may be read before anybody asked for them.
    unasked: bool,
    /// Frames that do not have the other layers.
    plain: Vec<i64>,
    /// Frames given up in the middle.
    given_up: AtomicUsize,
    reads: Mutex<Vec<i64>>,
    now: AtomicUsize,
    most: AtomicUsize,
    changed: Mutex<Option<mpsc::Sender<()>>>,
}

impl Pretend {
    fn new(frames: std::ops::RangeInclusive<i64>, takes: Duration, threads: usize) -> Pretend {
        Pretend(Arc::new(Inside {
            files: Mutex::new(frames.map(|n| (n, (Ok(n as u8), 1))).collect()),
            gone: Mutex::new(false),
            takes,
            cost: 1000,
            len: 0,
            side: 64,
            threads,
            disk: Duration::ZERO,
            cost_for: HashMap::new(),
            held: Mutex::default(),
            from_disk_at_once: usize::MAX,
            disk_now: AtomicUsize::new(0),
            disk_most: AtomicUsize::new(0),
            free: Mutex::default(),
            unasked: true,
            plain: vec![],
            given_up: AtomicUsize::new(0),
            reads: Mutex::default(),
            now: AtomicUsize::new(0),
            most: AtomicUsize::new(0),
            changed: Mutex::default(),
        }))
    }

    fn set(&self, number: i64, what: Option<Result<u8, Fault>>) {
        let mut files = self.0.files.lock();
        let version = files.get(&number).map_or(1, |f| f.1) + 1;
        match what {
            Some(w) => files.insert(number, (w, version)),
            None => files.remove(&number),
        };
    }

    /// The folder says that something happened.
    fn tell(&self) {
        until("the folder is watched", || self.0.changed.lock().is_some());
        let _ = self.0.changed.lock().as_ref().unwrap().send(());
    }

    fn open(&self, budget: usize) -> Reader {
        let line = Timeline::find(Path::new("d"), "a.0001.png", &self.list().unwrap()).unwrap();
        Reader::new(line, "a.0001.png".into(), Box::new(self.clone()), SHAPE, budget).0
    }

    fn reads_of(&self, number: i64) -> usize {
        self.0.reads.lock().iter().filter(|n| **n == number).count()
    }
}

fn number_of(name: &str) -> i64 {
    name[2..6].parse().unwrap()
}

impl Source for Pretend {
    fn list(&self) -> std::io::Result<Vec<(String, Stamp)>> {
        if *self.0.gone.lock() {
            return Err(std::io::ErrorKind::NotFound.into());
        }
        Ok(self.0.files.lock().iter().map(|(n, (_, v))| (format!("a.{n:04}.png"), Stamp { len: self.0.len + *v, modified: None })).collect())
    }

    fn read(&self, name: &str, shape: Shape, pass: Option<&Pass>, unwanted: &AtomicBool, admit: &dyn Fn(u64) -> bool) -> Option<Result<Shot, Fault>> {
        let number = number_of(name);
        self.0.reads.lock().push(number);
        let now = self.0.disk_now.fetch_add(1, Ordering::SeqCst) + 1;
        self.0.disk_most.fetch_max(now, Ordering::SeqCst);
        std::thread::sleep(self.0.disk);
        while self.0.held.lock().contains(&number) && !unwanted.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(3));
        }
        self.0.disk_now.fetch_sub(1, Ordering::SeqCst);
        let what = if *self.0.gone.lock() { Err(Fault::Missing) } else { self.0.files.lock().get(&number).map_or(Err(Fault::Missing), |f| f.0) };
        // (another layer has the picture's grey and as much more as its name says)
        let more: u8 = pass.map_or(0, |p| p.layer.parse().unwrap());
        let what = if more > 0 && self.0.plain.contains(&number) { Err(Fault::NoLayer) } else { what.map(|grey| grey + more) };
        if what.is_ok() && !admit(self.0.cost_for.get(&number).copied().unwrap_or(self.0.cost)) {
            return None;
        }
        let now = self.0.now.fetch_add(1, Ordering::SeqCst) + 1;
        self.0.most.fetch_max(now, Ordering::SeqCst);
        let begun = Instant::now();
        while begun.elapsed() < self.0.takes && !unwanted.load(Ordering::Relaxed) {
            std::thread::sleep((self.0.takes - begun.elapsed().min(self.0.takes)).min(Duration::from_millis(10)));
        }
        self.0.now.fetch_sub(1, Ordering::SeqCst);
        if unwanted.load(Ordering::Relaxed) {
            self.0.given_up.fetch_add(1, Ordering::SeqCst);
        }
        Some(what.and_then(|grey| {
            let side = self.0.side;
            let pixels = Bgra { width: side, height: side, data: vec![grey; (side * side * 4) as usize] };
            shot(Picture { pixels, file_alpha: None, width: side, height: side, see_through: false, exif: vec![] }, shape).ok_or(Fault::Damaged)
        }))
    }

    fn reads_unasked(&self, _: &str) -> bool {
        self.0.unasked
    }

    fn watch(&self, changed: mpsc::Sender<()>) -> Option<Box<dyn std::any::Any>> {
        *self.0.changed.lock() = Some(changed);
        Some(Box::new(()))
    }

    fn at_once(&self) -> usize {
        self.0.threads
    }

    fn from_disk_at_once(&self) -> usize {
        self.0.from_disk_at_once
    }

    fn free_memory(&self) -> Option<u64> {
        *self.0.free.lock()
    }
}

/// The first byte of the picture that is ready for a frame number.
fn grey(r: &Reader, number: i64) -> Option<u8> {
    match r.at(r.line().slot_of(number)) {
        Found::Ready(s) => Some(s.image.as_bytes(0).unwrap()[0]),
        _ => None,
    }
}

fn fault(r: &Reader, number: i64) -> Option<Fault> {
    match r.at(r.line().slot_of(number)) {
        Found::Faulty(f) => Some(f),
        _ => None,
    }
}

#[test]
fn a_sequence_nobody_plays_reads_nothing() {
    let s = Pretend::new(1..=20, Duration::ZERO, 4);
    let r = s.open(PLENTY);
    std::thread::sleep(Duration::from_millis(60));
    assert!(s.0.reads.lock().is_empty());
    r.place(Mode::Near, 10, 0);
    until("the frames around are read", || r.settled(0, 20) == 20 || s.0.reads.lock().len() >= 20);
}

#[test]
fn a_film_that_is_paused_is_read_on_until_the_memory_is_full() {
    let one = 64 * 64 * 4;
    // stepped through and never played: the frames around, and no more
    let s = Pretend::new(1..=100, Duration::ZERO, 4);
    let r = s.open(PLENTY);
    r.place(Mode::Near, 50, 0);
    until("the frames around are ready", || r.settled(38, 33) == 33);
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(s.0.reads.lock().len(), 33);
    // played for a moment
    r.place(PLAY, 50, 0);
    r.place(Mode::Near, 50, 0);
    until("all of it", || r.settled(0, 100) == 100);
    // (near its end the start of the film comes next)
    let s = Pretend::new(1..=100, Duration::from_millis(5), 1);
    let r = s.open(PLENTY);
    r.place(PLAY, 95, 0);
    r.place(Mode::Near, 95, 0);
    until("the start of it too", || r.settled(0, 100) == 100);

    // room for sixty: they are read once, and none is let go for another
    let s = Pretend::new(1..=100, Duration::from_millis(1), 4);
    let r = s.open(60 * one);
    r.place(PLAY, 50, 0);
    until("the first ones", || r.settled(50, 8) == 8);
    r.place(Mode::Near, 50, 0);
    let mut read = 0;
    until("it rests", || {
        std::thread::sleep(Duration::from_millis(80));
        let now = s.0.reads.lock().len();
        std::mem::replace(&mut read, now) == now
    });
    let (held, _) = r.memory();
    assert!((50 * one..=60 * one).contains(&held), "{} pictures", held / one);
    assert!(read <= 64, "{read} files read");
    assert_eq!(r.settled(50, 40), 40, "the ones that come next");
    // another layer while it is paused: the pictures of the one before give their room up at once
    r.set_pass(layer(100));
    until("as many of the new layer", || r.settled(50, 40) == 40);
    assert_eq!(grey(&r, 51), Some(151));
    until("nothing of the one before is left", || r.memory().0 == r.in_memory().iter().map(|(_, n)| n * one).sum::<usize>());
}

#[test]
fn a_picture_looked_at_for_a_moment_has_the_start_of_its_film_ready_and_no_more() {
    let s = Pretend::new(1..=60, Duration::from_millis(2), 4);
    let r = s.open(PLENTY);
    r.place(Mode::Ahead, 55, 0);
    until("twenty from there, over the end", || r.settled(55, 20) == 20);
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(s.0.reads.lock().len(), 20);
    // play reads none of them again
    r.place(PLAY, 55, 0);
    until("the rest", || r.settled(0, 60) == 60);
    assert_eq!(s.0.reads.lock().len(), 60);

    // a share, a slow disk or a file in the cloud: nothing before play is pressed, and everything after it
    let mut inside = Arc::into_inner(Pretend::new(1..=20, Duration::ZERO, 4).0).unwrap();
    inside.unasked = false;
    let s = Pretend(Arc::new(inside));
    let r = s.open(PLENTY);
    r.place(Mode::Ahead, 0, 0);
    std::thread::sleep(Duration::from_millis(60));
    assert!(s.0.reads.lock().is_empty());
    r.place(PLAY, 0, 0);
    until("all are ready", || r.settled(0, 20) == 20);
}

#[test]
fn another_file_or_a_closed_window_gives_up_what_is_being_read() {
    let s = Pretend::new(1..=60, Duration::from_secs(5), 4);
    let r = s.open(PLENTY);
    r.place(Mode::Ahead, 0, 0);
    until("four are in work", || s.0.now.load(Ordering::SeqCst) == 4);
    let begun = Instant::now();
    drop(r);
    until("all four are given up", || s.0.given_up.load(Ordering::SeqCst) == 4);
    assert!(begun.elapsed() < Duration::from_secs(2), "{:?}", begun.elapsed());
}

#[test]
fn frames_are_read_ahead_several_at_a_time_and_kept_for_the_next_lap() {
    let s = Pretend::new(1..=20, Duration::from_millis(5), 4);
    let r = s.open(PLENTY);
    r.place(PLAY, 5, 0);
    until("all are ready", || r.settled(0, 20) == 20);
    assert_eq!(s.0.most.load(Ordering::SeqCst), 4);
    assert!(s.0.reads.lock()[..4].iter().all(|n| (6..=10).contains(n)), "the playhead's come first: {:?}", s.0.reads.lock());
    r.place(PLAY, 3, 1);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(s.0.reads.lock().len(), 20, "nothing is read twice");
}

#[test]
fn memory_stays_inside_its_limit_while_the_film_goes_round() {
    let s = Pretend::new(1..=60, Duration::from_micros(300), 4);
    // room for ten pictures
    let one = 64 * 64 * 4;
    let r = s.open(10 * one);
    for i in 0..300usize {
        r.place(play(1000., false), i % 60, (i / 60) as u64);
        until("the frame at the playhead", || !matches!(r.at(i % 60), Found::Waiting));
        // (the four that are being made when the first picture tells its size may come on top)
        assert!(r.memory().0 <= 14 * one, "{} pictures", r.memory().0 / one);
    }
    until("back inside", || {
        r.place(PLAY, 0, 9);
        r.memory().0 <= 10 * one
    });
}

#[test]
fn the_frame_a_film_waits_for_is_read_before_the_ones_further_on() {
    // the reading takes twice as long as the film, so every second frame is left out; and there is room for ten of sixty
    let s = Pretend::new(1..=60, Duration::from_millis(8), 4);
    let one = 64 * 64 * 4;
    let r = s.open(10 * one);
    r.place(play(1000., true), 0, 0);
    until("the film runs", || r.memory().0 >= 5 * one);
    // the film is begun anew where it is, and that may be a frame that was left out
    for slot in 1..=6 {
        r.place(play(900., false), slot, 0);
        until("the frame at the playhead", || !matches!(r.at(slot), Found::Waiting));
    }
}

#[test]
fn a_computer_short_of_memory_keeps_fewer_frames() {
    const MB: u64 = 1 << 20;
    let kept = |free: u64| allowed(512 << 20, Some(free * MB)) >> 20;
    assert_eq!([64_000, 2048, 1536, 1280, 1000, 0].map(kept), [512, 512, 256, 128, 64, 64]);
    assert_eq!((allowed(7, None), allowed(1 << 20, Some(0))), (7, 1 << 20), "a small limit stays small");

    // 40 pictures of 4 MB are ready when another program takes the memory
    let mut inside = Arc::into_inner(Pretend::new(1..=40, Duration::ZERO, 4).0).unwrap();
    inside.side = 1024;
    let s = Pretend(Arc::new(inside));
    let r = s.open(512 << 20);
    r.place(PLAY, 10, 0);
    until("all are ready", || r.settled(0, 40) == 40);
    *s.0.free.lock() = Some(500 * MB);
    s.tell();
    until("most are let go", || r.memory().0 <= 64 << 20);
    assert!(matches!(r.at(10), Found::Ready(_)) && matches!(r.at(11), Found::Ready(_)), "the next ones stay");
}

#[test]
fn big_pictures_are_not_decoded_all_at_once() {
    let mut inside = Arc::into_inner(Pretend::new(1..=20, Duration::from_millis(5), 8).0).unwrap();
    inside.cost = 600 << 20;
    let s = Pretend(Arc::new(inside));
    let r = s.open(PLENTY);
    r.place(PLAY, 0, 0);
    until("all are ready", || r.settled(0, 20) == 20);
    assert_eq!(s.0.most.load(Ordering::SeqCst), 1, "two of them would take more than the limit");
}

#[test]
fn large_files_are_not_begun_all_at_once_before_the_first_has_been_read() {
    let mut s = Pretend::new(1..=40, Duration::ZERO, 12);
    let inside = Arc::get_mut(&mut s.0).unwrap();
    // (what a frame takes is its file and more: see `Opened::cost`)
    (inside.len, inside.cost, inside.disk) = (30 << 20, 31 << 20, Duration::from_millis(150));
    let r = s.open(PLENTY);
    r.place(Mode::Ahead, 0, 0);
    until("some frames are ready", || r.settled(0, 6) == 6);
    let most = s.0.disk_most.load(Ordering::SeqCst);
    assert!(most <= 2, "two files of 30 MB fit into 64 MB, not {most}");
}

#[test]
fn a_frame_with_the_first_claim_holds_up_nobody() {
    let mut s = Pretend::new(1..=16, Duration::from_millis(5), 12);
    let inside = Arc::get_mut(&mut s.0).unwrap();
    inside.cost = 20 << 20;
    // damaged, deleted while it is read, and one the disk does not give
    inside.files.get_mut().insert(3, (Err(Fault::Damaged), 1));
    *inside.held.get_mut() = vec![4, 5];
    let r = s.open(PLENTY);
    r.place(PLAY, 0, 0);
    until("both are being read", || s.reads_of(4) == 1 && s.reads_of(5) == 1);
    s.set(4, None);
    s.tell();
    until("the others are ready", || (1..=16).filter(|n| !(3..=5).contains(n)).all(|n| grey(&r, n).is_some()));
    until("the faults are told", || (fault(&r, 3), fault(&r, 4)) == (Some(Fault::Damaged), Some(Fault::Missing)));
    assert!(grey(&r, 5).is_none(), "it is still held");
    s.0.held.lock().clear();
    until("the slow one is ready too", || grey(&r, 5).is_some());

    // and one that is larger than all the memory there is
    let mut s = Pretend::new(1..=16, Duration::from_millis(5), 12);
    let inside = Arc::get_mut(&mut s.0).unwrap();
    inside.cost = 20 << 20;
    inside.cost_for = HashMap::from([(2, 200 << 20)]);
    let r = s.open(PLENTY);
    r.place(PLAY, 0, 0);
    until("all are ready, the large one too", || (1..=16).all(|n| grey(&r, n).is_some()));
}

#[test]
fn waiting_for_room_is_not_taken_for_work() {
    // one of twelve has room, so the last one waits eleven times as long as it is worked on
    let mut s = Pretend::new(1..=12, Duration::from_millis(60), 12);
    Arc::get_mut(&mut s.0).unwrap().cost = 40 << 20;
    let r = s.open(PLENTY);
    r.place(PLAY, 0, 0);
    until("all are ready", || r.settled(0, 12) == 12);
    // (60 ms are 3 frames at 40 a second, and 8 is the least; a computer four times slower than it should be still stays under this)
    assert!(r.head_start(40.) <= 13, "{} frames", r.head_start(40.));
}

#[test]
fn the_memory_of_the_frames_in_work_counts_too() {
    // room for 100 pictures of 16 KB, and a frame in work takes 200 KB: eight of them at once and nothing beside them
    let mut inside = Arc::into_inner(Pretend::new(1..=200, Duration::from_millis(3), 16).0).unwrap();
    inside.cost = 200 << 10;
    let s = Pretend(Arc::new(inside));
    let r = s.open(1600 << 10);
    r.place(PLAY, 0, 0);
    until("the first are ready", || r.settled(0, 40) == 40);
    let most = s.0.most.load(Ordering::SeqCst);
    assert!((4..=8).contains(&most), "{most} at a time");

    // a film that fits as a whole is read once, even when there is hardly any room beside it
    let mut inside = Arc::into_inner(Pretend::new(1..=99, Duration::ZERO, 16).0).unwrap();
    inside.cost = 200 << 10;
    let s = Pretend(Arc::new(inside));
    let r = s.open(1600 << 10);
    for lap in 0..3 {
        for i in 0..99 {
            r.place(PLAY, i, lap);
            until("the frame at the playhead", || !matches!(r.at(i), Found::Waiting));
        }
    }
    assert_eq!(s.0.reads.lock().len(), 99);
}

#[test]
fn directlook_may_use_a_sixteenth_of_the_memory() {
    const GB: u64 = 1 << 30;
    let mb = |total: Option<u64>| look_share(total) >> 20;
    assert_eq!([mb(None), mb(Some(4 * GB)), mb(Some(16 * GB)), mb(Some(32 * GB)), mb(Some(128 * GB))], [512, 512, 1024, 2048, 4096]);
}

#[test]
fn a_reader_that_cannot_keep_up_leaves_frames_out_evenly() {
    // 3 threads, 100 ms a frame, 60 frames a second wanted: about every second frame can be had
    let s = Pretend::new(1..=200, Duration::from_millis(100), 3);
    let r = s.open(PLENTY);
    r.place(PLAY, 0, 0);
    until("the first are ready", || r.settled(0, 3) == 3);
    let start = Instant::now();
    let mut shown = vec![];
    while start.elapsed() < Duration::from_millis(1500) {
        let slot = 3 + (start.elapsed().as_secs_f64() * 60.) as usize;
        r.place(play(60., true), slot, 0);
        if matches!(r.at(slot), Found::Ready(_)) && shown.last() != Some(&slot) {
            shown.push(slot);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(shown.len() >= 15, "{} of about 40 frames came in time: {shown:?}", shown.len());
    let longest = shown.windows(2).map(|w| w[1] - w[0]).max().unwrap();
    assert!(longest <= 20, "a jump of {longest} frames: {shown:?}");
}

/// Runs the clock over a film of `n` frames for `laps`: the slots shown in each lap, as the player would show them.
fn run(r: &Reader, n: usize, fps: f32, laps: u64) -> Vec<Vec<usize>> {
    let start = Instant::now();
    let mut shown = vec![vec![]; laps as usize];
    loop {
        let at = (start.elapsed().as_secs_f64() * f64::from(fps)) as usize;
        let (slot, lap) = (at % n, at / n);
        if lap >= laps as usize {
            return shown;
        }
        r.place(play(fps, true), slot, lap as u64);
        if matches!(r.at(slot), Found::Ready(_)) && shown[lap].last() != Some(&slot) {
            shown[lap].push(slot);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn a_disk_that_gives_a_third_of_the_frames_gives_every_third_and_the_next_laps_the_others() {
    // 25 files a second from the disk, 60 frames a second wanted
    let mut inside = Arc::into_inner(Pretend::new(1..=90, Duration::from_millis(20), 6).0).unwrap();
    (inside.disk, inside.from_disk_at_once) = (Duration::from_millis(40), 1);
    let s = Pretend(Arc::new(inside));
    let r = s.open(PLENTY);
    r.place(play(60., false), 0, 0);
    until("the first are ready", || r.settled(0, 1) == 1);
    std::thread::sleep(Duration::from_millis(300));
    let laps = run(&r, 90, 60., 6);
    let first = &laps[0];
    let longest = first.windows(2).map(|w| w[1] - w[0]).max().unwrap();
    // (evenly it is every third; a busy computer may lose one now and then, but never a dozen in a row)
    assert!(first.len() >= 20 && longest <= 9, "{} frames, a jump of {longest}: {first:?}", first.len());
    assert!(laps[1].len() > first.len(), "the second lap has more: {} after {}", laps[1].len(), first.len());
    // (a busy computer needs more laps. The film has to go on for them: while it stands, the frames due at once are not begun, and where
    // the clock came late and jumped, what was being read for the frames it jumped over was given up and is read again)
    until("everything is there in the end", || {
        run(&r, 90, 60., 1);
        r.settled(0, 90) == 90
    });
    let reads = s.0.reads.lock().len();
    run(&r, 90, 60., 1);
    assert_eq!(s.0.reads.lock().len(), reads, "and what is there is not read again");
}

#[test]
fn a_spinning_disk_gives_one_file_after_another_and_they_are_decoded_together() {
    let mut inside = Arc::into_inner(Pretend::new(1..=20, Duration::from_millis(40), 4).0).unwrap();
    (inside.disk, inside.from_disk_at_once) = (Duration::from_millis(5), 1);
    // one that cannot be read gives the disk back too
    inside.files.get_mut().insert(3, (Err(Fault::Locked), 1));
    let s = Pretend(Arc::new(inside));
    let r = s.open(PLENTY);
    r.place(PLAY, 0, 0);
    until("all are ready", || r.settled(0, 20) == 20);
    assert_eq!(s.0.disk_most.load(Ordering::SeqCst), 1);
    assert!(s.0.most.load(Ordering::SeqCst) >= 3, "{} at a time", s.0.most.load(Ordering::SeqCst));
}

#[test]
fn a_jump_gives_up_what_was_being_read_far_away() {
    let s = Pretend::new(1..=200, Duration::from_millis(30), 2);
    let r = s.open(PLENTY);
    r.place(PLAY, 0, 0);
    until("reading began", || s.0.reads.lock().len() >= 2);
    r.place(PLAY, 100, 0);
    until("the frame jumped to", || grey(&r, 101).is_some());
}

#[test]
fn a_changed_size_or_turn_makes_the_pictures_again() {
    let s = Pretend::new(1..=5, Duration::ZERO, 2);
    let r = s.open(PLENTY);
    r.place(PLAY, 0, 0);
    until("all are ready", || r.settled(0, 5) == 5);
    r.set_shape(Shape { inverted: true, ..SHAPE });
    until("inverted", || grey(&r, 1) == Some(254));
}

/// The layer whose pictures are lighter by so much; 0 is the finished picture.
fn layer(more: u8) -> Option<Pass> {
    (more > 0).then(|| Pass { layer: more.to_string(), range: None })
}

const ROLLING: Mode = play(24., true);

#[test]
fn another_layer_takes_over_when_the_film_can_go_on_with_it() {
    let s = Pretend::new(1..=60, Duration::from_millis(60), 4);
    let r = s.open(PLENTY);
    r.place(PLAY, 0, 0);
    until("all are ready", || r.settled(0, 60) == 60);
    r.set_pass(layer(100));
    assert_eq!((r.settled(0, 60), r.in_memory()), (0, vec![]), "nothing of the new layer yet");
    let (mut changed, begun) = (None, Instant::now());
    for step in 0..60usize {
        r.place(ROLLING, step, 0);
        let number = step as i64 + 1;
        match (grey(&r, number), changed) {
            (Some(g), None) if g == number as u8 => {}
            (Some(g), None) if g == number as u8 + 100 => {
                changed = Some(step);
                // (there were eight when it changed, and the playhead has gone on since)
                assert!(r.settled(step, 8) >= 6, "{} frames in hand", r.settled(step, 8));
            }
            (g, None) => panic!("frame {number}: {g:?}, neither of the two"),
            (g, Some(_)) => assert!(g.is_none_or(|g| g == number as u8 + 100), "frame {number}: {g:?}, the old one once more"),
        }
        std::thread::sleep((Duration::from_secs_f64((step + 1) as f64 / 24.)).saturating_sub(begun.elapsed()));
    }
    assert!(changed.is_some_and(|step| (2..=40).contains(&step)), "{changed:?}");
    until("the old pictures are gone", || r.memory().0 == r.in_memory().iter().map(|(_, n)| n).sum::<usize>() * 64 * 64 * 4);
}

#[test]
fn a_layer_chosen_while_the_film_stands_is_shown_as_soon_as_it_is_there() {
    let s = Pretend::new(1..=60, Duration::from_millis(40), 4);
    let r = s.open(PLENTY);
    r.place(Mode::Near, 10, 0);
    until("the frame", || grey(&r, 11) == Some(11));
    r.set_pass(layer(100));
    let begun = Instant::now();
    until("the other layer", || match grey(&r, 11) {
        Some(111) => true,
        Some(11) => false,
        g => panic!("{g:?}: the picture before stays until then"),
    });
    assert!(begun.elapsed() < Duration::from_secs(1), "{:?}", begun.elapsed());
}

#[test]
fn back_to_the_layer_on_the_screen_reads_nothing_again() {
    let mut inside = Arc::into_inner(Pretend::new(1..=20, Duration::ZERO, 4).0).unwrap();
    inside.held = Mutex::default();
    let s = Pretend(Arc::new(inside));
    let r = s.open(PLENTY);
    r.place(ROLLING, 0, 0);
    until("all are ready", || r.settled(0, 20) == 20);
    // the disk gives nothing more
    s.0.held.lock().extend(1..=20);
    r.set_pass(layer(100));
    r.set_pass(layer(200));
    r.place(ROLLING, 1, 0);
    assert_eq!(grey(&r, 2), Some(2), "two chosen one after the other: the film goes on");
    r.set_pass(None);
    assert_eq!((r.settled(0, 20), r.memory().0), (20, 20 * 64 * 64 * 4));
}

#[test]
fn both_layers_together_stay_inside_the_memory() {
    // room for twelve pictures of a film of 60
    let one = 64 * 64 * 4;
    let s = Pretend::new(1..=60, Duration::from_millis(2), 2);
    let r = s.open(12 * one);
    r.place(play(240., true), 0, 0);
    until("the memory is full", || r.memory().0 >= 10 * one);
    r.set_pass(layer(100));
    let mut new = false;
    for step in 0..600usize {
        r.place(play(240., true), step % 60, (step / 60) as u64);
        assert!(r.memory().0 <= 14 * one, "{} pictures", r.memory().0 / one);
        new |= grey(&r, (step % 60) as i64 + 1).is_some_and(|g| g > 100);
        std::thread::sleep(Duration::from_millis(4));
    }
    assert!(new, "the new layer had no room to come");
}

#[test]
fn another_layer_comes_where_there_is_room_for_one_picture_only() {
    let one = 64 * 64 * 4;
    for room in 1..=3 {
        // while it stands
        let s = Pretend::new(1..=60, Duration::from_millis(2), 4);
        let r = s.open(room * one);
        r.place(Mode::Near, 10, 0);
        until("the frame", || grey(&r, 11) == Some(11));
        r.set_pass(layer(100));
        until("the other layer while it stands", || grey(&r, 11) == Some(111));
        // and while it runs
        let s = Pretend::new(1..=60, Duration::from_millis(2), 4);
        let r = s.open(room * one);
        let begun = Instant::now();
        let go_on = || {
            let step = (begun.elapsed().as_secs_f64() * 24.) as usize;
            r.place(ROLLING, step % 60, (step / 60) as u64);
            grey(&r, (step % 60) as i64 + 1)
        };
        until("the film runs", || go_on().is_some());
        r.set_pass(layer(100));
        let chosen = Instant::now();
        until("the other layer while it runs", || go_on().is_some_and(|g| g > 100));
        assert!(chosen.elapsed() < Duration::from_secs(4), "room for {room}: {:?}", chosen.elapsed());
        assert!(r.memory().0 <= room * one, "room for {room}");
    }
}

#[test]
fn the_pictures_of_a_channel_take_a_small_part_of_the_memory() {
    let of_4k = 3840 * 2160 * 4;
    let most = |megabytes: usize| super::channel::most(megabytes << 20, of_4k);
    assert_eq!([64, 512, 1024, 4096].map(most), [2, 2, 4, 16]);
}

#[test]
fn a_layer_that_is_read_too_slowly_is_shown_all_the_same() {
    // half a second for a frame and one at a time: there are never eight in a row
    let s = Pretend::new(1..=12, Duration::from_millis(500), 1);
    let r = s.open(PLENTY);
    r.set_pass(layer(100));
    r.place(PLAY, 0, 0);
    until("some are ready", || r.in_memory().iter().map(|(_, n)| n).sum::<usize>() == 12);
    r.set_pass(layer(50));
    let begun = Instant::now();
    until("the other layer", || {
        let step = (begun.elapsed().as_secs_f64() * 24.) as usize;
        r.place(ROLLING, step % 12, (step / 12) as u64);
        grey(&r, (step % 12) as i64 + 1).is_some_and(|g| g < 100)
    });
    let took = begun.elapsed().as_secs_f32();
    assert!((1.9..4.).contains(&took), "{took}");
}

#[test]
fn a_frame_without_the_layer_says_so_and_the_film_goes_on() {
    let mut inside = Arc::into_inner(Pretend::new(1..=20, Duration::ZERO, 4).0).unwrap();
    inside.plain = vec![3, 4];
    let s = Pretend(Arc::new(inside));
    let r = s.open(PLENTY);
    r.place(PLAY, 0, 0);
    until("all are ready", || r.settled(0, 20) == 20);
    r.set_pass(layer(100));
    until("all are settled", || r.settled(0, 20) == 20);
    r.place(ROLLING, 0, 0);
    assert_eq!((fault(&r, 3), fault(&r, 4), grey(&r, 5)), (Some(Fault::NoLayer), Some(Fault::NoLayer), Some(105)));
    r.set_pass(None);
    // (the film runs on: a frame that is due already is not read any more, only the ones after it)
    let mut step = 0;
    until("the finished picture has them", || {
        step += 1;
        r.place(ROLLING, step % 20, (step / 20) as u64);
        grey(&r, 3) == Some(3) && grey(&r, 4) == Some(4)
    });
    assert!(r.faulty().is_empty());
}

#[test]
fn a_larger_size_keeps_the_film_running_until_the_sharper_pictures_are_there() {
    let s = Pretend::new(1..=8, Duration::from_millis(10), 2);
    let r = s.open(PLENTY);
    r.place(PLAY, 0, 0);
    until("all are ready", || r.settled(0, 8) == 8);
    r.set_shape(Shape { max_side: 128, ..SHAPE });
    let side = |n: i64| match r.at(r.line().slot_of(n)) {
        Found::Ready(s) => s.shape.max_side,
        _ => 0,
    };
    until("all are sharper", || {
        let sides: Vec<u32> = (1..=8).map(side).collect();
        assert!(!sides.contains(&0), "a gap: {sides:?}");
        sides.iter().all(|s| *s == 128)
    });
    // smaller again: what is there is good enough
    r.set_shape(SHAPE);
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!((s.0.reads.lock().len(), r.memory().0), (16, 8 * 64 * 64 * 4));
}

#[test]
fn a_film_a_little_too_long_for_the_memory_is_not_read_anew_every_lap() {
    // room for 90 of 100 pictures; at 5 a second, two seconds ahead are ten frames
    let s = Pretend::new(1..=100, Duration::ZERO, 2);
    let r = s.open(90 * 64 * 64 * 4);
    let lap = |lap: u64| {
        for i in 0..100 {
            r.place(play(5., false), i, lap);
            until("the frame at the playhead", || r.settled(i, 5) == 5);
        }
        s.0.reads.lock().len()
    };
    lap(0);
    let (second, third) = (lap(1), lap(2));
    assert!(third - second <= 40, "{} of 100 were read again", third - second);
}

#[test]
fn a_film_that_waits_for_every_frame_reads_the_next_one_first() {
    let mut inside = Arc::into_inner(Pretend::new(1..=60, Duration::ZERO, 4).0).unwrap();
    // the disk gives a third of what the film asks for
    (inside.disk, inside.from_disk_at_once) = (Duration::from_millis(40), 1);
    let s = Pretend(Arc::new(inside));
    let r = s.open(PLENTY);
    for slot in 0..20 {
        r.place(Mode::Play { fps: 60., rolling: true, route: ROUND, every_frame: true }, slot, 0);
        until("the frame it waits for", || matches!(r.at(slot), Found::Ready(_)));
    }
    let reads = s.0.reads.lock().clone();
    assert!(reads.is_sorted(), "{reads:?}");
}

#[test]
fn backwards_and_there_and_back_the_frames_that_come_next_are_read_first() {
    let first = |route: Route, head: usize| {
        let s = Pretend::new(1..=20, Duration::from_millis(15), 1);
        let r = s.open(PLENTY);
        r.place(Mode::Play { fps: 24., rolling: false, route, every_frame: false }, head, 0);
        until("four were read", || s.0.reads.lock().len() >= 4);
        s.0.reads.lock()[..4].to_vec()
    };
    assert_eq!(first(Route { end: SequenceEnd::Loop, back: true }, 1), [2, 1, 20, 19]);
    assert_eq!(first(Route { end: SequenceEnd::BackAndForth, back: false }, 18), [19, 20, 18, 17]);
}

#[test]
fn a_film_that_plays_once_reads_to_its_end_and_no_further() {
    let s = Pretend::new(1..=20, Duration::ZERO, 2);
    let r = s.open(PLENTY);
    r.place(Mode::Play { fps: 24., rolling: false, route: Route { end: SequenceEnd::Once, back: false }, every_frame: false }, 15, 0);
    until("the rest is read", || r.settled(15, 20) == 20);
    std::thread::sleep(Duration::from_millis(30));
    let mut reads = s.0.reads.lock().clone();
    reads.sort_unstable();
    assert_eq!(reads, [16, 17, 18, 19, 20]);
}

// ---- frames that go, come back and change ----

#[test]
fn deleted_frames_are_missing_wherever_the_playhead_is_and_the_rest_plays_on() {
    let s = Pretend::new(1..=30, Duration::ZERO, 4);
    let r = s.open(PLENTY);
    r.place(PLAY, 10, 0);
    until("all are ready", || r.settled(0, 30) == 30);
    // behind it, the one on the screen, ahead of it; the first and the last; several at once
    for n in [5, 11, 20, 21, 22, 1, 30] {
        s.set(n, None);
    }
    s.tell();
    until("the holes are seen", || r.line().missing == 7);
    for n in [5, 11, 20, 21, 22, 1, 30] {
        assert_eq!(fault(&r, n), Some(Fault::Missing), "{n}");
    }
    assert_eq!(r.line().len(), 30, "the film is as long as before");
    assert_eq!(grey(&r, 12), Some(12), "the others are still ready");
    // it comes back, with another picture in it
    s.set(11, Some(Ok(99)));
    s.tell();
    until("the new picture is shown", || grey(&r, 11) == Some(99));
}

#[test]
fn a_frame_written_over_shows_the_new_picture_and_never_the_old_one() {
    let s = Pretend::new(1..=10, Duration::from_millis(20), 2);
    let r = s.open(PLENTY);
    r.place(PLAY, 0, 0);
    // once while it is ready, once while it is being read
    until("read", || grey(&r, 1) == Some(1));
    s.set(1, Some(Ok(100)));
    s.tell();
    until("the new one", || grey(&r, 1) == Some(100));
    s.set(1, Some(Ok(101)));
    s.tell();
    until("it is read again", || s.reads_of(1) >= 3);
    s.set(1, Some(Ok(102)));
    s.tell();
    until("the last one", || grey(&r, 1) == Some(102));
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(grey(&r, 1), Some(102));
}

#[test]
fn a_faulty_frame_is_tried_again_the_next_time_round_and_not_before() {
    let s = Pretend::new(1..=10, Duration::ZERO, 2);
    s.set(4, Some(Err(Fault::Damaged)));
    s.set(5, Some(Err(Fault::Locked)));
    let r = s.open(PLENTY);
    r.place(PLAY, 0, 0);
    until("all are settled", || r.settled(0, 10) == 10);
    std::thread::sleep(Duration::from_millis(40));
    assert_eq!((fault(&r, 4), fault(&r, 5), s.reads_of(4)), (Some(Fault::Damaged), Some(Fault::Locked), 1));
    assert_eq!(r.faulty(), [(3, Fault::Damaged), (4, Fault::Locked)]);
    // the program lets go of it: nothing changes in the folder, and the next lap has the picture
    s.0.files.lock().get_mut(&5).unwrap().0 = Ok(5);
    r.place(PLAY, 7, 0);
    until("the next lap's frame", || grey(&r, 5) == Some(5));
    assert!(s.reads_of(4) <= 2, "the damaged one once more, not over and over");
}

#[test]
fn when_every_frame_is_faulty_it_says_so() {
    let s = Pretend::new(1..=12, Duration::ZERO, 3);
    (1..=12).for_each(|n| s.set(n, Some(Err(Fault::Damaged))));
    let r = s.open(PLENTY);
    assert!(!r.nothing_reads(), "not tried yet");
    r.place(PLAY, 0, 0);
    until("all were tried", || r.nothing_reads());
    s.set(3, Some(Ok(3)));
    s.tell();
    until("one of them is repaired", || !r.nothing_reads() && grey(&r, 3) == Some(3));
}

#[test]
fn a_folder_that_goes_away_is_told_and_plays_on_when_it_is_back() {
    let s = Pretend::new(1..=10, Duration::ZERO, 2);
    let r = s.open(PLENTY);
    r.place(PLAY, 0, 0);
    until("all are ready", || r.settled(0, 10) == 10);
    *s.0.gone.lock() = true;
    s.tell();
    until("the folder is missed", || r.folder_gone());
    assert_eq!(r.line().missing, 0, "the frames are not called missing: nobody knows");
    *s.0.gone.lock() = false;
    until("it is back without anybody telling", || !r.folder_gone());
    assert_eq!(grey(&r, 7), Some(7));
}

#[test]
fn a_reader_let_go_ends_its_threads() {
    let s = Pretend::new(1..=50, Duration::from_millis(2), 4);
    let r = s.open(PLENTY);
    r.place(PLAY, 0, 0);
    until("reading began", || s.0.reads.lock().len() > 4);
    drop(r);
    // the threads hold the source: when only this test has it, they are gone
    s.0.changed.lock().take();
    until("no thread is left", || Arc::strong_count(&s.0) == 1);
}

// ---- real files ----

struct Dir(PathBuf);

impl Dir {
    fn new(what: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("rf-sequence-{what}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }

    fn file(&self, number: u32) -> PathBuf {
        self.0.join(format!("a.{number:04}.png"))
    }

    fn open(&self) -> Reader {
        let line = Timeline::find(&self.0, "a.0001.png", &list(&self.0).unwrap()).unwrap();
        let source = Folder { dir: self.0.clone(), ext: "png".into() };
        let r = Reader::new(line, "a.0001.png".into(), Box::new(source), SHAPE, PLENTY).0;
        r.place(PLAY, 0, 0);
        r
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn png(grey: u8, side: u32) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(side, side, image::Rgba([grey, grey, grey, 255])).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

#[test]
fn real_files_vanish_break_and_are_written_piece_by_piece() {
    let dir = Dir::new("files");
    for n in 1..=12 {
        std::fs::write(dir.file(n), png(n as u8, 32)).unwrap();
    }
    let r = dir.open();
    until("all are ready", || r.settled(0, 12) == 12);
    assert_eq!(grey(&r, 12), Some(12));

    std::fs::remove_file(dir.file(3)).unwrap();
    until("deleted", || fault(&r, 3) == Some(Fault::Missing));
    std::fs::write(dir.file(3), png(77, 32)).unwrap();
    until("back, and another picture", || grey(&r, 3) == Some(77));

    // cut to nothing, then a render that is written in two halves
    std::fs::write(dir.file(5), b"").unwrap();
    until("empty", || fault(&r, 5) == Some(Fault::Unfinished));
    let whole = png(88, 32);
    std::fs::write(dir.file(5), &whole[..whole.len() / 2]).unwrap();
    r.forgive();
    until("half", || fault(&r, 5) == Some(Fault::Unfinished));
    std::fs::write(dir.file(5), &whole).unwrap();
    until("whole", || grey(&r, 5) == Some(88));

    // a frame of another size and one of another format are pictures like the others
    std::fs::write(dir.file(6), png(66, 48)).unwrap();
    until("another size", || matches!(r.at(5), Found::Ready(s) if s.size == (48, 48)));
}

#[test]
fn a_real_folder_that_is_deleted_and_made_again() {
    let dir = Dir::new("folder");
    for n in 1..=5 {
        std::fs::write(dir.file(n), png(n as u8, 16)).unwrap();
    }
    let r = dir.open();
    until("all are ready", || r.settled(0, 5) == 5);
    std::fs::remove_dir_all(&dir.0).unwrap();
    until("gone", || r.folder_gone() || r.line().files.is_empty());
    until("the folder can be made again", || std::fs::create_dir_all(&dir.0).is_ok());
    for n in 1..=5 {
        std::fs::write(dir.file(n), png(n as u8 + 10, 16)).unwrap();
    }
    until("back", || !r.folder_gone() && grey(&r, 2) == Some(12));
}

#[test]
fn a_sequence_in_a_format_that_cannot_be_read_is_not_played() {
    let dir = Dir::new("dpx");
    for n in 1..=5 {
        std::fs::write(dir.0.join(format!("plate.{n:04}.dpx")), b"SDPX").unwrap();
    }
    assert!(rf_core::frames::may_be_frame("plate.0001.dpx"));
    assert!(super::reader::find(&dir.0.join("plate.0001.dpx")).is_none());
}

#[test]
fn photos_of_a_camera_and_pictures_of_three_sizes_are_no_film() {
    let dir = Dir::new("photos");
    for n in 1..=3 {
        std::fs::write(dir.file(n), png(1, 16)).unwrap();
    }
    assert!(super::reader::find(&dir.file(2)).is_some());
    std::fs::write(dir.file(2), png(1, 20)).unwrap();
    assert!(super::reader::find(&dir.file(2)).is_some(), "one frame of another size is a mistake worth seeing");
    std::fs::write(dir.file(3), png(1, 24)).unwrap();
    assert!(super::reader::find(&dir.file(2)).is_none());
}
