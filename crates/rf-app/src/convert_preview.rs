//! The convert window's preview: what the chosen options make of one picture, worked out in a helper process of its own. This file is
//! the side of the file manager and the protocol; the work is in `convert_preview_helper`.
//!
//! THREE THINGS make a question ([`Ask`]): the source that is looked at, what it is to become, and the part of it that is on the
//! screen. The answer ([`Shown`]) is the size of the file and the two pictures, before and after. The window needs to know no more, so
//! another family (video) brings a source and a target of its own and the window's layout stays.
//!
//! WHY A PROCESS. The release profile aborts on a panic, and a damaged file must end the preview, not the file manager. It also keeps
//! the memory of a large decoded picture out of the file manager and gives it back when the window closes.
//!
//! WHAT IS SHOWN IS WHAT IS WRITTEN. The helper encodes with the converter's own code (`rf_win::convert::Opened`), into memory, and reads
//! the bytes back. No file is written.
//!
//! PROTOCOL (the child's stdin and stdout, which no other process can reach): each message is `RFC1`, the length of a JSON text as u32
//! (little endian) and that text; after an answer's text come the pixels of its pictures, BGRA, before and then after. Anything that
//! does not fit is an error on the reading side, never a panic.
//!
//! ONLY THE NEWEST QUESTION COUNTS. A slider asks many times a second: nothing is sent until it has been still for [`QUIET`], the helper
//! keeps one question waiting at most, and an answer to an older question is known by its number.
//!
//! LIFETIME. The helper is started by the first question and ended when the [`Preview`] is dropped (its window closed). When this
//! process is gone its stdin ends, and with it the helper, also in the middle of a picture; on Windows a job object ends it too.

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender};
use rf_convert::PictureOptions;
use rf_win::thumbs::Bgra;
use serde::{Deserialize, Serialize};

/// How long the options have to be left alone before they are tried.
const QUIET: Duration = Duration::from_millis(150);
/// How long the newest question waits for the helper to finish an older one. Then the helper is ended and the question goes to a new one:
/// a slow encoder cannot be interrupted, and reading the picture again costs less than waiting it out. A question that no other waits
/// behind takes as long as it takes.
const PATIENCE: Duration = Duration::from_secs(10);
const MAGIC: &[u8; 4] = b"RFC1";
/// The longest text: a path of 32767 units, each up to six characters as a number in JSON, and the rest.
const MAX_TEXT: usize = 256 * 1024;
/// The largest side of a picture for the screen.
pub const MAX_SIDE: u32 = 4096;

/// What is looked at.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Source {
    /// The full path of a picture. (Not a `PathBuf`: that one cannot be written when the name is not valid Unicode.)
    Picture(OsString),
}

/// What it is to become.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Target {
    /// The format by its extension.
    Picture { format: String, options: PictureOptions },
}

/// The part of the result that is on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct View {
    /// Left, top, width and height, as shares (0 to 1) of the result's sides: its size is known only when it is made.
    pub part: [f64; 4],
    /// The room for it in the screen's pixels. A larger part is made smaller to fit; a smaller one is not made larger.
    pub room: (u32, u32),
}

impl View {
    /// The part in pixels of a result of this size, and the size it is shown at.
    pub fn cut(&self, (w, h): (u32, u32)) -> ([u32; 4], (u32, u32)) {
        // (what is no number becomes 0)
        let along = |start: f64, len: f64, side: u32| {
            let at = ((start * f64::from(side)).round() as u32).min(side.saturating_sub(1));
            (at, ((len * f64::from(side)).round() as u32).clamp(1, (side - at).max(1)))
        };
        let [x, y, pw, ph] = self.part;
        let ((x, pw), (y, ph)) = (along(x, pw, w), along(y, ph, h));
        let room = |r: u32| f64::from(r.clamp(1, MAX_SIDE));
        let scale = (room(self.room.0) / f64::from(pw)).min(room(self.room.1) / f64::from(ph)).min(1.0);
        let shown = |side: u32| ((f64::from(side) * scale).round() as u32).clamp(1, MAX_SIDE);
        ([x, y, pw, ph], (shown(pw), shown(ph)))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ask {
    pub id: u64,
    pub source: Source,
    pub to: Target,
    pub view: View,
}

/// The answer to an [`Ask`].
pub struct Shown {
    /// The size of the source, and of the result.
    pub from: (u32, u32),
    pub size: (u32, u32),
    /// How large the file will be.
    pub bytes: u64,
    /// The same part of both, equally large.
    pub before: Bgra,
    /// `None` when this PC cannot show the format (AVIF and JPEG XL need a codec from the Microsoft Store): the file is made all the same.
    pub after: Option<Bgra>,
}

pub struct Answer {
    pub id: u64,
    pub result: Result<Shown, String>,
}

/// An answer's text.
#[derive(Serialize, Deserialize)]
struct Head {
    id: u64,
    result: Result<Sizes, String>,
}

#[derive(Serialize, Deserialize)]
struct Sizes {
    from: (u32, u32),
    size: (u32, u32),
    bytes: u64,
    before: (u32, u32),
    after: Option<(u32, u32)>,
}

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.to_string())
}

fn write_text(w: &mut impl Write, text: &impl Serialize) -> io::Result<()> {
    let text = serde_json::to_vec(text)?;
    if text.len() > MAX_TEXT {
        return Err(bad("text length"));
    }
    let mut message = MAGIC.to_vec();
    message.extend((text.len() as u32).to_le_bytes());
    message.extend(text);
    w.write_all(&message)
}

/// `Ok(None)` when the input ended before a message began.
fn read_text<T: for<'a> Deserialize<'a>>(r: &mut impl Read) -> io::Result<Option<T>> {
    let mut start = [0u8; 8];
    let mut got = 0;
    while got < start.len() {
        match r.read(&mut start[got..]) {
            Ok(0) if got == 0 => return Ok(None),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    let len = u32::from_le_bytes([start[4], start[5], start[6], start[7]]) as usize;
    if &start[..4] != MAGIC || len > MAX_TEXT {
        return Err(bad("message start"));
    }
    let mut text = vec![0u8; len];
    r.read_exact(&mut text)?;
    Ok(Some(serde_json::from_slice(&text)?))
}

pub fn write_ask(w: &mut impl Write, ask: &Ask) -> io::Result<()> {
    write_text(w, ask)?;
    w.flush()
}

pub fn read_ask(r: &mut impl Read) -> io::Result<Option<Ask>> {
    read_text(r)
}

pub fn write_answer(w: &mut impl Write, answer: &Answer) -> io::Result<()> {
    let size = |p: &Bgra| (p.width, p.height);
    let result = match &answer.result {
        Ok(s) => Ok(Sizes { from: s.from, size: s.size, bytes: s.bytes, before: size(&s.before), after: s.after.as_ref().map(size) }),
        // (a text of any length may come from a decoder)
        Err(why) => Err(why.chars().take(1000).collect()),
    };
    write_text(w, &Head { id: answer.id, result })?;
    if let Ok(s) = &answer.result {
        for p in std::iter::once(&s.before).chain(&s.after) {
            if p.data.len() != pixels(size(p))? {
                return Err(bad("picture"));
            }
            w.write_all(&p.data)?;
        }
    }
    w.flush()
}

pub fn read_answer(r: &mut impl Read) -> io::Result<Option<Answer>> {
    let Some(head) = read_text::<Head>(r)? else { return Ok(None) };
    let mut picture = |(width, height): (u32, u32)| {
        let mut data = vec![0u8; pixels((width, height))?];
        r.read_exact(&mut data)?;
        Ok::<_, io::Error>(Bgra { width, height, data })
    };
    let result = match head.result {
        Ok(s) => {
            let before = picture(s.before)?;
            Ok(Shown { from: s.from, size: s.size, bytes: s.bytes, before, after: s.after.map(&mut picture).transpose()? })
        }
        Err(why) => Err(why),
    };
    Ok(Some(Answer { id: head.id, result }))
}

/// The bytes of a picture for the screen, or an error for a size that is none.
fn pixels((w, h): (u32, u32)) -> io::Result<usize> {
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE { Err(bad("picture size")) } else { Ok(w as usize * h as usize * 4) }
}

/// The preview of one window. Dropping it ends the helper.
pub struct Preview {
    asks: Sender<Ask>,
    last: u64,
}

impl Preview {
    /// The answers come out of the receiver. Nothing here waits: the helper is started and written to on a thread of this preview's own.
    pub fn new() -> (Preview, UnboundedReceiver<Answer>) {
        let (asks, waiting) = std::sync::mpsc::channel();
        let (answers, out) = futures::channel::mpsc::unbounded();
        let started = std::thread::Builder::new().name("rf-convert-preview".into()).spawn(move || serve(&waiting, &answers, PATIENCE, spawn_helper));
        if let Err(e) = started {
            log::warn!("convert preview: no thread: {e}");
        }
        (Preview { asks, last: 0 }, out)
    }

    /// Asks for a picture; every question before it no longer counts.
    pub fn ask(&mut self, source: Source, to: Target, view: View) {
        self.last += 1;
        let _ = self.asks.send(Ask { id: self.last, source, to, view });
    }

    /// Whether this is the answer to the newest question.
    pub fn is_newest(&self, answer: &Answer) -> bool {
        answer.id == self.last
    }
}

/// A running helper.
struct Helper {
    input: Box<dyn Write + Send>,
    /// Ends it, at once.
    end: Box<dyn FnMut() + Send>,
    /// The number of the last question sent to it, and of the last it answered (or that was given up).
    asked: Arc<AtomicU64>,
    answered: Arc<AtomicU64>,
    /// When it began what it is working on: it was asked while it had nothing to do, or it answered the question before.
    began: Arc<Mutex<Instant>>,
    /// What `answered` was when a question was sent to it while it worked on an older one: until that changes, the question waits.
    behind: Option<u64>,
    /// Nothing reads its answers any more.
    gone: Arc<AtomicBool>,
}

impl Drop for Helper {
    fn drop(&mut self) {
        (self.end)();
    }
}

impl Helper {
    /// `output` is read by a thread that ends with it.
    fn new(input: Box<dyn Write + Send>, output: Box<dyn Read + Send>, end: Box<dyn FnMut() + Send>, answers: UnboundedSender<Answer>) -> io::Result<Helper> {
        let (asked, answered) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let (began, gone) = (Arc::new(Mutex::new(Instant::now())), Arc::new(AtomicBool::new(false)));
        let helper = Helper { input, end, asked: asked.clone(), answered: answered.clone(), began: began.clone(), behind: None, gone: gone.clone() };
        std::thread::Builder::new().name("rf-convert-preview-in".into()).spawn(move || {
            let mut output = io::BufReader::new(output);
            loop {
                match read_answer(&mut output) {
                    Ok(Some(answer)) => {
                        *began.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
                        answered.fetch_max(answer.id, Ordering::SeqCst);
                        if answers.unbounded_send(answer).is_err() {
                            return;
                        }
                    }
                    // it is gone: what it was asked last is not answered any more, unless it was given up for a newer question
                    end => {
                        // (before `asked` is read, see `ask`)
                        gone.store(true, Ordering::SeqCst);
                        let id = asked.load(Ordering::SeqCst);
                        if answered.fetch_max(id, Ordering::SeqCst) < id {
                            let why = end.err().map_or_else(|| "the preview's helper ended".to_string(), |e| e.to_string());
                            let _ = answers.unbounded_send(Answer { id, result: Err(why) });
                        }
                        return;
                    }
                }
            }
        })?;
        Ok(helper)
    }

    fn ask(&mut self, ask: &Ask) -> io::Result<()> {
        self.behind = self.is_busy().then(|| self.answered.load(Ordering::SeqCst));
        if self.behind.is_none() {
            *self.began.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        }
        self.asked.store(ask.id, Ordering::SeqCst);
        // (a pipe can take a question although its reader has just ended. Either that is seen here, or the thread that reads the answers
        // sees the number of this question.)
        let sent = write_ask(&mut self.input, ask).and_then(|()| if self.gone.load(Ordering::SeqCst) { Err(io::ErrorKind::BrokenPipe.into()) } else { Ok(()) });
        // Both can see it. The one that raises `answered` to this question reports it, or it would be answered twice: when that thread
        // was first, its error is on the way and the question is done.
        match sent {
            Err(e) if self.answered.fetch_max(ask.id, Ordering::SeqCst) < ask.id => Err(e),
            _ => Ok(()),
        }
    }

    fn is_busy(&self) -> bool {
        self.answered.load(Ordering::SeqCst) < self.asked.load(Ordering::SeqCst)
    }

    /// How long it has been at what it is working on.
    fn worked(&self) -> Duration {
        self.began.lock().unwrap_or_else(|e| e.into_inner()).elapsed()
    }

    /// How much longer the newest question may wait for it; `None` when none waits behind an older one.
    fn left(&self, patience: Duration) -> Option<Duration> {
        (self.is_busy() && self.behind == Some(self.answered.load(Ordering::SeqCst))).then(|| patience.saturating_sub(self.worked()))
    }

    /// Ends it without a word about what it was asked: a newer question goes to another.
    fn give_up(self) {
        self.answered.store(u64::MAX, Ordering::SeqCst);
    }
}

/// Sends the questions to a helper until the window is closed.
fn serve(asks: &Receiver<Ask>, answers: &UnboundedSender<Answer>, patience: Duration, start: impl Fn(UnboundedSender<Answer>) -> io::Result<Helper>) {
    let mut helper: Option<Helper> = None;
    // the newest question that was sent
    let mut last: Option<Ask> = None;
    loop {
        let next = match helper.as_ref().and_then(|h| h.left(patience)) {
            Some(left) => asks.recv_timeout(left),
            None => asks.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let ask = match (next, last.take()) {
            (Ok(mut ask), _) => {
                // (the first one goes at once: the window has just opened)
                while helper.is_some() {
                    match asks.recv_timeout(QUIET) {
                        Ok(newer) => ask = newer,
                        Err(RecvTimeoutError::Timeout) => break,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
                ask
            }
            // it has waited long enough, unless its turn has just come
            (Err(RecvTimeoutError::Timeout), Some(waiting)) => {
                if helper.as_ref().and_then(|h| h.left(patience)) != Some(Duration::ZERO) {
                    last = Some(waiting);
                    continue;
                }
                waiting
            }
            _ => return,
        };
        if let Some(stuck) = helper.take_if(|h| h.is_busy() && h.worked() >= patience) {
            stuck.give_up();
        }
        // a helper that ended (a damaged file) shows it when it is written to: then a new one is asked
        let sent = helper.as_mut().is_some_and(|h| h.ask(&ask).is_ok());
        if !sent {
            if let Some(gone) = helper.take() {
                gone.give_up();
            }
            let started = start(answers.clone()).and_then(|mut h| {
                h.ask(&ask)?;
                Ok(h)
            });
            match started {
                Ok(h) => helper = Some(h),
                Err(e) => {
                    log::warn!("convert preview: the helper could not be asked: {e}");
                    let _ = answers.unbounded_send(Answer { id: ask.id, result: Err(e.to_string()) });
                }
            }
        }
        last = Some(ask);
    }
}

/// Starts `rustyfiles.exe --convert-preview-helper` with its input and output piped to us.
fn spawn_helper(answers: UnboundedSender<Answer>) -> io::Result<Helper> {
    use std::process::{Command, Stdio};
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg(crate::convert_preview_helper::ARG).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
    let mut child = cmd.spawn()?;
    // (kept with the child: Windows ends it when this handle is closed, also by a crash of this process)
    #[cfg(windows)]
    let job = rf_win::helper::private_job(&child).ok();
    let pipes = child.stdin.take().zip(child.stdout.take());
    let mut end = move || {
        #[cfg(windows)]
        let _ = &job;
        let _ = child.kill();
        let _ = child.wait();
    };
    let Some((input, output)) = pipes else {
        end();
        return Err(io::Error::other("no pipes"));
    };
    Helper::new(Box::new(input), Box::new(output), Box::new(end), answers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt as _;

    fn ask(id: u64) -> Ask {
        let options = PictureOptions { quality: 82, max_side: Some(1600), ..Default::default() };
        Ask { id, source: Source::Picture("C:\\a.png".into()), to: Target::Picture { format: "jpg".into(), options }, view: View { part: [0.0, 0.0, 1.0, 1.0], room: (100, 100) } }
    }

    fn picture(width: u32, height: u32, v: u8) -> Bgra {
        Bgra { width, height, data: vec![v; (width * height * 4) as usize] }
    }

    #[test]
    fn a_question_and_an_answer_come_through_the_pipe() {
        let mut pipe = Vec::new();
        write_ask(&mut pipe, &ask(1)).unwrap();
        write_ask(&mut pipe, &ask(2)).unwrap();
        let mut r = pipe.as_slice();
        assert_eq!([read_ask(&mut r).unwrap(), read_ask(&mut r).unwrap(), read_ask(&mut r).unwrap()], [Some(ask(1)), Some(ask(2)), None]);
        // a name that is not valid Unicode
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            let odd = Ask { source: Source::Picture(OsString::from_wide(&[0x43, 0x3a, 0x5c, 0xd800, 0x61])), ..ask(3) };
            let mut pipe = Vec::new();
            write_ask(&mut pipe, &odd).unwrap();
            assert_eq!(read_ask(&mut pipe.as_slice()).unwrap(), Some(odd));
        }

        let shown = Shown { from: (8, 6), size: (4, 3), bytes: 1234, before: picture(4, 3, 1), after: Some(picture(4, 3, 2)) };
        let mut pipe = Vec::new();
        write_answer(&mut pipe, &Answer { id: 7, result: Ok(shown) }).unwrap();
        write_answer(&mut pipe, &Answer { id: 8, result: Err("no".into()) }).unwrap();
        let mut r = pipe.as_slice();
        let a = read_answer(&mut r).unwrap().unwrap();
        let s = a.result.ok().unwrap();
        assert_eq!((a.id, s.from, s.size, s.bytes), (7, (8, 6), (4, 3), 1234));
        assert!(s.before.data == [1; 48] && s.after.unwrap().data == [2; 48]);
        assert_eq!(read_answer(&mut r).unwrap().map(|a| (a.id, a.result.err())), Some((8, Some("no".into()))));
        assert!(read_answer(&mut r).unwrap().is_none());
    }

    #[test]
    fn what_does_not_fit_is_an_error() {
        assert!(read_ask(&mut &b"RFC"[..]).is_err(), "cut");
        assert!(read_ask(&mut &b"XXXX\x02\0\0\0{}"[..]).is_err());
        assert!(read_ask(&mut &b"RFC1\x02\0\0\0{}"[..]).is_err(), "not a question");
        assert!(read_ask(&mut &b"RFC1\xff\xff\xff\xff"[..]).is_err(), "too long");
        for size in [(0, 5), (MAX_SIDE + 1, 1), (u32::MAX, u32::MAX), (2, 2)] {
            let mut pipe = Vec::new();
            write_text(&mut pipe, &Head { id: 1, result: Ok(Sizes { from: (1, 1), size: (1, 1), bytes: 1, before: size, after: None }) }).unwrap();
            assert!(read_answer(&mut pipe.as_slice()).is_err(), "{size:?}: no such size, or no pixels");
        }
        let wrong = Shown { from: (1, 1), size: (1, 1), bytes: 1, before: Bgra { width: 2, height: 2, data: vec![0; 3] }, after: None };
        assert!(write_answer(&mut Vec::new(), &Answer { id: 1, result: Ok(wrong) }).is_err());
    }

    #[test]
    fn the_part_on_the_screen_is_inside_the_picture() {
        let cut = |part, room, size| View { part, room }.cut(size);
        assert_eq!(cut([0.0, 0.0, 1.0, 1.0], (960, 960), (3840, 2160)), ([0, 0, 3840, 2160], (960, 540)), "fitted");
        assert_eq!(cut([0.5, 0.5, 0.25, 0.25], (960, 540), (3840, 2160)), ([1920, 1080, 960, 540], (960, 540)), "one to one");
        assert_eq!(cut([0.0, 0.0, 1.0, 1.0], (960, 960), (64, 48)), ([0, 0, 64, 48], (64, 48)), "not made larger");
        assert_eq!(cut([0.9, 0.0, 0.5, 1.0], (99, 99), (10, 10)).0, [9, 0, 1, 10]);
        for odd in [f64::NAN, f64::INFINITY, -1.0, 0.0, 1e300] {
            for size in [(1, 1), (10, 3)] {
                let ([x, y, w, h], (sw, sh)) = cut([odd; 4], (0, u32::MAX), size);
                assert!(w > 0 && h > 0 && x + w <= size.0 && y + h <= size.1 && sw > 0 && sh > 0, "{odd} {size:?}");
            }
        }
    }

    /// A helper made of a thread: it answers a question with its number as the file's size, and ends at the numbers `dies`. The numbers
    /// `slow` take it that many milliseconds.
    fn fake(dies: &'static [u64], slow: &'static [(u64, u64)], starts: Arc<AtomicU64>) -> impl Fn(UnboundedSender<Answer>) -> io::Result<Helper> {
        move |answers| {
            starts.fetch_add(1, Ordering::SeqCst);
            let ((mut their_in, our_out), (our_in, mut their_out)) = (io::pipe()?, io::pipe()?);
            std::thread::spawn(move || {
                while let Ok(Some(ask)) = read_ask(&mut their_in) {
                    if dies.contains(&ask.id) {
                        return;
                    }
                    if let Some((_, time)) = slow.iter().find(|(id, _)| *id == ask.id) {
                        std::thread::sleep(Duration::from_millis(*time));
                    }
                    let shown = Shown { from: (1, 1), size: (1, 1), bytes: ask.id, before: picture(1, 1, 0), after: None };
                    if write_answer(&mut their_out, &Answer { id: ask.id, result: Ok(shown) }).is_err() {
                        return;
                    }
                }
            });
            Helper::new(Box::new(our_out), Box::new(our_in), Box::new(|| {}), answers)
        }
    }

    #[test]
    fn many_questions_at_once_are_not_all_worked_on() {
        let starts = Arc::new(AtomicU64::new(0));
        let (tx, rx) = std::sync::mpsc::channel();
        let (answers, mut out) = futures::channel::mpsc::unbounded();
        for id in 1..=50 {
            tx.send(ask(id)).unwrap();
        }
        let start = fake(&[], &[], starts.clone());
        let work = std::thread::spawn(move || serve(&rx, &answers, PATIENCE, start));
        // the first at once, then the newest when no other has come for a moment
        let ids = futures::executor::block_on(async { [out.next().await.unwrap().id, out.next().await.unwrap().id] });
        assert_eq!(ids, [1, 50]);
        drop(tx);
        work.join().unwrap();
        assert!(futures::executor::block_on(out.next()).is_none());
        assert_eq!(starts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_helper_that_ends_is_reported_and_the_next_question_gets_a_new_one() {
        let starts = Arc::new(AtomicU64::new(0));
        let (tx, rx) = std::sync::mpsc::channel();
        let (answers, mut out) = futures::channel::mpsc::unbounded();
        let start = fake(&[2], &[], starts.clone());
        let work = std::thread::spawn(move || serve(&rx, &answers, PATIENCE, start));
        let mut next = |id| {
            tx.send(ask(id)).unwrap();
            let a = futures::executor::block_on(out.next()).unwrap();
            (a.id, a.result.map(|s| s.bytes).ok())
        };
        assert_eq!(next(1), (1, Some(1)));
        assert_eq!(next(2), (2, None), "it ended on this one");
        assert_eq!(next(3), (3, Some(3)));
        // (2 may have been asked once more, in a new helper: when the first was seen to be gone before its end was reported)
        assert!((2..=3).contains(&starts.load(Ordering::SeqCst)));
        drop(tx);
        work.join().unwrap();
        assert!(futures::executor::block_on(out.next()).is_none(), "nothing is said twice");
    }

    /// A helper that ends with the first question, and whose end is reported before the question's sender looks: both its pipes in one.
    struct Ends {
        end: Sender<()>,
        reported: Receiver<()>,
    }

    impl Write for Ends {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            let _ = self.end.send(());
            let _ = self.reported.recv();
            Ok(())
        }
    }

    /// What it answers: nothing, until it is told to end. It is dropped with the thread that reads it.
    struct Silent {
        end: Receiver<()>,
        _reported: Sender<()>,
    }

    impl Read for Silent {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            let _ = self.end.recv();
            Ok(0)
        }
    }

    fn silent() -> (Ends, Silent) {
        let ((end, ended), (reported, seen)) = (std::sync::mpsc::channel(), std::sync::mpsc::channel());
        (Ends { end, reported: seen }, Silent { end: ended, _reported: reported })
    }

    #[test]
    fn a_question_whose_helper_ends_is_answered_once() {
        // the end is reported before `ask` looks: it has nothing to add, and no other helper gets the question
        let starts = AtomicU64::new(0);
        let (tx, rx) = std::sync::mpsc::channel();
        let (answers, out) = futures::channel::mpsc::unbounded();
        tx.send(ask(1)).unwrap();
        drop(tx);
        serve(&rx, &answers, PATIENCE, |answers| {
            starts.fetch_add(1, Ordering::SeqCst);
            let (input, output) = silent();
            Helper::new(Box::new(input), Box::new(output), Box::new(|| {}), answers)
        });
        drop(answers);
        let said: Vec<(u64, bool)> = futures::executor::block_on(out.map(|a| (a.id, a.result.is_ok())).collect());
        assert_eq!(said, [(1, false)]);
        assert_eq!(starts.load(Ordering::SeqCst), 1);

        // it cannot be written to and ends after that: `ask` says so, and the thread that reads says nothing
        let (answers, mut out) = futures::channel::mpsc::unbounded();
        let (Ends { end, .. }, output) = silent();
        let mut h = Helper::new(Box::new(io::Cursor::new([0u8; 0])), Box::new(output), Box::new(|| {}), answers).unwrap();
        assert!(h.ask(&ask(1)).is_err());
        end.send(()).unwrap();
        assert!(futures::executor::block_on(out.next()).is_none());
    }

    #[test]
    fn a_question_does_not_wait_forever_behind_an_older_one() {
        // the first question would take a minute, and nothing more is asked after the second
        let starts = Arc::new(AtomicU64::new(0));
        let (tx, rx) = std::sync::mpsc::channel();
        let (answers, mut out) = futures::channel::mpsc::unbounded();
        let start = fake(&[], &[(1, 60_000)], starts.clone());
        let work = std::thread::spawn(move || serve(&rx, &answers, Duration::from_millis(500), start));
        tx.send(ask(1)).unwrap();
        tx.send(ask(2)).unwrap();
        assert_eq!(futures::executor::block_on(out.next()).map(|a| (a.id, a.result.is_ok())), Some((2, true)));
        assert_eq!(starts.load(Ordering::SeqCst), 2, "a new helper got it");
        drop(tx);
        work.join().unwrap();
    }

    #[test]
    fn a_question_that_none_waits_behind_takes_its_time() {
        let starts = Arc::new(AtomicU64::new(0));
        let (tx, rx) = std::sync::mpsc::channel();
        let (answers, mut out) = futures::channel::mpsc::unbounded();
        let start = fake(&[], &[(1, 400)], starts.clone());
        let work = std::thread::spawn(move || serve(&rx, &answers, Duration::from_millis(50), start));
        tx.send(ask(1)).unwrap();
        assert_eq!(futures::executor::block_on(out.next()).map(|a| (a.id, a.result.is_ok())), Some((1, true)));
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        drop(tx);
        work.join().unwrap();
    }

    #[test]
    fn a_question_written_to_a_helper_that_is_gone_is_not_lost() {
        // its answers have ended, but its pipe still takes the question
        let (their_in, our_out) = io::pipe().unwrap();
        let (answers, mut out) = futures::channel::mpsc::unbounded();
        let mut h = Helper::new(Box::new(our_out), Box::new(io::empty()), Box::new(|| {}), answers).unwrap();
        while !h.gone.load(Ordering::SeqCst) {
            std::thread::yield_now();
        }
        // either another one is asked, or the reading thread saw the number of the question and says that it ended: never both, or none
        let sent = h.ask(&ask(1)).is_ok();
        h.give_up();
        drop(their_in);
        assert_eq!(futures::executor::block_on(out.next()).map(|a| (a.id, a.result.is_ok())), sent.then_some((1, false)));
    }
}
