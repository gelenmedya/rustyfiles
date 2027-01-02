//! The helper process of the convert window's preview: `rustyfiles.exe --convert-preview-helper` (the file manager's side, the protocol
//! and why it is a process are in `convert_preview`).
//!
//! WHAT IT CAN DO. Read the picture it is asked about (read only) and answer on stdout. It writes no file, opens no window, makes no
//! connection and logs nothing. It still looks at what it is asked: a full path of a file, not of a device or a pipe, with the extension
//! of a picture the converter takes.
//!
//! WHAT IT HOLDS. One picture, decoded: trying another quality or size does not read the file again, unless another program has written
//! it since. And what became of it last: looking at another part of that does not make it again. Its memory goes when it ends.
//!
//! HOW MUCH IT TAKES. At most half of the processors, at a priority below normal: the file manager and whatever else is open go first.

use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};

use anyhow::{Context as _, ensure};
use rf_convert::{PictureFormat, PictureOptions};
use rf_win::convert::Opened;

use crate::convert_preview::{Answer, Ask, Shown, Source, Target, read_ask, write_answer};

pub const ARG: &str = "--convert-preview-helper";

pub fn is_arg(first: Option<&str>) -> bool {
    first == Some(ARG)
}

/// Runs the helper; the exit code of the process.
pub fn run() -> i32 {
    take_little();
    // the one question that waits: a newer one takes its place
    let waiting: Arc<(Mutex<Option<Ask>>, Condvar)> = Arc::default();
    let put = waiting.clone();
    let reader = std::thread::Builder::new().name("rf-convert-preview-asks".into()).spawn(move || {
        let mut stdin = std::io::BufReader::new(std::io::stdin());
        loop {
            match read_ask(&mut stdin) {
                Ok(Some(ask)) => {
                    *put.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(ask);
                    put.1.notify_one();
                }
                // the file manager is gone (or sent what is no question): end now, also in the middle of a picture
                Ok(None) => std::process::exit(0),
                Err(_) => std::process::exit(1),
            }
        }
    });
    if reader.is_err() {
        return 1;
    }
    let mut out = std::io::stdout().lock();
    let mut held = None;
    loop {
        let ask = {
            let slot = waiting.0.lock().unwrap_or_else(|e| e.into_inner());
            waiting.1.wait_while(slot, |ask| ask.is_none()).unwrap_or_else(|e| e.into_inner()).take()
        };
        let Some(ask) = ask else { continue };
        let result = shown(&ask, &mut held).map_err(|e| format!("{e:#}"));
        if write_answer(&mut out, &Answer { id: ask.id, result }).is_err() {
            return 1;
        }
    }
}

/// The picture that was read last.
struct Held {
    source: Source,
    stamp: Option<Stamp>,
    opened: Opened,
    made: Option<Made>,
}

/// What the picture became.
struct Made {
    to: Target,
    bytes: u64,
    /// The result read back; `None` when it cannot be shown here.
    after: Option<Opened>,
}

/// When a file was written and how large it is.
type Stamp = (Option<std::time::SystemTime>, u64);

fn stamp(path: &Path) -> Option<Stamp> {
    std::fs::metadata(path).ok().map(|m| (m.modified().ok(), m.len()))
}

fn shown(ask: &Ask, held: &mut Option<Held>) -> anyhow::Result<Shown> {
    let Target::Picture { format, options } = &ask.to;
    let format = PictureFormat::of_ext(format).context("unknown picture format")?;
    let Source::Picture(path) = &ask.source;
    let path = Path::new(path);
    let now = stamp(path);
    // (a file that is gone, or cannot be asked for a moment: what was read of it still shows what the options do)
    if !held.as_ref().is_some_and(|h| h.source == ask.source && (now.is_none() || h.stamp == now) && h.opened.serves(format, options)) {
        // (the old one goes first: two large pictures at once are not needed)
        *held = None;
        ensure!(allowed(path), "not a picture that can be read");
        *held = Some(Held { source: ask.source.clone(), stamp: now, opened: Opened::open(path, format, options)?, made: None });
    }
    let Held { opened: before, made, .. } = held.as_mut().context("no picture")?;
    if made.as_ref().is_none_or(|m| m.to != ask.to) {
        *made = None;
        let bytes = before.encode(format, options)?;
        let mut after = Opened::of_bytes(&bytes).ok();
        // An icon is a square with the picture in the middle of it: only the picture is compared, not what is above and below it.
        if format == PictureFormat::Ico && let Some(after) = &mut after {
            let side = after.size().0;
            after.keep_middle(rf_convert::written_size(before.size(), format, &PictureOptions { max_side: Some(side), ..*options }));
        }
        *made = Some(Made { to: ask.to.clone(), bytes: bytes.len() as u64, after });
    }
    let Made { bytes, after, .. } = made.as_ref().context("no result")?;
    let from = before.size();
    let size = after.as_ref().map_or_else(|| rf_convert::written_size(from, format, options), Opened::size);
    let (part, (w, h)) = ask.view.cut(size);
    // the same part of the source, whose sides are longer or as long
    let along = |at: u32, len: u32, result: u32, source: u32| {
        let scale = f64::from(source) / f64::from(result);
        let at = (f64::from(at) * scale).min(f64::from(source) - 1.0);
        (at, (f64::from(len) * scale).max(1.0).min(f64::from(source) - at))
    };
    let ((x, pw), (y, ph)) = (along(part[0], part[2], size.0, from.0), along(part[1], part[3], size.1, from.1));
    let before = before.cut([x, y, pw, ph], w, h)?;
    let mut after = after.as_ref().map(|a| a.cut(part.map(f64::from), w, h)).transpose()?;
    // Windows' AVIF codec gives every picture without its see-through parts, which are in the file: they are taken from the source.
    if format == PictureFormat::Avif && let Some(after) = &mut after {
        for (a, b) in after.data.chunks_exact_mut(4).zip(before.data.chunks_exact(4)) {
            a[3] = b[3];
        }
    }
    Ok(Shown { from, size, bytes: *bytes, before, after })
}

fn allowed(path: &Path) -> bool {
    let text = path.to_string_lossy();
    path.is_absolute()
        && !text.starts_with(r"\\.\")
        && !text.starts_with(r"\\?\GLOBALROOT")
        && rf_convert::is_picture(&rf_convert::ext_of(path))
        && std::fs::metadata(path).is_ok_and(|m| m.is_file())
}

/// Below normal priority, and every second processor only. WHY the processors and not a number of threads: the decoders and encoders
/// have threads of their own (JPEG XL takes one a processor), and Windows' codecs cannot be told.
#[cfg(windows)]
fn take_little() {
    use windows::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, GetProcessAffinityMask, SetPriorityClass, SetProcessAffinityMask};
    unsafe {
        let me = GetCurrentProcess();
        let _ = SetPriorityClass(me, BELOW_NORMAL_PRIORITY_CLASS);
        let (mut own, mut system) = (0usize, 0usize);
        if GetProcessAffinityMask(me, &mut own, &mut system).is_ok() {
            let _ = SetProcessAffinityMask(me, every_second(own));
        }
    }
}

#[cfg(not(windows))]
fn take_little() {}

/// Every second processor of `mask`, at least one (0 stays 0: with more than 64 processors Windows may give no mask).
#[cfg(any(windows, test))]
fn every_second(mask: usize) -> usize {
    (0..usize::BITS).map(|i| 1usize << i).filter(|bit| mask & bit != 0).step_by(2).sum()
}

#[cfg(test)]
mod tests {
    use super::{allowed, every_second, shown};
    use crate::convert_preview::{Ask, Source, Target, View};
    use rf_convert::PictureOptions;
    use std::path::{Path, PathBuf};

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rf-convert-preview-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn ask(source: &Path, format: &str, options: PictureOptions, part: [f64; 4]) -> Ask {
        Ask { id: 1, source: Source::Picture(source.into()), to: Target::Picture { format: format.into(), options }, view: View { part, room: (50, 50) } }
    }

    #[test]
    fn the_answer_is_what_the_conversion_would_write() {
        let dir = folder("answer");
        let source = dir.join("a.png");
        // left half see-through, right half red
        image::RgbaImage::from_fn(200, 100, |x, _| image::Rgba([255, 0, 0, if x < 100 { 0 } else { 255 }])).save(&source).unwrap();
        let mut held = None;
        let black = PictureOptions { quality: 95, max_side: Some(100), background: [0; 3], ..Default::default() };
        let s = shown(&ask(&source, "jpg", black, [0.0, 0.0, 1.0, 1.0]), &mut held).unwrap();
        assert_eq!((s.from, s.size), ((200, 100), (100, 50)));
        let file = rf_win::convert::picture(&source, rf_convert::PictureFormat::Jpeg, &black).unwrap();
        assert_eq!(s.bytes, std::fs::metadata(&file).unwrap().len());
        let after = s.after.unwrap();
        assert_eq!([(s.before.width, s.before.height), (after.width, after.height)], [(50, 25); 2]);
        let at = |p: &rf_win::thumbs::Bgra, x: u32| p.data[((12 * p.width + x) * 4) as usize..][..4].to_vec();
        assert_eq!(at(&s.before, 5)[3], 0, "see-through before");
        assert!(at(&after, 5).iter().zip([0u8, 0, 0, 255]).all(|(a, b)| a.abs_diff(b) < 10), "black after: {:?}", at(&after, 5));
        assert!(at(&after, 45)[2] > 240, "red, in BGRA");
        // one to one, the right half: the picture is not read again
        std::fs::remove_file(&source).unwrap();
        let s = shown(&ask(&source, "webp", black, [0.5, 0.0, 0.5, 1.0]), &mut held).unwrap();
        assert_eq!((s.before.width, s.before.height), (50, 50));
        assert!(s.before.data.chunks_exact(4).skip(10).step_by(50).all(|p| p == [0, 0, 255, 255]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_icon_is_compared_without_the_empty_part_of_its_square() {
        let dir = folder("icon");
        let source = dir.join("wide.png");
        image::RgbaImage::from_pixel(200, 100, image::Rgba([255, 0, 0, 255])).save(&source).unwrap();
        let small = PictureOptions { max_side: Some(64), ..Default::default() };
        let s = shown(&ask(&source, "ico", small, [0.0, 0.0, 1.0, 1.0]), &mut None).unwrap();
        assert_eq!(s.size, (64, 32));
        assert!(s.after.unwrap().data.chunks_exact(4).all(|p| p[3] == 255), "no see-through margin");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_picture_that_was_written_again_is_read_again() {
        let dir = folder("again");
        let source = dir.join("a.png");
        let write = |w: u32, h: u32| image::RgbaImage::from_pixel(w, h, image::Rgba([9, 9, 9, 255])).save(&source).unwrap();
        let mut held = None;
        let mut from = || shown(&ask(&source, "jpg", PictureOptions::default(), [0.0, 0.0, 1.0, 1.0]), &mut held).unwrap().from;
        write(20, 10);
        assert_eq!(from(), (20, 10));
        write(300, 400);
        assert_eq!(from(), (300, 400));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_that_is_no_picture_is_an_error() {
        let dir = folder("bad");
        let broken = dir.join("broken.png");
        std::fs::write(&broken, b"this is no picture").unwrap();
        let whole = [0.0, 0.0, 1.0, 1.0];
        assert!(shown(&ask(&broken, "jpg", PictureOptions::default(), whole), &mut None).is_err());
        assert!(shown(&ask(&broken, "exe", PictureOptions::default(), whole), &mut None).is_err());
        assert!(allowed(&broken) && !allowed(&dir) && !allowed(&dir.join("missing.png")) && !allowed(Path::new("broken.png")));
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        assert!(!allowed(&dir.join("a.txt")) && !allowed(Path::new(r"\\.\pipe\x.png")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn at_most_half_of_the_processors_are_used() {
        assert_eq!(every_second(0b1111_1111), 0b0101_0101);
        assert_eq!(every_second(0b1011_0000), 0b1001_0000);
        assert_eq!([every_second(1), every_second(0), every_second(usize::MAX).count_ones() as usize], [1, 0, usize::BITS as usize / 2]);
    }
}
