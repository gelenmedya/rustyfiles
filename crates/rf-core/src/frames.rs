//! Image sequences: which files of a folder are the frames of one shot (`shot.1001.exr`, `shot.1002.exr`…).
//!
//! Only names are looked at here, so a folder of ten thousand files is sorted out in a few milliseconds and nothing is read from the
//! disk. What a name cannot tell (a camera's data inside a JPEG) is asked by the caller, of a few files and off the interface thread.
//!
//! IN: the names of a folder's files, in any order. OUT ([`sets`]): one [`FrameSet`] for every sequence among them, with what stands in
//! front of the number, the extension, the range, the step, the frames (each with its place in the names given) and what is missing.
//! A name that is in no set is a file of its own.
//!
//! ```
//! let names = ["sh01.1001.exr", "sh01.1002.exr", "sh01.1004.exr", "sh02.0001.png", "sh02.0002.png", "sh02.0003.png", "notes.txt"];
//! let sets = rf_core::frames::sets(names);
//! assert_eq!(sets.len(), 2);
//! let sh01 = &sets[0];
//! assert_eq!((sh01.head.as_str(), sh01.ext.as_str(), sh01.range(), sh01.step), ("sh01.", "exr", (1001, 1004), 1));
//! assert_eq!((sh01.runs(), sh01.missing()), (vec![(1001, 1002), (1004, 1004)], 1));
//! assert_eq!(names[sh01.frames[2].index], "sh01.1004.exr");
//! ```
//!
//! THE RULE. A frame's number is the last thing in the name before the extension; everything in front of it is the same in every
//! frame, and so is the extension (`.PNG` and `.png` are one). A version (`v02`), a size (`1920x1080`), a date and a time are no frame
//! numbers, and the numbered pictures of cameras, scanners and screenshots are no sequence, unless they are in a format none of those
//! writes (`IMG_0001.exr`). Two consecutive frames or a pair with matching multi-digit numbering can start a sequence.
//! In longer sets at least half the frames must have a neighbour.
//!
//! The rule says what belongs together, not what can be shown: whoever opens a sequence asks its own reader about the format.

use std::collections::HashMap;

/// Formats of renders and film scans only: no camera, desktop scanner or screenshot program writes them, whatever the file is called.
const FILM_FORMATS: &[&str] = &["exr", "dpx", "cin", "hdr", "tga"];

/// Formats renders and exports are written in too, frame by frame.
const FORMATS: &[&str] = &["png", "tif", "tiff", "bmp", "jpg", "jpeg", "webp", "qoi"];

/// The formats a camera or a phone writes too: their names are looked at more strictly.
const PHOTO_FORMATS: &[&str] = &["jpg", "jpeg", "tif", "tiff", "webp"];

/// What cameras, phones and drones put in front of the number, alone.
const CAMERAS: &[&str] = &[
    "IMG", "DSC", "DSCF", "DSCN", "MG", "IMGP", "PICT", "CIMG", "SAM", "HPIM", "MVIMG", "PXL", "DJI", "GOPR", "GP", "GX", "GH", "P", "R", "KIMG", "WP", "WA",
];

/// What scanners put in front of the number, alone: `scan_sh010.0001.png` is a piece of film, not somebody's papers.
const SCANNERS: &[&str] = &["scan", "skan"];

/// What screenshot programs start a name with, whatever comes after it.
const SCREENS: &[&str] =
    &["screenshot", "screen shot", "screen_shot", "zrzut ekranu", "ekran g", "ekran alıntısı", "ekran resmi", "bildschirmfoto", "capture d", "captura de", "snipping"];

/// Fewer files than this are single pictures, not a film.
pub const FEWEST: usize = 2;

/// A longer number is a time stamp or an id. It also keeps every number well inside an `i64`.
const MOST_DIGITS: usize = 9;

/// A file name taken apart: `shot.` `1001` `exr`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Name<'a> {
    head: &'a str,
    digits: &'a str,
    ext: &'a str,
}

/// The name's parts, or `None` for a name that is no frame's.
fn split(name: &str) -> Option<Name<'_>> {
    let (stem, ext) = name.rsplit_once('.')?;
    let film = is_one_of(FILM_FORMATS, ext);
    if !film && !is_one_of(FORMATS, ext) {
        return None;
    }
    let head = stem.trim_end_matches(|c: char| c.is_ascii_digit());
    let digits = &stem[head.len()..];
    if digits.is_empty() || digits.len() > MOST_DIGITS || is_version(head) || is_size(head) || is_date_or_time(head, digits) || (!film && is_photo(head, ext)) {
        return None;
    }
    Some(Name { head, digits, ext })
}

fn is_one_of(formats: &[&str], ext: &str) -> bool {
    formats.iter().any(|f| ext.eq_ignore_ascii_case(f))
}

/// Whether `name` could be a frame: cheap enough to ask of any file before its folder is read.
pub fn may_be_frame(name: &str) -> bool {
    split(name).is_some()
}

/// `comp_v02`, `Rev3`: the number is a version. (`mov0001` is not: the letters are one word.)
fn is_version(head: &str) -> bool {
    let word_start = head.rfind(|c: char| !c.is_alphabetic()).map_or(0, |i| i + head[i..].chars().next().map_or(1, char::len_utf8));
    ["v", "ver", "version", "rev"].iter().any(|v| head[word_start..].eq_ignore_ascii_case(v))
}

/// `plate_1920x1080`: the number is the second half of a size.
fn is_size(head: &str) -> bool {
    head.strip_suffix(['x', 'X']).is_some_and(|h| h.ends_with(|c: char| c.is_ascii_digit()))
}

fn number(s: &str) -> u32 {
    s.parse().unwrap_or(u32::MAX)
}

/// `20261227` as a day.
fn is_day(s: &str) -> bool {
    s.len() == 8 && s.is_ascii() && (1970..2100).contains(&number(&s[..4])) && (1..=12).contains(&number(&s[4..6])) && (1..=31).contains(&number(&s[6..]))
}

/// The number is a day or a time of day: `render 2026-12-27`, `20261227_151244`, `2026-12-27 15.12.44`.
fn is_date_or_time(head: &str, digits: &str) -> bool {
    const APART: [char; 6] = ['-', '.', '_', ' ', 'T', ':'];
    if is_day(digits) {
        return true;
    }
    let before = head.trim_end_matches(APART);
    // the third of three numbers with the same mark between them: 2026-12-27, 15.12.44 (an underscore parts any two numbers in a
    // render's name, so it counts only in a name that has a day in it)
    let has_day = before.split(|c: char| !c.is_ascii_digit()).any(is_day) || {
        let n: Vec<&str> = before.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).collect();
        n.windows(3).any(|w| w[0].len() == 4 && (1970..2100).contains(&number(w[0])) && number(w[1]) <= 12 && number(w[2]) <= 31)
    };
    if digits.len() == 2 && head.len() == before.len() + 1 {
        let mark = head.as_bytes()[head.len() - 1];
        let b = before.as_bytes();
        if b.len() >= 4 && b[b.len() - 3] == mark && b[b.len() - 2..].iter().all(u8::is_ascii_digit) && b[b.len() - 4].is_ascii_digit() && (mark == b'-' || has_day) {
            return true;
        }
    }
    // A time right after the day, to the second or finer. (Six digits that begin with 00 are frame 000001 and on far more often than
    // the first hour of a day.)
    has_day && digits.len() >= 6 && !(digits.len() == 6 && digits.starts_with("00"))
}

/// The numbered picture of a camera, a scanner or a screenshot program.
fn is_photo(head: &str, ext: &str) -> bool {
    let word = head.trim_matches(|c: char| !c.is_alphanumeric());
    // (folder numbers some cameras put in: P101 0001)
    let word = word.trim_end_matches(|c: char| c.is_ascii_digit());
    let photo_format = is_one_of(PHOTO_FORMATS, ext);
    // Cameras write capitals. In small letters it is a photo only in a photo's format: `img_0001.png` is what many export programs
    // write by themselves.
    let camera = CAMERAS.iter().any(|c| if photo_format { word.eq_ignore_ascii_case(c) } else { word == *c });
    let scanner = SCANNERS.iter().any(|s| word.eq_ignore_ascii_case(s));
    let messenger = head.trim_end_matches(|c: char| !c.is_alphanumeric()).ends_with("-WA");
    let lower = head.to_lowercase();
    camera || scanner || messenger || SCREENS.iter().any(|s| lower.starts_with(s))
}

/// One frame of a [`FrameSet`]: its number, and which of the names given it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    pub number: i64,
    pub index: usize,
}

/// The frames of one shot, by number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameSet {
    /// What stands in front of the number.
    pub head: String,
    pub ext: String,
    /// The digits a number is filled up to with zeros; 0 when it is not (`frame9`, `frame10`).
    pub width: usize,
    /// How far the numbers go from one frame to the next: 1, or 10 for a render of every tenth frame.
    pub step: i64,
    pub frames: Vec<Frame>,
}

impl FrameSet {
    /// A frame's number as it stands in the names.
    pub fn number_text(&self, n: i64) -> String {
        let digits = format!("{:0w$}", n.unsigned_abs(), w = self.width);
        if n < 0 { format!("-{digits}") } else { digits }
    }

    /// The first and the last frame number.
    pub fn range(&self) -> (i64, i64) {
        self.frames.first().zip(self.frames.last()).map_or((0, 0), |(a, b)| (a.number, b.number))
    }

    /// The runs without a gap, first and last frame of each.
    pub fn runs(&self) -> Vec<(i64, i64)> {
        let mut runs: Vec<(i64, i64)> = Vec::new();
        for f in &self.frames {
            match runs.last_mut() {
                Some((_, last)) if f.number - *last == self.step => *last = f.number,
                _ => runs.push((f.number, f.number)),
            }
        }
        runs
    }

    /// How many frames are missing between the first and the last.
    pub fn missing(&self) -> u64 {
        self.runs().windows(2).map(|w| missing_between(w[0].1, w[1].0, self.step)).sum()
    }

    /// Whether this looks like a film and not like files that happen to be numbered.
    fn plausible(&self) -> bool {
        let n = self.frames.len();
        if n < FEWEST {
            return false;
        }
        // Keep short renders, including the warning when the two numbered files straddle a hole (#3130).
        if let [a, b] = self.frames.as_slice() {
            return b.number == a.number + 1 || self.width > 0 || (a.number >= 10 && a.number.ilog10() == b.number.ilog10());
        }
        let near = |a: usize, b: usize| self.frames[b].number - self.frames[a].number == self.step;
        let with_neighbour = (0..n).filter(|&i| (i > 0 && near(i - 1, i)) || (i + 1 < n && near(i, i + 1))).count();
        with_neighbour * 2 >= n
    }
}

/// The frames that should be between two that are there.
pub fn missing_between(a: i64, b: i64, step: i64) -> u64 {
    ((b - a - 1).max(0) / step.max(1)) as u64
}

/// What a name's digits say about the zeros in front.
struct Part {
    index: usize,
    digits: usize,
    /// Written with zeros in front, so its length is the width every number is filled up to.
    padded: bool,
    number: i64,
}

type Key = (String, String);

fn parts<'a>(names: impl Iterator<Item = (usize, &'a str)>) -> HashMap<Key, Vec<Part>> {
    let mut by_head: HashMap<Key, Vec<Part>> = HashMap::new();
    for (index, name) in names {
        let Some(n) = split(name) else { continue };
        let part = Part { index, digits: n.digits.len(), padded: n.digits.len() > 1 && n.digits.starts_with('0'), number: n.digits.parse().unwrap_or(0) };
        by_head.entry((n.head.to_string(), n.ext.to_ascii_lowercase())).or_default().push(part);
    }
    // A minus is a sign only where the frames from zero up are there too (`shot.-0010` … `shot.0100`); else it is a hyphen that
    // stands in front of every number.
    let signed: Vec<Key> = by_head.keys().filter(|(h, e)| {
        h.strip_suffix('-').is_some_and(|base| (base.is_empty() || base.ends_with(['.', '_', ' '])) && by_head.contains_key(&(base.to_string(), e.clone())))
    }).cloned().collect();
    for key in signed {
        let below = by_head.remove(&key).unwrap_or_default();
        let base = (key.0[..key.0.len() - 1].to_string(), key.1);
        by_head.entry(base).or_default().extend(below.into_iter().map(|p| Part { number: -p.number, ..p }));
    }
    by_head
}

/// The files of one head and extension, parted by the width of their numbers: `01` and `001` are two shots, `0999` and `1000` one.
fn by_width((head, ext): Key, parts: Vec<Part>) -> Vec<FrameSet> {
    let mut widths: Vec<usize> = parts.iter().filter(|p| p.padded && p.number >= 0).map(|p| p.digits).collect();
    if widths.is_empty() {
        widths = parts.iter().filter(|p| p.padded).map(|p| p.digits).collect();
    }
    widths.sort_unstable();
    widths.dedup();
    let mut sets: HashMap<usize, Vec<Frame>> = HashMap::new();
    for p in &parts {
        let width = if p.padded {
            // (a sign takes one of the places in some programs: -005 beside 0005)
            if p.number < 0 && !widths.contains(&p.digits) && widths.contains(&(p.digits + 1)) { p.digits + 1 } else { p.digits }
        } else {
            let room = p.digits + usize::from(p.number < 0);
            widths.iter().rev().copied().find(|&w| w <= room).unwrap_or(0)
        };
        sets.entry(width).or_default().push(Frame { number: p.number, index: p.index });
    }
    let mut out: Vec<FrameSet> = sets
        .into_iter()
        .map(|(width, mut frames)| {
            frames.sort_by_key(|f| (f.number, f.index));
            // (`a.1.png` and `a.1.PNG` can both exist on Linux: one of them is the frame, the other stays a file of its own)
            frames.dedup_by_key(|f| f.number);
            FrameSet { head: head.clone(), ext: ext.clone(), width, step: step_of(&frames), frames }
        })
        .collect();
    out.sort_by_key(|s| s.width);
    out
}

/// The distance between frames: more than 1 only when every distance is a multiple of it and most are exactly it.
fn step_of(frames: &[Frame]) -> i64 {
    let apart = || frames.windows(2).map(|w| w[1].number - w[0].number);
    let Some(least) = apart().min() else { return 1 };
    let exact = apart().filter(|&d| d == least).count();
    // A pair alone cannot tell us a render was deliberately stepped (#3130).
    if least > 1 && frames.len() >= 3 && apart().all(|d| d % least == 0) && exact * 2 > frames.len() - 1 { least } else { 1 }
}

/// Every sequence among `names` (the files of one folder). A name in none of them is a file of its own.
pub fn sets<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<FrameSet> {
    let mut out: Vec<FrameSet> =
        parts(names.into_iter().enumerate()).into_iter().flat_map(|(k, p)| by_width(k, p)).filter(FrameSet::plausible).collect();
    out.sort_by(|a, b| (&a.head, &a.ext, a.width).cmp(&(&b.head, &b.ext, b.width)));
    out
}

/// The sequence `name` is a frame of, among the files of its folder.
pub fn set_of<'a>(name: &str, names: impl IntoIterator<Item = &'a str>) -> Option<FrameSet> {
    let all: Vec<&str> = names.into_iter().collect();
    members(name, &all).filter(FrameSet::plausible)
}

/// [`set_of`] for a sequence already on the screen: it stays one with only two frames left of it, or with `name` itself gone.
pub fn members(name: &str, names: &[&str]) -> Option<FrameSet> {
    let own = split(name)?;
    // (only what can belong with it is taken apart: this runs again whenever something changes in the folder)
    let base = own.head.strip_suffix('-').unwrap_or(own.head);
    let mine = |n: &str| {
        n.get(..base.len()) == Some(base)
            && n[base.len()..].trim_start_matches('-').starts_with(|c: char| c.is_ascii_digit())
    };
    // `name` itself is in the list even when its file is gone, so that the set is found by it; it is taken out again below.
    let gone = !names.contains(&name);
    let listed = names.iter().copied().enumerate().filter(|(_, n)| mine(n)).chain(gone.then_some((usize::MAX, name)));
    let mut set = parts(listed)
        .into_iter()
        .filter(|((_, e), _)| own.ext.eq_ignore_ascii_case(e))
        .flat_map(|(k, p)| by_width(k, p))
        .find(|s| s.frames.iter().any(|f| if gone { f.index == usize::MAX } else { names[f.index] == name }))?;
    set.frames.retain(|f| f.index != usize::MAX);
    if gone {
        set.step = step_of(&set.frames);
    }
    Some(set)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(names: &[&str]) -> Vec<(String, usize, Vec<i64>)> {
        sets(names.iter().copied()).into_iter().map(|s| (format!("{}#.{}", s.head, s.ext), s.width, s.frames.iter().map(|f| f.number).collect())).collect()
    }

    fn numbered(head: &str, range: std::ops::RangeInclusive<u32>, width: usize, ext: &str) -> Vec<String> {
        range.map(|n| format!("{head}{n:0width$}.{ext}")).collect()
    }

    fn is_film(names: &[String]) -> bool {
        !sets(names.iter().map(String::as_str)).is_empty()
    }

    #[test]
    fn the_last_number_of_the_name_is_the_frame() {
        let names = ["sh010_comp_v02.1003.exr", "sh010_comp_v02.1001.exr", "sh010_comp_v02.1002.exr", "sh010_comp_v02.1001.png", "notes.txt"];
        assert_eq!(found(&names), [("sh010_comp_v02.#.exr".into(), 0, vec![1001, 1002, 1003])]);
        let set = &sets(names)[0];
        assert_eq!(set.frames[0], Frame { number: 1001, index: 1 }, "the first frame is the second name");
    }

    #[test]
    fn versions_and_formats_beside_each_other_are_sets_of_their_own() {
        let mut names = Vec::new();
        for (v, ext) in [("v01", "exr"), ("v02", "exr"), ("v02", "png")] {
            names.extend(numbered(&format!("comp_{v}."), 1..=4, 4, ext));
        }
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let got = found(&names);
        assert_eq!(got.iter().map(|g| g.0.as_str()).collect::<Vec<_>>(), ["comp_v01.#.exr", "comp_v02.#.exr", "comp_v02.#.png"]);
        assert!(got.iter().all(|g| g.2 == [1, 2, 3, 4]));
    }

    /// A folder as a render farm leaves it: several shots and versions at once, some with holes, and other files among them.
    #[test]
    fn several_sequences_in_one_folder_are_told_apart() {
        let mut names = vec!["sh010.nk".to_string(), "contact_sheet.png".into(), "sh010_v02_preview.mov".into(), "reference 7.jpg".into()];
        names.extend(numbered("sh010_beauty_v01.", 1001..=1020, 4, "exr"));
        names.extend(numbered("sh010_beauty_v02.", 1001..=1024, 4, "exr"));
        names.extend(numbered("sh010_depth_v02.", 1001..=1010, 4, "exr"));
        names.extend(numbered("sh010_depth_v02.", 1013..=1024, 4, "exr"));
        names.extend(numbered("sh020_", 1..=12, 3, "png"));
        names.extend(numbered("sh020_", 1..=5, 1, "jpg"));
        // in no order at all
        names.sort_by_key(|n| n.bytes().rev().map(u32::from).fold(7u32, |a, b| a.wrapping_mul(31).wrapping_add(b)));
        let got: Vec<_> = sets(names.iter().map(String::as_str))
            .into_iter()
            .map(|s| {
                assert!(s.frames.iter().all(|f| names[f.index].starts_with(&s.head) && names[f.index].contains(&s.number_text(f.number))));
                (s.head.clone(), s.ext.clone(), s.range(), s.frames.len(), s.missing())
            })
            .collect();
        let set = |head: &str, ext: &str, range, frames, missing| (head.to_string(), ext.to_string(), range, frames, missing);
        assert_eq!(got, [
            set("sh010_beauty_v01.", "exr", (1001, 1020), 20, 0),
            set("sh010_beauty_v02.", "exr", (1001, 1024), 24, 0),
            set("sh010_depth_v02.", "exr", (1001, 1024), 22, 2),
            set("sh020_", "jpg", (1, 5), 5, 0),
            set("sh020_", "png", (1, 12), 12, 0),
        ]);
    }

    #[test]
    fn numbers_without_zeros_go_on_from_nine_to_ten() {
        assert_eq!(found(&["frame10.png", "frame9.png", "frame8.png", "frame11.png"]), [("frame#.png".into(), 0, vec![8, 9, 10, 11])]);
        // …and numbers with zeros past the last nine
        assert_eq!(found(&["a.0998.png", "a.0999.png", "a.1000.png", "a.10000.png"])[0].2, [998, 999, 1000, 10000]);
    }

    #[test]
    fn different_widths_are_different_shots() {
        let got = found(&["a_01.png", "a_02.png", "a_03.png", "a_001.png", "a_002.png", "a_003.png"]);
        assert_eq!(got, [("a_#.png".into(), 2, vec![1, 2, 3]), ("a_#.png".into(), 3, vec![1, 2, 3])]);
    }

    #[test]
    fn a_minus_is_a_sign_only_beside_frames_from_zero_up() {
        let got = found(&["a.-0002.exr", "a.-0001.exr", "a.0000.exr", "a.0001.exr"]);
        assert_eq!(got, [("a.#.exr".into(), 4, vec![-2, -1, 0, 1])]);
        // the sign takes one of the places
        assert_eq!(found(&["a.-002.exr", "a.-001.exr", "a.0000.exr", "a.0001.exr"])[0].2, [-2, -1, 0, 1]);
        // without zeros in front
        assert_eq!(found(&["a_-2.png", "a_-1.png", "a_0.png", "a_1.png"])[0].2, [-2, -1, 0, 1]);
        // a hyphen: every number has it
        assert_eq!(found(&["shot-0001.png", "shot-0002.png", "shot-0003.png"]), [("shot-#.png".into(), 4, vec![1, 2, 3])]);
        assert_eq!(found(&["a.-0001.png", "a.-0002.png", "a.-0003.png"]), [("a.-#.png".into(), 4, vec![1, 2, 3])]);
    }

    #[test]
    fn a_name_that_is_only_a_number_is_a_frame() {
        assert_eq!(found(&["0001.png", "0002.png", "0003.png"]), [("#.png".into(), 4, vec![1, 2, 3])]);
    }

    #[test]
    fn capitals_in_the_extension_make_no_difference() {
        assert_eq!(found(&["a.0001.EXR", "a.0002.exr", "a.0003.Exr"])[0].2, [1, 2, 3]);
        // both spellings of one frame (Linux): one of them is the frame
        assert_eq!(found(&["a.1.png", "a.1.PNG", "a.2.png", "a.3.png"])[0].2, [1, 2, 3]);
    }

    #[test]
    fn gaps_are_runs_and_a_count() {
        let mut names = numbered("s.", 1001..=1050, 4, "exr");
        names.extend(numbered("s.", 1053..=1060, 4, "exr"));
        names.push("s.9000.exr".into());
        let set = &sets(names.iter().map(String::as_str))[0];
        assert_eq!(set.runs(), [(1001, 1050), (1053, 1060), (9000, 9000)]);
        assert_eq!(set.missing(), 2 + 7939);
        assert_eq!(set.step, 1);
    }

    #[test]
    fn a_render_of_every_tenth_frame_has_no_gaps() {
        let names: Vec<String> = (0..12).filter(|&i| i != 5).map(|i| format!("s.{}.exr", 1001 + i * 10)).collect();
        let set = &sets(names.iter().map(String::as_str))[0];
        assert_eq!((set.step, set.missing()), (10, 1));
        assert_eq!(set.runs(), [(1001, 1041), (1061, 1111)]);
    }

    #[test]
    fn huge_distances_do_not_overflow() {
        let set = &sets(["a.000000001.png", "a.000000002.png", "a.000000003.png", "a.999999999.png"])[0];
        assert_eq!(set.missing(), 999_999_995);
        assert!(sets(["a.1234567890.png", "a.1234567891.png", "a.1234567892.png"]).is_empty(), "ten digits are an id");
    }

    #[test]
    fn pairs_agree_in_the_folder_and_the_player() {
        for names in [["file0002.png", "file0001.png"], ["shot.1001.exr", "shot.1002.exr"], ["plate.01.dpx", "plate.03.dpx"]] {
            let groups = sets(names);
            assert_eq!(groups.len(), 1);
            assert_eq!(groups[0].step, 1);
            for name in names {
                assert_eq!(set_of(name, names).as_ref(), groups.first());
            }
        }
        assert_eq!(sets(["plate.1001.exr", "plate.1003.exr"])[0].missing(), 1);
        for names in [["comp_v001.exr", "comp_v002.exr"], ["file01.png", "file002.png"], ["IMG_0001.jpg", "IMG_0002.jpg"]] {
            assert!(sets(names).is_empty());
        }
    }

    #[test]
    fn single_files_and_scattered_numbers_are_no_film() {
        assert!(!is_film(&numbered("a.", 1..=1, 4, "png")));
        assert!(is_film(&numbered("a.", 1..=2, 4, "png")));
        assert!(is_film(&numbered("a.", 1..=3, 4, "png")));
        let invoices = ["invoice 102.png", "invoice 117.png", "invoice 340.png", "invoice 341.png", "invoice 902.png"].map(String::from);
        assert!(!is_film(&invoices));
    }

    #[test]
    fn versions_sizes_and_dates_are_no_frame_numbers() {
        for names in [
            ["comp_v01.png", "comp_v02.png", "comp_v03.png"],
            ["logo Rev1.png", "logo Rev2.png", "logo Rev3.png"],
            ["bg_1920x1080.png", "bg_1920x1081.png", "bg_1920x1082.png"],
            ["day 2026-12-25.png", "day 2026-12-26.png", "day 2026-12-27.png"],
            ["20261225.jpg", "20261226.jpg", "20261227.jpg"],
            ["2026-12-27 15.12.44.png", "2026-12-27 15.12.45.png", "2026-12-27 15.12.46.png"],
            ["20261227_151244.jpg", "20261227_151245.jpg", "20261227_151246.jpg"],
        ] {
            assert_eq!(found(&names), [], "{names:?}");
        }
        // words that only end in those letters, and a render with the day in its name
        assert!(is_film(&numbered("mov", 1..=5, 4, "png")));
        assert!(is_film(&numbered("shot_2026-12-27_", 1..=5, 4, "png")));
        assert!(is_film(&numbered("sh_01_02_", 1..=5, 2, "png")));
    }

    #[test]
    fn photos_scans_and_screenshots_are_no_film() {
        for (head, width, ext) in [
            ("IMG_", 4, "JPG"),
            ("img_", 4, "jpg"),
            ("IMG_", 4, "PNG"),
            ("DSC0", 4, "JPG"),
            ("_MG_", 4, "jpg"),
            ("DSCF", 4, "JPG"),
            ("P101", 4, "JPG"),
            ("DJI_", 4, "JPG"),
            ("IMG-20261227-WA", 4, "jpg"),
            ("PXL_20261227_", 9, "jpg"),
            ("scan", 4, "jpg"),
            ("Scan_", 4, "tif"),
            ("skan ", 3, "png"),
            ("Screenshot_", 2, "png"),
            ("Zrzut ekranu ", 3, "png"),
            ("Ekran görüntüsü ", 3, "png"),
        ] {
            let names = numbered(head, 151_244..=151_250, width, ext);
            let names: Vec<String> = if width == 4 { numbered(head, 1..=30, 4, ext) } else { names };
            assert!(!is_film(&names), "{:?}", names[0]);
        }
        // what programs write when they export frames
        for (head, ext) in [("img_", "png"), ("image", "png"), ("frame_", "jpg"), ("render.", "jpg"), ("IMG_comp.", "exr"), ("dscene_", "png")] {
            assert!(is_film(&numbered(head, 1..=30, 4, ext)), "{head}.{ext}");
        }
    }

    #[test]
    fn a_film_scan_is_a_film() {
        for (head, ext) in [("scan_sh010.", "exr"), ("scanline_", "png"), ("scans_plate.", "tif"), ("skany_ujecie3_", "jpg")] {
            assert!(is_film(&numbered(head, 1..=30, 4, ext)), "{head}.{ext}");
        }
    }

    #[test]
    fn formats_only_renders_use_are_frames_whatever_they_are_called() {
        for ext in ["exr", "EXR", "dpx", "cin", "hdr", "tga"] {
            for head in ["IMG_", "R", "DSC_", "scan", "Screenshot ", "IMG-20261227-WA"] {
                assert!(is_film(&numbered(head, 1..=30, 4, ext)), "{head}.{ext}");
            }
            // a version, a size and a day are what they are in every format
            assert!(!is_film(&numbered("comp_v", 1..=30, 2, ext)), "{ext}");
            assert!(!is_film(&numbered("plate_", 20_261_225..=20_261_228, 8, ext)), "{ext}");
        }
    }

    #[test]
    fn film_scans_in_dpx_and_cineon_are_sets_of_their_own() {
        let mut names = numbered("sh010_plate.", 1001..=1024, 4, "dpx");
        names.extend(numbered("sh010_plate.", 1001..=1012, 4, "cin"));
        names.extend(numbered("sh010_plate.", 1001..=1024, 4, "exr"));
        let got: Vec<_> = sets(names.iter().map(String::as_str)).into_iter().map(|s| (s.ext, s.frames.len())).collect();
        assert_eq!(got, [("cin".into(), 12), ("dpx".into(), 24), ("exr".into(), 24)]);
        assert!(may_be_frame("sh010_plate.1001.DPX"));
    }

    #[test]
    fn six_digits_after_the_day_count_frames_when_they_start_low() {
        // (100 and 160 would be a minute and no time at all: the film must not fall apart there)
        let set = &sets(numbered("render_20261227_", 1..=200, 6, "png").iter().map(String::as_str))[0];
        assert_eq!((set.range(), set.missing()), ((1, 200), 0));
        assert!(!is_film(&numbered("shot_20261227_", 151_244..=151_250, 6, "png")), "a quarter past three");
    }

    #[test]
    fn the_set_of_one_file() {
        let names = ["a.0001.png", "b.0001.png", "a.0002.png", "a.0003.png", "a.v.png", "a.-0001.png"];
        let set = set_of("a.0002.png", names).unwrap();
        assert_eq!(set.frames.iter().map(|f| f.number).collect::<Vec<_>>(), [-1, 1, 2, 3]);
        assert_eq!(set_of("a.-0001.png", names).unwrap().frames, set.frames, "found by a frame below zero as well");
        assert_eq!(set_of("b.0001.png", names), None);
        assert_eq!(set.number_text(-1), "-0001");
    }

    #[test]
    fn a_set_on_the_screen_stays_when_frames_go() {
        // two are left, and the one it was opened with is not among them
        let set = members("a.0002.png", &["a.0001.png", "a.0003.png"]).unwrap();
        assert_eq!(set.frames.iter().map(|f| (f.number, f.index)).collect::<Vec<_>>(), [(1, 0), (3, 1)]);
        assert_eq!(members("a.0002.png", &[]).unwrap().frames, []);
        assert_eq!(members("a.0002.png", &["ąb.0001.png", "a"]).unwrap().frames, [], "a name that ends inside a letter is passed over");
    }

    #[test]
    fn ten_thousand_files_are_sorted_out_at_once() {
        let names = numbered("shot_010_plate_main_v001.", 1..=10_000, 5, "exr");
        let t = std::time::Instant::now();
        let set = set_of(&names[5_000], names.iter().map(String::as_str)).unwrap();
        assert_eq!((set.frames.len(), set.missing()), (10_000, 0));
        assert!(t.elapsed() < std::time::Duration::from_secs(2), "{:?}", t.elapsed());
    }
}
