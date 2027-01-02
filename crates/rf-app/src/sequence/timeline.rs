//! The frames of one shot laid out in time, with the holes where files are missing.

use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rf_core::frames::{self, FrameSet};

/// The longest hole that is played through, in frames (two seconds at 24). Numbers can jump by thousands (`1060`, then `9000`):
/// nobody waits for five minutes of nothing.
pub const LONGEST_HOLE: u64 = 48;

/// What tells a file that was written over from the one read before.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stamp {
    pub len: u64,
    pub modified: Option<SystemTime>,
}

/// A frame that has a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameFile {
    pub number: i64,
    pub name: String,
    pub stamp: Stamp,
}

/// One step in time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// Which of [`Timeline::files`].
    Frame(usize),
    /// A frame number with no file.
    Hole(i64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Timeline {
    pub dir: PathBuf,
    /// By number.
    pub files: Vec<FrameFile>,
    pub slots: Vec<Slot>,
    /// How many frame numbers have no file (the holes played shorter are counted whole).
    pub missing: u64,
    /// The first and the last number that ever had a file since the sequence was opened. A film does not get shorter when its first
    /// frame is deleted: the frame is missing.
    pub range: (i64, i64),
    head: String,
    ext: String,
    width: usize,
    step: i64,
}

/// The files of a folder that can be frames.
pub fn list(dir: &Path) -> io::Result<Vec<(String, Stamp)>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        // (one entry that cannot be read is a file less, the folder going away in the middle is an error)
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else { continue };
        if !frames::may_be_frame(&name) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_file() {
            out.push((name, Stamp { len: meta.len(), modified: meta.modified().ok() }));
        }
    }
    Ok(out)
}

/// Fewer files than this open as the pictures they are, whatever the list makes of them: `logo_1.png` and `logo_2.png` are no film.
const FEWEST_TO_PLAY: usize = 3;

impl Timeline {
    /// The sequence `name` is a frame of; `None` when it is a file of its own.
    pub fn find(dir: &Path, name: &str, listed: &[(String, Stamp)]) -> Option<Timeline> {
        let set = frames::set_of(name, listed.iter().map(|(n, _)| n.as_str())).filter(|s| s.frames.len() >= FEWEST_TO_PLAY)?;
        Some(Self::lay_out(dir, &set, listed, None))
    }

    /// The same sequence after something changed in the folder. It stays one down to no file at all.
    pub fn again(&self, name: &str, listed: &[(String, Stamp)]) -> Timeline {
        let names: Vec<&str> = listed.iter().map(|(n, _)| n.as_str()).collect();
        match frames::members(name, &names) {
            Some(set) => Self::lay_out(&self.dir, &set, listed, Some(self.range)),
            None => self.clone(),
        }
    }

    fn lay_out(dir: &Path, set: &FrameSet, listed: &[(String, Stamp)], before: Option<(i64, i64)>) -> Timeline {
        let files: Vec<FrameFile> = set
            .frames
            .iter()
            .filter_map(|f| listed.get(f.index).map(|(name, stamp)| FrameFile { number: f.number, name: name.clone(), stamp: *stamp }))
            .collect();
        let own = files.first().zip(files.last()).map(|(a, b)| (a.number, b.number));
        let range = match (own, before) {
            (Some(a), Some(b)) => (a.0.min(b.0), a.1.max(b.1)),
            (Some(r), None) | (None, Some(r)) => r,
            (None, None) => (0, 0),
        };
        let step = set.step.max(1);
        let mut line =
            Timeline { dir: dir.to_path_buf(), files, slots: Vec::new(), missing: 0, range, head: set.head.clone(), ext: set.ext.clone(), width: set.width, step };
        // (the hole before the first file begins at the range's first number, so it counts from one step before it)
        let mut last = range.0 - step;
        for i in 0..line.files.len() {
            let number = line.files[i].number;
            line.hole(last, number, step);
            line.slots.push(Slot::Frame(i));
            last = number;
        }
        line.hole(last, range.1 + step, step);
        line
    }

    fn hole(&mut self, after: i64, before: i64, step: i64) {
        let missing = frames::missing_between(after, before, step);
        self.missing += missing;
        let played = missing.min(LONGEST_HOLE);
        for i in 0..played {
            // (a long hole is walked through in even strides, so the number shown runs from one side of it to the other)
            let nth = if missing > played { i * missing / played } else { i };
            self.slots.push(Slot::Hole(after + step * (nth as i64 + 1)));
        }
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn number_at(&self, slot: usize) -> Option<i64> {
        self.slots.get(slot).map(|s| match s {
            Slot::Frame(i) => self.files[*i].number,
            Slot::Hole(n) => *n,
        })
    }

    pub fn file_at(&self, slot: usize) -> Option<&FrameFile> {
        match self.slots.get(slot)? {
            Slot::Frame(i) => self.files.get(*i),
            Slot::Hole(_) => None,
        }
    }

    pub fn path_at(&self, slot: usize) -> Option<PathBuf> {
        self.file_at(slot).map(|f| self.dir.join(&f.name))
    }

    /// The slot of a frame number; of the next one when it has none.
    pub fn slot_of(&self, number: i64) -> usize {
        let slot = self.slots.partition_point(|s| match s {
            Slot::Frame(i) => self.files[*i].number < number,
            Slot::Hole(n) => *n < number,
        });
        slot.min(self.slots.len().saturating_sub(1))
    }

    /// The slot of the frame with this number, or of the nearest one that has a file, and that one's number.
    pub fn nearest(&self, number: i64) -> Option<(usize, i64)> {
        let file = self.files.iter().min_by_key(|f| f.number.abs_diff(number))?;
        Some((self.slot_of(file.number), file.number))
    }

    pub fn slot_of_name(&self, name: &str) -> Option<usize> {
        let i = self.files.iter().position(|f| f.name.eq_ignore_ascii_case(name))?;
        Some(self.slot_of(self.files[i].number))
    }

    /// Which frame of the film a slot is, counted from 1, and of how many: the missing ones are counted too.
    pub fn count_at(&self, slot: usize) -> (i64, i64) {
        let count = |number: i64| (number - self.range.0) / self.step + 1;
        (self.number_at(slot).map_or(0, count), count(self.range.1))
    }

    /// The frame's number the way it stands in the names (`0042`).
    pub fn number_text(&self, n: i64) -> String {
        let digits = format!("{:0w$}", n.unsigned_abs(), w = self.width);
        if n < 0 { format!("-{digits}") } else { digits }
    }

    /// Whether the names alone say that it is a film: a format only renders and scans have, or numbers of four digits and more.
    /// `Slide1.png` to `Slide30.png` and `page_001.png` may as well be pictures to look at one by one.
    pub fn surely_film(&self) -> bool {
        let digits = self.number_text(self.range.0).trim_start_matches('-').len();
        digits >= 4 || frames::FILM_FORMATS.iter().any(|f| self.ext.eq_ignore_ascii_case(f))
    }

    /// The whole set as one name: `shot.[1001-1120].exr`.
    pub fn title(&self) -> String {
        format!("{}[{}-{}].{}", self.head, self.number_text(self.range.0), self.number_text(self.range.1), self.ext)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn files(numbers: impl IntoIterator<Item = i64>) -> Vec<(String, Stamp)> {
        numbers.into_iter().map(|n| (format!("a.{n:04}.png"), Stamp { len: 1, modified: None })).collect()
    }

    fn numbers(line: &Timeline) -> Vec<i64> {
        (0..line.len()).filter_map(|s| line.number_at(s)).collect()
    }

    #[test]
    fn missing_frames_take_their_time() {
        let line = Timeline::find(Path::new("d"), "a.0001.png", &files([1, 2, 3, 6, 7])).unwrap();
        assert_eq!(numbers(&line), [1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(line.slots[3], Slot::Hole(4));
        assert_eq!((line.missing, line.path_at(3), line.path_at(5)), (2, None, Some(Path::new("d").join("a.0006.png"))));
        assert_eq!(line.title(), "a.[0001-0007].png");
        assert_eq!([line.count_at(0), line.count_at(5)], [(1, 7), (6, 7)]);
        assert_eq!([2, 4, 5, 900, i64::MIN].map(|n| line.nearest(n)), [Some((1, 2)), Some((2, 3)), Some((5, 6)), Some((6, 7)), Some((0, 1))]);
    }

    #[test]
    fn a_huge_hole_is_two_seconds() {
        let line = Timeline::find(Path::new("d"), "a.0001.png", &files([1, 2, 3, 9000])).unwrap();
        assert_eq!((line.len(), line.missing), (4 + LONGEST_HOLE as usize, 8996));
        let n = numbers(&line);
        assert!(n.windows(2).all(|w| w[0] < w[1]), "{n:?}");
        assert_eq!(line.slot_of(9000), line.len() - 1);
        assert_eq!(line.slot_of(99_999), line.len() - 1);
        assert_eq!(line.number_at(line.slot_of(5000)).map(|n| n >= 5000), Some(true));
    }

    #[test]
    fn a_deleted_first_or_last_frame_is_missing_and_not_forgotten() {
        let line = Timeline::find(Path::new("d"), "a.0001.png", &files(1..=6)).unwrap();
        let line = line.again("a.0001.png", &files(2..=4));
        assert_eq!(numbers(&line), [1, 2, 3, 4, 5, 6]);
        assert_eq!((line.slots[0], line.slots[5], line.missing), (Slot::Hole(1), Slot::Hole(6), 3));
        // two left, one left, none left, and all back
        assert_eq!(line.again("a.0001.png", &files([5])).missing, 5);
        let none = line.again("a.0001.png", &[]);
        assert_eq!((none.files.len(), none.missing, none.len()), (0, 6, 6));
        assert_eq!(none.again("a.0001.png", &files(1..=7)).missing, 0);
    }

    #[test]
    fn every_tenth_frame_keeps_its_step_and_its_holes() {
        let line = Timeline::find(Path::new("d"), "a.0010.png", &files([10, 20, 30, 50, 60])).unwrap();
        assert_eq!((numbers(&line), line.missing), (vec![10, 20, 30, 40, 50, 60], 1));
        assert_eq!(line.count_at(4), (5, 6));
    }

    #[test]
    fn slides_and_pages_are_not_surely_a_film() {
        let stamp = files([1])[0].1;
        let sure = |name: &dyn Fn(i64) -> String, first: i64| {
            let listed: Vec<(String, Stamp)> = (first..first + 12).map(|n| (name(n), stamp)).collect();
            Timeline::find(Path::new("d"), &listed[5].0, &listed).map(|l| l.surely_film())
        };
        assert_eq!(sure(&|n| format!("shot.{n}.png"), 1001), Some(true));
        assert_eq!(sure(&|n| format!("shot.{n:04}.jpg"), 1), Some(true));
        assert_eq!(sure(&|n| format!("shot_{n:02}.EXR"), 1), Some(true));
        assert_eq!(sure(&|n| format!("shot{n}.tga"), 1), Some(true));
        assert_eq!(sure(&|n| format!("Slide{n}.png"), 1), Some(false));
        assert_eq!(sure(&|n| format!("page_{n:03}.png"), 1), Some(false));
        assert_eq!(sure(&|n| format!("logo_{n}.png"), 995), Some(false));
    }

    #[test]
    fn single_files_are_no_sequence() {
        assert!(Timeline::find(Path::new("d"), "a.0001.png", &files([1, 2])).is_none());
        assert!(Timeline::find(Path::new("d"), "b.png", &files([1, 2, 3])).is_none());
    }

    /// The list may join two files into one row; a film begins with three.
    #[test]
    fn two_files_open_as_the_pictures_they_are() {
        let stamp = files([1])[0].1;
        let named = |names: &[&str]| -> Vec<(String, Stamp)> { names.iter().map(|n| (n.to_string(), stamp)).collect() };
        for pair in [["file0001.png", "file0002.png"], ["shot.1001.exr", "shot.1003.exr"], ["logo_1.png", "logo_2.png"]] {
            pair.iter().for_each(|n| assert!(Timeline::find(Path::new("d"), n, &named(&pair)).is_none(), "{n}"));
        }
        let three = named(&["file0001.png", "file0002.png", "file0003.png"]);
        assert_eq!(Timeline::find(Path::new("d"), "file0002.png", &three).map(|l| l.len()), Some(3));
    }
}
