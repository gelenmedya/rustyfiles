//! Image sequences for the preview pane: which files belong to the one selected, and one frame's picture.

use std::collections::HashSet;
use std::ffi::{CStr, c_char};
use std::os::macos::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Condvar, Mutex};

use rf_core::frames;
use rf_frames::look::frame;

/// A film made of the numbered pictures of a folder. The numbers that are missing have their place in it.
#[derive(uniffi::Record)]
pub struct FrameSequence {
    /// The files' paths; empty: the frame is missing.
    pub paths: Vec<String>,
    /// The frames' numbers as they stand in the names.
    pub numbers: Vec<String>,
    /// Where the file asked for is.
    pub at: u32,
    /// How many frames are worth reading at once.
    pub at_once: u32,
}

/// Fewer files than this are the pictures they are, as in the Windows app.
const FEWEST: usize = 3;

/// The sequence `path` is a frame of. Lists its folder: call it off the main thread.
#[uniffi::export]
pub fn sequence_of(path: String) -> Option<FrameSequence> {
    let path = Path::new(&path);
    let (dir, name) = (path.parent()?, path.file_name()?.to_str()?);
    if !frames::may_be_frame(name) {
        return None;
    }
    let names: Vec<String> = std::fs::read_dir(dir).ok()?.flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
    let set = frames::set_of(name, names.iter().map(String::as_str))?;
    if set.frames.len() < FEWEST || !frame::playable(&set.ext) || photos(set.frames.iter().map(|f| dir.join(&names[f.index]))) {
        return None;
    }
    // (two shots far apart under one name: a hole longer than the film itself is left out)
    let holes = set.missing() <= set.frames.len() as u64;
    let (mut paths, mut numbers, mut at, mut last) = (Vec::new(), Vec::new(), 0, None::<i64>);
    for f in &set.frames {
        if let Some(last) = last.filter(|_| holes) {
            let mut n = last + set.step;
            while n < f.number {
                paths.push(String::new());
                numbers.push(set.number_text(n));
                n += set.step;
            }
        }
        if names[f.index] == name {
            at = paths.len() as u32;
        }
        paths.push(dir.join(&names[f.index]).to_str()?.to_owned());
        numbers.push(set.number_text(f.number));
        last = Some(f.number);
    }
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    Some(FrameSequence { paths, numbers, at, at_once: frame::at_once(&set.ext, cores) as u32 })
}

/// Numbered photos of a camera, by what is in them: at most three files are opened, and only their headers are read (as in the Windows
/// app: rf-app's `sequence::reader`).
fn photos(files: impl ExactSizeIterator<Item = std::path::PathBuf>) -> bool {
    let n = files.len();
    let mut sizes = HashSet::new();
    for file in files.enumerate().filter_map(|(i, f)| [0, n / 2, n - 1].contains(&i).then_some(f)) {
        if in_the_cloud(&file) {
            continue;
        }
        let Some(facts) = frame::facts(&file) else { continue };
        if facts.camera {
            return true;
        }
        sizes.insert(facts.size);
    }
    // (one frame of another size is a mistake worth seeing; three sizes in three files are three pictures)
    sizes.len() == 3
}

/// Only in the cloud (or gone): not downloaded for this.
fn in_the_cloud(path: &Path) -> bool {
    const DATALESS: u32 = 0x4000_0000;
    std::fs::symlink_metadata(path).map_or(true, |m| m.st_flags() & DATALESS != 0)
}

/// The memory that the frames being read take, of all windows together. A frame that alone needs more is not shown.
static WORK: Budget = Budget::new(512 << 20);

struct Budget {
    most: u64,
    used: Mutex<u64>,
    freed: Condvar,
}

/// A part of a [`Budget`], given back when it is dropped.
struct Share<'a> {
    of: &'a Budget,
    bytes: u64,
}

impl Budget {
    const fn new(most: u64) -> Budget {
        Budget { most, used: Mutex::new(0), freed: Condvar::new() }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, u64> {
        self.used.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Waits until there is room; `None` where there never is. Whoever waits here holds no share, so nobody waits for ever.
    fn take(&self, bytes: u64) -> Option<Share<'_>> {
        if bytes > self.most {
            return None;
        }
        let mut used = self.freed.wait_while(self.lock(), |used| *used + bytes > self.most).unwrap_or_else(|e| e.into_inner());
        *used += bytes;
        Some(Share { of: self, bytes })
    }
}

impl Share<'_> {
    /// Makes it another size without waiting; false: there is no room for that now.
    fn resize(&mut self, bytes: u64) -> bool {
        let mut used = self.of.lock();
        let others = *used - self.bytes;
        if others + bytes > self.of.most {
            return false;
        }
        *used = others + bytes;
        self.bytes = bytes;
        self.of.freed.notify_all();
        true
    }
}

impl Drop for Share<'_> {
    fn drop(&mut self) {
        *self.of.lock() -= self.bytes;
        self.of.freed.notify_all();
    }
}

/// The frame at `path`, within `budget`: what a file needs is known only once it is read, so room for the file is taken first.
fn read(path: &Path, side: u32, budget: &Budget) -> Option<frame::Picture> {
    let mut room = std::fs::metadata(path).ok()?.len();
    for _ in 0..3 {
        let mut share = budget.take(room)?;
        let opened = frame::open(path, None).ok()?;
        let cost = opened.cost(side);
        if share.resize(cost) {
            return opened.picture(side, &AtomicBool::new(false)).ok();
        }
        // given back, the file too, and read again when there is room for all of it
        room = cost;
    }
    None
}

/// Reads the frame at `path`, its longer side at most `side`, into `out` (`cap` bytes) as BGRA rows with the alpha multiplied in.
/// Returns width << 32 | height, or 0 for a frame that cannot be shown. Waits while other frames take all the memory there is for it.
///
/// Not through UniFFI: the picture is written straight into the memory the graphics card reads.
///
/// # Safety
/// `path` is a C string and `out` has room for `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_sequence_read(path: *const c_char, side: u32, out: *mut u8, cap: usize) -> u64 {
    let Ok(path) = unsafe { CStr::from_ptr(path) }.to_str() else { return 0 };
    let path = Path::new(path);
    if in_the_cloud(path) {
        return 0;
    }
    // (a panic must not leave through C)
    let Some(mut picture) = std::panic::catch_unwind(|| read(path, side, &WORK)).ok().flatten() else { return 0 };
    let data = &mut picture.pixels.data;
    if data.len() > cap {
        return 0;
    }
    if picture.see_through {
        for p in data.chunks_exact_mut(4) {
            let a = u16::from(p[3]);
            for c in &mut p[..3] {
                *c = ((u16::from(*c) * a + 127) / 255) as u8;
            }
        }
    }
    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), out, data.len()) };
    u64::from(picture.pixels.width) << 32 | u64::from(picture.pixels.height)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Files of a few bytes under the names of a sequence, in a folder of their own.
    fn folder(name: &str, files: &[&str]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("rf-mac-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        files.iter().for_each(|f| std::fs::write(dir.join(f), b"x").unwrap());
        dir
    }

    #[test]
    fn a_missing_frame_has_its_place_in_the_film() {
        let dir = folder("hole", &["a.0001.png", "a.0002.png", "a.0003.png", "a.0005.png", "a.0006.png", "b.txt"]);
        let of = |name: &str| sequence_of(dir.join(name).to_str().unwrap().to_owned());
        let film = of("a.0005.png").unwrap();
        assert_eq!(film.numbers, ["0001", "0002", "0003", "0004", "0005", "0006"]);
        assert_eq!(film.at, 4);
        assert_eq!(film.paths.iter().map(|p| p.is_empty()).collect::<Vec<_>>(), [false, false, false, true, false, false]);
        assert!(of("b.txt").is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn two_numbered_pictures_are_no_film() {
        let dir = folder("two", &["a.0001.png", "a.0002.png"]);
        assert!(sequence_of(dir.join("a.0001.png").to_str().unwrap().to_owned()).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn frames_read_at_once_stay_within_the_budget() {
        let budget = Budget::new(100);
        assert!(budget.take(101).is_none(), "more than there ever is");
        let most = Mutex::new(0);
        std::thread::scope(|s| {
            for i in 0..8u64 {
                let (budget, most) = (&budget, &most);
                s.spawn(move || {
                    for k in 0..200 {
                        let mut share = budget.take(10 + (i * 7 + k) % 40).unwrap();
                        let _ = share.resize(20 + (i * 13 + k) % 80);
                        let mut most = most.lock().unwrap();
                        *most = (*most).max(*budget.lock());
                    }
                });
            }
        });
        assert!((30..=100).contains(&*most.lock().unwrap()));
        assert_eq!(*budget.lock(), 0, "all of it is given back");
    }

    #[test]
    fn a_frame_that_needs_more_than_the_budget_is_not_read() {
        use rf_frames::look::frame::open;
        let dir = folder("budget", &[]);
        let path = dir.join("a.0001.png");
        // (a PNG of 300 x 200 grey pixels, stored)
        std::fs::write(&path, png(300, 200)).unwrap();
        let cost = open(&path, None).ok().unwrap().cost(64);
        assert!(read(&path, 64, &Budget::new(cost - 1)).is_none());
        let budget = Budget::new(cost);
        let picture = read(&path, 64, &budget).unwrap();
        assert_eq!((picture.width, picture.height, picture.pixels.width), (300, 200, 64));
        assert_eq!(*budget.lock(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, w, h);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.write_header().unwrap().write_image_data(&vec![128; (w * h) as usize]).unwrap();
        out
    }
}
