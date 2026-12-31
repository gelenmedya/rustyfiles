//! The text in a picture, read by Windows' own OCR engine (Windows.Media.Ocr, part of Windows 10 and 11): no extra library, and nothing
//! leaves the PC. The engine reads the languages the user has installed with their "optical character recognition" part (a language
//! pack brings it). An engine reads one language, so the picture is read with each of them and the best reading is kept
//! (`ocr/reading.rs`).
//!
//! WinRT calls block (`.join()`): use a worker thread, never the UI thread.

use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;

use crate::thumbs::Bgra;

mod layout;
mod reading;

/// One word the engine read, and where it is on the picture that was given (pixels, from the top left corner).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Word {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// The engine was not sure of it: it read something else there at every size, as it does with letters it does not know.
    pub doubt: bool,
}

impl Word {
    /// How far a point is from the word's box (0 inside it).
    fn distance(&self, x: f32, y: f32) -> f32 {
        let dx = (self.x - x).max(x - (self.x + self.w)).max(0.0);
        let dy = (self.y - y).max(y - (self.y + self.h)).max(0.0);
        (dx * dx + dy * dy).sqrt()
    }
}

/// A word's place in the reading order: its line, then its place in the line.
pub type At = (usize, usize);

/// What the engine read: the lines in reading order, each with its words.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Text {
    pub lines: Vec<Vec<Word>>,
    /// Whether the words of a line are written with spaces between them. Japanese and Chinese are not: the engine gives their
    /// characters as words, and a space between each would have to be taken out again by hand.
    pub spaced: bool,
    /// What stands before a word where that is not one space: the tabs between a table's cells, the spaces of code.
    pub gaps: std::collections::BTreeMap<At, String>,
}

impl Text {
    pub fn is_empty(&self) -> bool {
        self.lines.iter().all(Vec::is_empty)
    }

    /// Every word with its place, in reading order.
    pub fn words(&self) -> impl Iterator<Item = (At, &Word)> {
        self.lines.iter().enumerate().flat_map(|(l, words)| words.iter().enumerate().map(move |(w, word)| ((l, w), word)))
    }

    /// The first and the last word, for "select all". `None` when nothing was read.
    pub fn bounds(&self) -> Option<(At, At)> {
        let first = self.words().next()?.0;
        let last = self.words().last()?.0;
        Some((first, last))
    }

    /// All of it: a line of the picture is a line of the text.
    pub fn all(&self) -> String {
        self.bounds().map(|(a, b)| self.between(a, b)).unwrap_or_default()
    }

    /// The text from word `a` to word `b` (either way round), both included.
    pub fn between(&self, a: At, b: At) -> String {
        let (from, to) = if a <= b { (a, b) } else { (b, a) };
        let mut out = Vec::new();
        for (l, words) in self.lines.iter().enumerate().take(to.0 + 1).skip(from.0) {
            let start = if l == from.0 { from.1 } else { 0 };
            let end = if l == to.0 { (to.1 + 1).min(words.len()) } else { words.len() };
            if start < end {
                let mut line = String::new();
                for (i, w) in words[start..end].iter().enumerate() {
                    let at = (l, start + i);
                    // (a cell or an indent before the first word goes with a line that is picked from its beginning)
                    if let Some(gap) = self.gaps.get(&at).filter(|_| i > 0 || (at.1 == 0 && from != to)) {
                        line.push_str(gap);
                    } else if i > 0 && reading::space_between(&words[start + i - 1].text, &w.text, self.spaced) {
                        line.push(' ');
                    }
                    line.push_str(&w.text);
                }
                out.push(line);
            }
        }
        out.join("\r\n")
    }

    /// How many of the words the engine was not sure of, and how many there are.
    pub fn doubtful(&self) -> (usize, usize) {
        (self.words().filter(|(_, w)| w.doubt).count(), self.words().count())
    }

    /// Whether word `at` lies between `a` and `b` (either way round), both included.
    pub fn is_between(at: At, a: At, b: At) -> bool {
        let (from, to) = if a <= b { (a, b) } else { (b, a) };
        from <= at && at <= to
    }

    /// The word under a point of the picture, allowing `margin` pixels around each word.
    pub fn word_under(&self, x: f32, y: f32, margin: f32) -> Option<At> {
        self.words().filter(|(_, w)| w.distance(x, y) <= margin).min_by(|a, b| a.1.distance(x, y).total_cmp(&b.1.distance(x, y))).map(|(at, _)| at)
    }

    /// The word nearest to a point of the picture: where a selection being dragged ends. The line comes first (the one the point is
    /// level with, else the nearest above or below), then its word nearest to the point: past the end of a line is its last word, as in
    /// a text box, even when a word of another line is closer.
    pub fn nearest(&self, x: f32, y: f32) -> Option<At> {
        let off_line = |words: &[Word]| {
            let top = words.iter().map(|w| w.y).fold(f32::INFINITY, f32::min);
            let bottom = words.iter().map(|w| w.y + w.h).fold(f32::NEG_INFINITY, f32::max);
            (top - y).max(y - bottom).max(0.0)
        };
        let (l, words) = self.lines.iter().enumerate().filter(|(_, w)| !w.is_empty()).min_by(|a, b| off_line(a.1).total_cmp(&off_line(b.1)))?;
        let w = words.iter().enumerate().min_by(|a, b| a.1.distance(x, y).total_cmp(&b.1.distance(x, y)))?.0;
        Some((l, w))
    }
}

/// Why no text came out of a picture.
#[derive(Debug, PartialEq, Eq)]
pub enum OcrError {
    /// Windows knows no OCR language here (none of the installed language packs has its "optical character recognition" part).
    NoLanguage,
    /// The engine failed (the message is for the log).
    Failed(String),
}

impl std::fmt::Display for OcrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OcrError::NoLanguage => f.write_str("no OCR language is installed"),
            OcrError::Failed(e) => write!(f, "OCR failed: {e}"),
        }
    }
}

impl std::error::Error for OcrError {}

impl From<windows::core::Error> for OcrError {
    fn from(e: windows::core::Error) -> Self {
        OcrError::Failed(e.message().to_string())
    }
}

/// Languages whose words are written without spaces between them.
fn spaced_language(tag: &str) -> bool {
    let primary = tag.split(['-', '_']).next().unwrap_or("").to_ascii_lowercase();
    !matches!(primary.as_str(), "ja" | "zh" | "th" | "lo" | "km" | "my")
}

/// WinRT needs the calling thread in an apartment; a worker thread may have none yet.
fn ensure_apartment() {
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    // S_FALSE / RPC_E_CHANGED_MODE (already initialized, maybe as STA) are fine for WinRT
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
}

/// An engine for every language Windows can read here, the first of the user's own languages before the others.
fn engines(only: Option<&str>) -> Result<Vec<OcrEngine>, OcrError> {
    let mut engines: Vec<OcrEngine> = OcrEngine::TryCreateFromUserProfileLanguages().into_iter().collect();
    let first = engines.first().map(tag_of);
    for language in OcrEngine::AvailableRecognizerLanguages()? {
        if language.LanguageTag().is_ok_and(|t| Some(t.to_string()) == first) {
            continue;
        }
        engines.extend(OcrEngine::TryCreateFromLanguage(&language));
    }
    // (a language that was taken off Windows meanwhile: all of them again)
    if let Some(one) = only.and_then(|only| engines.iter().position(|e| tag_of(e) == only)) {
        engines = vec![engines.swap_remove(one)];
    }
    if engines.is_empty() { Err(OcrError::NoLanguage) } else { Ok(engines) }
}

/// The languages Windows can read here: the tag, and the name in the language itself. Blocks: a worker thread only.
pub fn languages() -> Vec<(String, String)> {
    ensure_apartment();
    let Ok(all) = OcrEngine::AvailableRecognizerLanguages() else { return Vec::new() };
    all.into_iter().filter_map(|l| Some((l.LanguageTag().ok()?.to_string(), l.NativeName().ok()?.to_string()))).collect()
}

/// The text without its line breaks, tabs and indents, for a field that takes one line. (No space between two lines of Chinese or Japanese.)
pub fn one_line(text: &str) -> String {
    let mut out = String::new();
    for word in text.split_whitespace() {
        if !out.is_empty() && !reading::both_dense(&out, word) {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// Up to how many pixels a picture is an area of the screen and not a whole one.
const AREA_PIXELS: u32 = 1_000_000;

/// Everything there is to read on a part of the screen: its text, with only the engine of the language `only` when one is given, and
/// its QR codes, each as a word of its own where it stands.
pub fn read_screen(img: &Bgra, only: Option<&str>) -> Result<Text, OcrError> {
    // The engine makes words of the codes' squares, so it reads the picture without them. In an area the codes are looked for first:
    // that takes some ten milliseconds. In a whole screen it takes a tenth of a second for what is nearly never there: side by side,
    // and read again when there is one.
    let codes = if img.width * img.height <= AREA_PIXELS {
        let codes = crate::qr::read(img);
        if codes.is_empty() {
            return recognize_in(img, only);
        }
        codes
    } else {
        let (read, codes) = std::thread::scope(|s| {
            let codes = s.spawn(|| crate::qr::read(img));
            (recognize_in(img, only), codes.join().unwrap_or_default())
        });
        if codes.is_empty() {
            return read;
        }
        codes
    };
    let mut rest = img.clone();
    let ground: [u8; 4] = img.data.get(..4).and_then(|p| p.try_into().ok()).unwrap_or([255; 4]);
    for c in &codes {
        let (l, r) = ((c.x - 2.0).max(0.0) as usize, ((c.x + c.w + 2.0) as usize).min(img.width as usize));
        for y in (c.y - 2.0).max(0.0) as usize..((c.y + c.h + 2.0) as usize).min(img.height as usize) {
            let row = y * img.width as usize;
            rest.data[(row + l) * 4..(row + r).max(row + l) * 4].chunks_exact_mut(4).for_each(|px| px.copy_from_slice(&ground));
        }
    }
    let mut text = match recognize_in(&rest, only) {
        Ok(t) => t,
        Err(OcrError::NoLanguage) => Text { spaced: true, ..Text::default() },
        Err(e) => return Err(e),
    };
    text.lines.extend(codes.into_iter().filter(|c| !c.text.trim().is_empty()).map(|c| vec![Word { text: c.text, x: c.x, y: c.y, w: c.w, h: c.h, doubt: false }]));
    Ok(text)
}

/// The scale the picture is read at. A picture larger than the engine takes is made smaller. A smaller one is read larger, up to
/// [`UPSCALE`] times and [`UPSCALE_TO`] pixels: screen text (10 to 16 pixels high) read at its own size came out with more than
/// twice the mistakes (lines drawn in 7 fonts at 8 sizes: 1909 wrong characters at x1, 882 at x2, 673 at x2.5, 746 at x3).
fn read_scale(width: u32, height: u32, max_side: u32) -> f32 {
    let longest = width.max(height).max(1) as f32;
    let max_side = max_side.max(1) as f32;
    if longest > max_side {
        return max_side / longest;
    }
    (UPSCALE_TO.min(max_side) / longest).clamp(1.0, UPSCALE)
}

const UPSCALE: f32 = 2.5;
/// (larger costs time for nothing: the text of a whole 1920 px screen is read at about x2)
const UPSCALE_TO: f32 = 4000.0;

/// The scales a picture is read at: three when it is small enough, whose readings are compared ([`reading::agreed`]). A large one (more
/// than an area of the screen) is read once: it would take seconds.
fn read_scales(width: u32, height: u32, max_side: u32) -> Vec<f32> {
    let most = UPSCALE_TO.min(max_side as f32) / width.max(height).max(1) as f32;
    let scales: Vec<f32> = [2.0, 3.0, 4.0].into_iter().filter(|&s| s <= most).collect();
    if scales.len() < 2 { vec![read_scale(width, height, max_side)] } else { scales }
}

/// The pixels as the engine reads them: see-through ones laid on white (black text on a see-through background would otherwise be
/// black on black), and at `scale`.
fn prepared(img: &Bgra, scale: f32) -> Option<Bgra> {
    let mut data = img.data.clone();
    for px in data.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a < 255 {
            for c in &mut px[..3] {
                *c = ((*c as u32 * a + 255 * (255 - a)) / 255) as u8;
            }
            px[3] = 255;
        }
    }
    if (scale - 1.0).abs() < f32::EPSILON {
        return Some(Bgra { width: img.width, height: img.height, data });
    }
    use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer, images};
    let nw = ((img.width as f32 * scale).round() as u32).max(1);
    let nh = ((img.height as f32 * scale).round() as u32).max(1);
    let src = images::ImageRef::new(img.width, img.height, &data, PixelType::U8x4).ok()?;
    let mut dst = images::Image::new(nw, nh, PixelType::U8x4);
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear)).use_alpha(false);
    Resizer::new().resize(&src, &mut dst, &options).ok()?;
    Some(Bgra { width: nw, height: nh, data: dst.into_vec() })
}

/// The words of a picture, read once by each language at one size: for searching, where one wrong letter does less harm than a slow PC.
pub fn skim(img: &Bgra) -> Result<String, OcrError> {
    let engines = engines(None)?;
    let max_side = OcrEngine::MaxImageDimension().unwrap_or(2600);
    let read = read_at(&engines, img, read_scale(img.width, img.height, max_side));
    let mut error = None;
    let texts: Vec<String> = read.into_iter().filter_map(|t| t.map_err(|e| error = Some(e)).ok()).map(|t| t.all()).collect();
    match error {
        Some(e) if texts.is_empty() => Err(e),
        _ => Ok(texts.join("\n")),
    }
}

/// Reads the text of a picture (B G R A, top row first). Blocks for tens to hundreds of milliseconds: a worker thread only.
pub fn recognize(img: &Bgra) -> Result<Text, OcrError> {
    recognize_in(img, None)
}

fn recognize_in(img: &Bgra, only: Option<&str>) -> Result<Text, OcrError> {
    if img.width == 0 || img.height == 0 || img.data.len() != img.width as usize * img.height as usize * 4 {
        return Err(OcrError::Failed("the picture is not the size it says".into()));
    }
    ensure_apartment();
    let engines = engines(only)?;
    // (one colour: there is nothing to read)
    let Some((cut, left, top)) = framed(img) else { return Ok(Text { spaced: true, ..Text::default() }) };
    let cut = stronger(&cut).unwrap_or(cut);
    let each = read_each(&engines, &cut, 1.0)?;
    let mut text = reading::mixed(each.into_iter().map(|(t, latin)| (reading::agreed(t), latin)).collect());
    if cut.width <= SHORT * cut.height && text.lines.len() < 2 {
        // a short word by itself is often not seen as text ("تم", "OK"), or read wrong: standing three times in a row it is read
        let short = read_short(&engines, &cut)?;
        if !short.is_empty() {
            text = short;
        }
    }
    read_large(&engines, &cut, &mut text)?;
    read_unread(&engines, &cut, &mut text);
    read_dropped_starts(&engines, &cut, &mut text);
    read_dropped_ends(&engines, &cut, &mut text);
    reading::small_letters(&mut text.lines);
    layout::laid_out(&mut text);
    let latin: Vec<String> = engines.iter().map(tag_of).filter(|t| reading::latin_language(t)).collect();
    layout::mark_doubt(&mut text, latin.iter().all(|t| t.to_ascii_lowercase().starts_with("en")));
    for w in text.lines.iter_mut().flatten() {
        w.x += left as f32;
        w.y += top as f32;
    }
    Ok(text)
}

/// Text on a plain ground made black on white: pale grey text is read with several times the mistakes of black text. Each pixel is as
/// dark as it is far from the ground (the first pixel), the farthest ones black. `None` when the text is strong already, or when the
/// ground is not plain (a photo, a gradient): its own shades would become ink.
fn stronger(img: &Bgra) -> Option<Bgra> {
    let ground: [u8; 4] = img.data.get(..4)?.try_into().ok()?;
    let far = |px: &[u8]| px[..3].iter().zip(ground).map(|(a, b)| u32::from(a.abs_diff(b))).sum::<u32>() / 3;
    let mut count = [0usize; 256];
    img.data.chunks_exact(4).for_each(|px| count[far(px) as usize] += 1);
    let all = img.data.len() / 4;
    if count[..=6].iter().sum::<usize>() * 2 < all {
        return None;
    }
    // (the darkest hundredth of what is not ground: one odd pixel does not decide)
    let ink = all - count[..=6].iter().sum::<usize>();
    let mut left = ink / 100;
    let most = (7..256).rev().find(|&d| {
        let enough = count[d] > left;
        left = left.saturating_sub(count[d]);
        enough
    })? as u32;
    if most > STRONG {
        return None;
    }
    let data = img.data.chunks_exact(4).flat_map(|px| {
        let v = 255 - (far(px) * 255 / most).min(255) as u8;
        [v, v, v, 255]
    });
    Some(Bgra { width: img.width, height: img.height, data: data.collect() })
}

/// Text this far from its ground (of 255) is read well as it is.
const STRONG: u32 = 170;

/// The empty space left around the text. With much of it (a word in a wide area) the engine finds no text at all, and with none (an
/// area drawn close to the letters) it reads them worse.
const FRAME: u32 = 10;
/// How many times wider than high a picture may be to be taken for a short word.
const SHORT: u32 = 6;

/// The picture without the empty space around what is on it, but for [`FRAME`] pixels, and where its corner is on the given one. Empty
/// is what has the colour of the first pixel. `None` when that is all of it.
fn framed(img: &Bgra) -> Option<(Bgra, i32, i32)> {
    let (w, h) = (img.width as usize, img.height as usize);
    let empty: [u8; 4] = img.data.get(..4)?.try_into().ok()?;
    let is_empty = |px: &[u8]| px.iter().zip(empty).all(|(a, b)| a.abs_diff(b) <= 12);
    let (mut x0, mut x1, mut y0, mut y1) = (w, 0, h, 0);
    for (y, row) in img.data.chunks_exact(w * 4).enumerate() {
        let Some(first) = row.chunks_exact(4).position(|px| !is_empty(px)) else { continue };
        let last = row.chunks_exact(4).rposition(|px| !is_empty(px)).unwrap_or(first);
        (x0, x1, y0, y1) = (x0.min(first), x1.max(last), y0.min(y), y);
    }
    if x0 > x1 {
        return None;
    }
    let f = FRAME as usize;
    let (cw, ch) = (x1 - x0 + 1, y1 - y0 + 1);
    let (nw, nh) = (cw + 2 * f, ch + 2 * f);
    let mut data = empty.repeat(nw * nh);
    for y in 0..ch {
        let from = ((y0 + y) * w + x0) * 4;
        let to = ((f + y) * nw + f) * 4;
        data[to..to + cw * 4].copy_from_slice(&img.data[from..from + cw * 4]);
    }
    Some((Bgra { width: nw as u32, height: nh as u32, data }, x0 as i32 - FRAME as i32, y0 as i32 - FRAME as i32))
}

/// The picture (from [`framed`]) three times in a row, `apart` pixels between them beside the frames.
fn three_times(img: &Bgra, apart: u32) -> Bgra {
    let apart = apart as usize;
    let gap = img.data[..4.min(img.data.len())].repeat(apart);
    let data = img.data.chunks_exact(img.width as usize * 4).flat_map(|row| [row, &gap].concat().repeat(3)).collect();
    Bgra { width: (img.width + apart as u32) * 3, height: img.height, data }
}

/// What was read of each of [`three_times`], with its place on one picture.
fn each_of_three(read: &Text, width: f32) -> [Text; 3] {
    [0.0, 1.0, 2.0].map(|i| {
        let mut lines = read.lines.clone();
        for line in &mut lines {
            line.retain(|w| ((w.x + w.w / 2.0) / width).floor() == i);
            line.iter_mut().for_each(|w| w.x -= i * width);
        }
        lines.retain(|l| !l.is_empty());
        Text { lines, spaced: read.spaced, ..Text::default() }
    })
}

/// A picture of a word or two, read as three in a row at every scale, close together and as far apart as words of its size stand:
/// eighteen readings of each engine to compare. (Words of a title's size are read as one word when they are close.)
fn short_readings(engines: &[OcrEngine], img: &Bgra) -> Result<Vec<(Vec<Text>, bool)>, OcrError> {
    let wide = (img.height + img.height / 5).saturating_sub(3 * FRAME);
    let gaps = if img.height as f32 > TALL { vec![wide] } else { vec![0, wide] };
    let mut each: Vec<(Vec<Text>, bool)> = Vec::new();
    for gap in gaps {
        let three = three_times(img, gap);
        let apart = three.width as f32 / 3.0;
        // (a word in a title's size is read smaller: letters some hundred pixels high are not read)
        for (i, (read, latin)) in read_each(engines, &three, (TALL / img.height as f32).min(1.0))?.into_iter().enumerate() {
            let read = read.iter().flat_map(|t| each_of_three(t, apart));
            match each.get_mut(i) {
                Some((all, _)) => all.extend(read),
                None => each.push((read.collect(), latin)),
            }
        }
    }
    Ok(each)
}

/// Letters higher than this (px) are too large for the engine at two to four times their size: it leaves letters out, or the line.
const LARGE: u32 = 56;
/// ... and more than this is a picture, not a line of text.
const LARGEST: u32 = 320;

/// The lines in a title's size are read again by themselves, smaller.
fn read_large(engines: &[OcrEngine], img: &Bgra, text: &mut Text) -> Result<(), OcrError> {
    for (top, bottom) in ink_rows(img).into_iter().filter(|(t, b)| (LARGE..=LARGEST).contains(&(b - t))).take(4) {
        let high = (bottom - top) as f32;
        let inside = |l: &[Word]| l.iter().any(|w| w.y + w.h / 2.0 >= top as f32 && w.y + w.h / 2.0 <= bottom as f32);
        // (many small lines that touch are not one large one)
        let old: Vec<usize> = (0..text.lines.len()).filter(|&l| inside(&text.lines[l])).collect();
        if old.len() > 3 || old.iter().flat_map(|&l| &text.lines[l]).any(|w| w.h > 0.0 && w.h < 0.25 * high && w.text.chars().count() > 3) {
            continue;
        }
        let Some((strip, left, over)) = part_of(img, 0.0, top as f32, img.width as f32, bottom as f32).and_then(|p| framed(&p)) else { continue };
        let each = read_each(engines, &strip, (TALL / 2.0 / high).min(1.0))?;
        let mut new = reading::mixed(each.into_iter().map(|(t, latin)| (reading::agreed(t), latin)).collect());
        if strip.width <= SHORT * strip.height {
            let short = read_short(engines, &strip)?;
            if reading::score(&short) > reading::score(&new) * 1.02 {
                new = short;
            }
        }
        let was = Text { lines: old.iter().map(|&l| text.lines[l].clone()).collect(), ..Text::default() };
        if reading::score(&new) < reading::score(&was) * 0.98 || new.is_empty() {
            continue;
        }
        for w in new.lines.iter_mut().flatten() {
            w.x += left as f32;
            w.y += (over + top as i32) as f32;
        }
        let at = old.first().copied().unwrap_or_else(|| text.lines.iter().position(|l| l.first().is_some_and(|w| w.y > top as f32)).unwrap_or(text.lines.len()));
        for l in old.into_iter().rev() {
            text.lines.remove(l);
        }
        text.lines.splice(at..at, new.lines);
    }
    Ok(())
}

/// How many pieces without a word on them are read by themselves. More of them: a picture with many icons or a photo.
const MOST_UNREAD: usize = 12;

/// Windows finds no text in a small piece that stands by itself: of a table it left out the cells "3 KB" and "7". Such a piece is read as
/// a short word is, and taken when that comes out the same most of the time (an icon does not).
fn read_unread(engines: &[OcrEngine], img: &Bgra, text: &mut Text) {
    let mut pieces = Vec::new();
    pieces_of(img, (0, 0, img.width, img.height), 0, &mut pieces);
    let covered = |p: &(u32, u32, u32, u32)| {
        text.words().any(|(_, w)| w.x < p.2 as f32 && w.x + w.w > p.0 as f32 && w.y < p.3 as f32 && w.y + w.h > p.1 as f32)
    };
    pieces.retain(|p| (6..=LARGE).contains(&(p.3 - p.1)) && (3..=8 * (p.3 - p.1)).contains(&(p.2 - p.0)) && !covered(p));
    if pieces.is_empty() || pieces.len() > MOST_UNREAD {
        return;
    }
    let mut found = Vec::new();
    if let Some(pitch) = layout::pitch(&text.lines) {
        pieces.retain(|p| {
            let bracket = if (p.2 - p.0) as f32 <= 1.1 * pitch { layout::bracket(&ink_middles(img, p)) } else { None };
            found.extend(bracket.map(|c| {
                // (as wide as a character of this font, or it would not stand on the grid)
                let x = (p.0 + p.2) as f32 / 2.0 - pitch * 0.45;
                vec![Word { text: c.into(), x, y: p.1 as f32, w: pitch * 0.9, h: (p.3 - p.1) as f32, doubt: false }]
            }));
            bracket.is_none()
        });
    }
    for some in pieces.chunks(4) {
        found.extend(std::thread::scope(|s| {
            let all: Vec<_> = some.iter().map(|p| s.spawn(|| read_piece(engines, img, p))).collect();
            all.into_iter().filter_map(|t| t.join().unwrap_or(None)).collect::<Vec<_>>()
        }));
    }
    if found.is_empty() {
        return;
    }
    for line in found {
        let below = text.lines.iter().position(|l| l.first().is_some_and(|w| w.y > line[0].y + line[0].h / 2.0)).unwrap_or(text.lines.len());
        text.lines.insert(below, line);
    }
    text.lines = reading::joined(std::mem::take(&mut text.lines));
    text.lines.iter_mut().for_each(|l| reading::in_reading_order(l));
}

/// The middle of what is on each row of a piece, from its left edge.
fn ink_middles(img: &Bgra, p: &(u32, u32, u32, u32)) -> Vec<f32> {
    let mut last = 0.0;
    (p.1..p.3)
        .map(|y| {
            let far = |x: u32| img.data[((y * img.width + x) * 4) as usize..][..3].iter().zip(&img.data[..3]).map(|(a, b)| f32::from(a.abs_diff(*b))).sum::<f32>();
            let (sum, all) = (p.0..p.2).fold((0.0, 0.0), |(s, a), x| (s + far(x) * (x - p.0) as f32, a + far(x)));
            if all > 0.0 {
                last = sum / all;
            }
            last
        })
        .collect()
}

/// The end of a line that is left out ("Ctrl" of "Ctrl+A"): there are letters behind its last word and no word on them. That word is read
/// again by itself, up to where they end, and taken when it is the same with more behind it.
fn read_dropped_ends(engines: &[OcrEngine], img: &Bgra, text: &mut Text) {
    let mut ends = Vec::new();
    for (l, line) in text.lines.iter().enumerate() {
        let Some(last) = line.last().filter(|w| !reading::is_right_to_left(&w.text) && w.h <= LARGE as f32) else { continue };
        if line.iter().any(|w| w.x > last.x) {
            continue;
        }
        let Some(end) = dropped_start(img, text, last) else { continue };
        ends.push((l, last.clone(), end));
    }
    ends.truncate(MOST_STARTS);
    for some in ends.chunks(4) {
        let new: Vec<(usize, Option<Vec<Word>>)> = std::thread::scope(|s| {
            let piece = |w: &Word, end: f32| ((w.x - 2.0).max(0.0) as u32, (w.y - w.h * 0.3).max(0.0) as u32, (end + 2.0) as u32, (w.y + w.h * 1.3) as u32);
            let all: Vec<_> = some.iter().map(|(l, last, end)| (*l, s.spawn(move || read_piece(engines, img, &piece(last, *end))))).collect();
            all.into_iter().map(|(l, t)| (l, t.join().unwrap_or(None))).collect()
        });
        for (l, words) in new {
            let Some(words) = words else { continue };
            let Some(last) = text.lines[l].last() else { continue };
            let all: String = words.iter().map(|w| w.text.as_str()).collect();
            if all.len() > last.text.len() && all.starts_with(last.text.as_str()) {
                text.lines[l].pop();
                text.lines[l].extend(words);
            }
        }
    }
}

fn read_piece(engines: &[OcrEngine], img: &Bgra, p: &(u32, u32, u32, u32)) -> Option<Vec<Word>> {
    let (strip, left, top) = framed(&part_of(img, p.0 as f32, p.1 as f32, p.2 as f32, p.3 as f32)?)?;
    let each = short_readings(engines, &strip).ok()?;
    let mut best: Option<(usize, Text)> = None;
    for (readings, _) in each {
        for t in &readings {
            let times = readings.iter().filter(|o| o.all() == t.all()).count();
            if !t.is_empty() && times * 5 >= readings.len() * 2 && best.as_ref().is_none_or(|b| times > b.0) {
                best = Some((times, t.clone()));
            }
        }
    }
    let (_, text) = best?;
    let all = text.all();
    // (a ring is an "O", a line an "l": one letter is taken for an icon)
    let good = text.lines.len() == 1 && (all == "{" || all == "}" || text.words().all(|(_, w)| w.text.split('+').all(|p| reading::likeness(p) >= 0.5)) && (all.chars().count() > 1 || all.contains(|c: char| ('2'..='9').contains(&c))));
    let mut line = text.lines.into_iter().next().filter(|_| good)?;
    line.iter_mut().for_each(|w| {
        w.x += left as f32 + p.0 as f32;
        w.y += top as f32 + p.1 as f32;
    });
    Some(line)
}

/// Cuts a part of the picture at its empty rows and columns into the pieces that stand apart (left, top, right, bottom).
fn pieces_of(img: &Bgra, part: (u32, u32, u32, u32), depth: usize, out: &mut Vec<(u32, u32, u32, u32)>) {
    let (l, t, r, b) = part;
    let Some(empty) = img.data.get(..4).map(<[u8]>::to_vec) else { return };
    let ink = |x: u32, y: u32| img.data[((y * img.width + x) * 4) as usize..][..4].iter().zip(&empty).any(|(a, b)| a.abs_diff(*b) > 40);
    // the bands of ink among `n` rows or columns that are more than `apart` from each other
    let bands = |n: std::ops::Range<u32>, apart: u32, has: &dyn Fn(u32) -> bool| {
        let mut bands: Vec<(u32, u32)> = Vec::new();
        for i in n.filter(|&i| has(i)) {
            match bands.last_mut() {
                Some(band) if i - band.1 <= apart => band.1 = i + 1,
                _ => bands.push((i, i + 1)),
            }
        }
        bands
    };
    for (t, b) in bands(t..b, 1, &|y| (l..r).any(|x| ink(x, y))) {
        let columns = bands(l..r, ((b - t) * 3 / 5).max(4), &|x| (t..b).any(|y| ink(x, y)));
        for &(l, r) in &columns {
            if columns.len() > 1 && depth < 6 { pieces_of(img, (l, t, r, b), depth + 1, out) } else { out.push((l, t, r, b)) }
        }
    }
}

/// The rows of a picture (from [`framed`]) with something on them, from the first to the one after the last, for every band of them.
fn ink_rows(img: &Bgra) -> Vec<(u32, u32)> {
    let Some(empty) = img.data.get(..4).map(<[u8]>::to_vec) else { return Vec::new() };
    let mut bands: Vec<(u32, u32)> = Vec::new();
    for (y, row) in img.data.chunks_exact(img.width as usize * 4).enumerate() {
        if row.chunks_exact(4).any(|px| px.iter().zip(&empty).any(|(a, b)| a.abs_diff(*b) > 40)) {
            match bands.last_mut() {
                // (the dots over a letter may stand apart from it)
                Some(b) if y as u32 - b.1 <= (b.1 - b.0) / 12 => b.1 = y as u32 + 1,
                _ => bands.push((y as u32, y as u32 + 1)),
            }
        }
    }
    bands
}

/// What the [`short_readings`] agree on.
fn read_short(engines: &[OcrEngine], img: &Bgra) -> Result<Text, OcrError> {
    let each = short_readings(engines, img)?;
    let best = pick_best(each.iter().map(|(t, latin)| (reading::agreed(t.clone()), *latin)).collect());
    // (plain Latin letters are read by every engine: they all have a say)
    if best.is_empty() || !best.all().is_ascii() {
        return Ok(best);
    }
    Ok(reading::agreed(each.into_iter().flat_map(|(t, _)| t).collect()))
}

/// How high a picture of one line may be, frame included, to be read at the scales of [`read_scales`].
const TALL: f32 = 70.0;

/// How many lines at the most have their start read again.
const MOST_STARTS: usize = 12;

/// Windows sometimes leaves out the start of an Arabic line: "مرحبا بك" came out as "حبا بك", and "من فضلك" as "فضلك", at every size. The
/// letters are on the picture and no word covers them: there the start is read again by itself. What comes out is taken only when it
/// is the word that was read with more letters of its script before it, at several sizes (an icon beside the text is not a letter).
fn read_dropped_starts(engines: &[OcrEngine], img: &Bgra, text: &mut Text) {
    let engines: Vec<OcrEngine> = engines.iter().filter(|e| reading::right_to_left(&tag_of(e))).cloned().collect();
    let mut starts = Vec::new();
    for (l, line) in text.lines.iter().enumerate() {
        let Some(first) = line.first().filter(|w| reading::is_right_to_left(&w.text)) else { continue };
        let Some(end) = dropped_start(img, text, first) else { continue };
        starts.push((l, first.clone(), end));
    }
    starts.truncate(MOST_STARTS);
    // (a few lines at a time: each is read many times)
    for some in starts.chunks(4) {
        let new: Vec<(usize, Option<Vec<Word>>)> = std::thread::scope(|s| {
            let all: Vec<_> = some.iter().map(|(l, first, end)| (*l, s.spawn(|| start_again(&engines, img, first, *end)))).collect();
            all.into_iter().map(|(l, t)| (l, t.join().unwrap_or(None))).collect()
        });
        for (l, words) in new {
            if let Some(words) = words {
                text.lines[l].splice(..1, words);
            }
        }
    }
}

/// The start of a line read again, from the left edge of its `first` word to the `end` of the letters.
fn start_again(engines: &[OcrEngine], img: &Bgra, first: &Word, end: f32) -> Option<Vec<Word>> {
    let pad = first.h * 0.25;
    let strip = part_of(img, first.x - 2.0, first.y - pad, end + 2.0, first.y + first.h + pad)?;
    let (strip, ..) = framed(&strip)?;
    let again: Vec<Text> = short_readings(engines, &strip).ok()?.into_iter().flat_map(|(t, _)| t).collect();
    let again = reading::start_read_again(&first.text, &again)?;
    // the new words share the place from the old one's left edge to the end of the letters, by their widths, from the right
    let whole = end - first.x;
    let widths: f32 = again.lines[0].iter().map(|w| w.w).sum();
    let mut right = end;
    let words = again.lines[0].iter().map(|w| {
        let wide = whole * w.w / widths.max(1.0);
        right -= wide;
        Word { text: w.text.clone(), x: right, w: wide, ..*first }
    });
    Some(words.collect())
}

/// How far to the right the letters go on beyond a line's `first` word without a word on them, when that is more than the edge of a
/// letter. Up to a gap as wide as the line is high, or to another word.
fn dropped_start(img: &Bgra, text: &Text, first: &Word) -> Option<f32> {
    let (w, h) = (img.width as usize, img.height as usize);
    let empty: [u8; 4] = img.data.get(..4)?.try_into().ok()?;
    let (y0, y1) = ((first.y.max(0.0) as usize).min(h), ((first.y + first.h).ceil().max(0.0) as usize).min(h));
    let start = first.x + first.w;
    // (another line's words to the right: a second column)
    let limit = text.words().map(|(_, o)| o).filter(|o| o.x >= start && o.y < first.y + first.h && o.y + o.h > first.y).map(|o| o.x).fold(w as f32, f32::min);
    let mut end = start;
    for x in start.ceil().max(0.0) as usize..(limit.max(0.0) as usize).min(w) {
        if x as f32 - end > first.h {
            break;
        }
        let ink = (y0..y1).any(|y| img.data[(y * w + x) * 4..][..4].iter().zip(empty).any(|(a, b)| a.abs_diff(b) > 60));
        if ink {
            end = x as f32 + 1.0;
        }
    }
    (end - start > 0.4 * first.h && end - start < 8.0 * first.h).then_some(end)
}

/// A part of a picture, cut to it.
fn part_of(img: &Bgra, l: f32, t: f32, r: f32, b: f32) -> Option<Bgra> {
    let at = |v: f32, most: u32| v.max(0.0).round().min(most as f32) as usize;
    let (l, t, r, b) = (at(l, img.width), at(t, img.height), at(r, img.width), at(b, img.height));
    if l >= r || t >= b {
        return None;
    }
    let w = img.width as usize;
    let data = (t..b).flat_map(|y| &img.data[(y * w + l) * 4..(y * w + r) * 4]).copied().collect();
    Some(Bgra { width: (r - l) as u32, height: (b - t) as u32, data })
}

/// The best of the engines' readings, each with whether its language is a Latin one.
fn pick_best(readings: Vec<(Text, bool)>) -> Text {
    reading::best(readings).unwrap_or_default()
}

/// The picture read by every engine at every scale, times `by`: for each engine its readings, and whether its language is a Latin one.
fn read_each(engines: &[OcrEngine], img: &Bgra, by: f32) -> Result<Vec<(Vec<Text>, bool)>, OcrError> {
    let max_side = OcrEngine::MaxImageDimension().unwrap_or(2600);
    // Every size and every language at the same time: one after another a small area took more than a second.
    let answers: Vec<Vec<Result<Text, OcrError>>> = std::thread::scope(|s| {
        let sizes: Vec<_> = read_scales(img.width, img.height, max_side).into_iter().map(|scale| s.spawn(move || read_at(engines, img, scale * by))).collect();
        sizes.into_iter().map(|t| t.join().unwrap_or_else(|_| vec![Err(OcrError::Failed("a reading thread ended".into()))])).collect()
    });
    let mut each: Vec<(Vec<Text>, bool)> = engines.iter().map(|e| (Vec::new(), reading::latin_language(&tag_of(e)))).collect();
    let mut failed = None;
    for size in answers {
        for (answer, (readings, _)) in size.into_iter().zip(&mut each) {
            match answer {
                Ok(t) => readings.push(t),
                Err(e) => {
                    log::warn!("{e}");
                    failed = Some(e);
                }
            }
        }
    }
    // (one language that fails does not take the others' readings away)
    if each.iter().all(|(t, _)| t.is_empty()) { Err(failed.unwrap_or(OcrError::NoLanguage)) } else { Ok(each) }
}

/// The picture read at one size by every engine, in their order.
fn read_at(engines: &[OcrEngine], img: &Bgra, scale: f32) -> Vec<Result<Text, OcrError>> {
    ensure_apartment();
    let bitmap = (|| {
        let pixels = prepared(img, scale).ok_or_else(|| OcrError::Failed("the picture could not be resized".into()))?;
        let writer = DataWriter::new()?;
        writer.WriteBytes(&pixels.data)?;
        let buffer = writer.DetachBuffer()?;
        Ok(SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, pixels.width as i32, pixels.height as i32)?)
    })();
    let bitmap = match bitmap {
        Ok(b) => b,
        Err(e) => return vec![Err(e)],
    };
    std::thread::scope(|s| {
        let all: Vec<_> = engines
            .iter()
            .map(|engine| {
                let bitmap = &bitmap;
                s.spawn(move || {
                    ensure_apartment();
                    // (an engine of its own: one engine that reads two pictures at the same time reads both worse)
                    let own = OcrEngine::TryCreateFromLanguage(&engine.RecognizerLanguage()?)?;
                    read_with(&own, bitmap, scale)
                })
            })
            .collect();
        all.into_iter().map(|t| t.join().unwrap_or_else(|_| Err(OcrError::Failed("a reading thread ended".into())))).collect()
    })
}

/// The tag of an engine's language.
fn tag_of(engine: &OcrEngine) -> String {
    engine.RecognizerLanguage().and_then(|l| l.LanguageTag()).map(|t| t.to_string()).unwrap_or_default()
}

/// The picture as one language's engine reads it.
fn read_with(engine: &OcrEngine, bitmap: &SoftwareBitmap, scale: f32) -> Result<Text, OcrError> {
    let tag = tag_of(engine);
    let (spaced, right_to_left) = (spaced_language(&tag), reading::right_to_left(&tag));
    let result = engine.RecognizeAsync(bitmap)?.join()?;
    let mut lines = Vec::new();
    for line in result.Lines()? {
        let mut words = Vec::new();
        for word in line.Words()? {
            let r = word.BoundingRect()?;
            // (the boxes come back in the pixels that were read: back to the picture's own)
            let text = word.Text()?.to_string();
            let text = reading::known_mistake(if right_to_left { reading::sign_at_its_end(text) } else { text });
            words.push(Word { text, x: r.X / scale, y: r.Y / scale, w: r.Width / scale, h: r.Height / scale, doubt: false });
        }
        if !words.is_empty() {
            lines.push(words);
        }
    }
    let mut lines = reading::joined(lines);
    lines.iter_mut().for_each(|l| reading::in_reading_order(l));
    Ok(Text { lines, spaced, ..Text::default() })
}

/// [`recognize`] for an encoded picture (a PNG from the clipboard or a snip).
pub fn recognize_encoded(bytes: &[u8]) -> Result<Text, OcrError> {
    recognize(&decoded(bytes)?)
}

/// The pixels of an encoded picture.
pub fn decoded(bytes: &[u8]) -> Result<Bgra, OcrError> {
    let img = image::load_from_memory(bytes).map_err(|e| OcrError::Failed(e.to_string()))?.into_rgba8();
    let (width, height) = img.dimensions();
    let mut data = img.into_raw();
    for px in data.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    Ok(Bgra { width, height, data })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str, x: f32, y: f32) -> Word {
        Word { text: text.into(), x, y, w: 40.0, h: 12.0, doubt: false }
    }

    fn sample(spaced: bool) -> Text {
        Text {
            lines: vec![
                vec![word("Bonjour", 10.0, 10.0), word("le", 60.0, 10.0), word("monde", 110.0, 10.0)],
                vec![word("Deuxième", 10.0, 30.0), word("ligne", 60.0, 30.0)],
            ],
            spaced,
            ..Text::default()
        }
    }

    #[test]
    fn a_selection_reads_in_order_whichever_way_it_was_dragged_with_one_line_per_line() {
        let t = sample(true);
        assert_eq!(t.between((0, 1), (1, 0)), "le monde\r\nDeuxième");
        assert_eq!(t.between((1, 0), (0, 1)), "le monde\r\nDeuxième");
        assert_eq!(t.between((0, 2), (0, 2)), "monde");
        assert_eq!(t.all(), "Bonjour le monde\r\nDeuxième ligne");
        assert_eq!(t.bounds(), Some(((0, 0), (1, 1))));
        assert!(Text::is_between((0, 2), (1, 0), (0, 1)));
        assert!(!Text::is_between((1, 1), (0, 1), (1, 0)));
    }

    #[test]
    fn words_of_languages_without_spaces_are_joined_without_them() {
        let t = Text { lines: vec![vec![word("日", 0.0, 0.0), word("本", 40.0, 0.0), word("語", 80.0, 0.0)]], ..Text::default() };
        assert_eq!(t.all(), "日本語");
        assert!(!spaced_language("ja"));
        assert!(!spaced_language("zh-Hans-CN"));
        assert!(spaced_language("fr-FR"));
        assert!(spaced_language("tr"));
        assert!(spaced_language(""));
    }

    #[test]
    fn nothing_read_is_empty_and_selects_nothing() {
        let t = Text { spaced: true, ..Text::default() };
        assert!(t.is_empty());
        assert_eq!(t.bounds(), None);
        assert_eq!(t.all(), "");
        assert_eq!(t.nearest(0.0, 0.0), None);
    }

    #[test]
    fn the_word_under_the_pointer_and_the_nearest_one() {
        let t = sample(true);
        assert_eq!(t.word_under(70.0, 15.0, 0.0), Some((0, 1)));
        // between two lines, in no word: only with a margin
        assert_eq!(t.word_under(70.0, 25.0, 0.0), None);
        assert_eq!(t.word_under(70.0, 25.0, 4.0), Some((0, 1)));
        // far right of the second line: the last word of that line, though a word of the first one is closer
        assert_eq!(t.nearest(400.0, 36.0), Some((1, 1)));
        // between the lines: the line nearer to the point
        assert_eq!(t.nearest(70.0, 25.0), Some((0, 1)));
        assert_eq!(t.nearest(70.0, 28.0), Some((1, 1)));
        // above everything: the first line
        assert_eq!(t.nearest(0.0, -50.0), Some((0, 0)));
        assert_eq!(t.word_under(400.0, 36.0, 4.0), None);
    }

    #[test]
    fn small_pictures_are_read_larger_and_large_ones_smaller() {
        assert_eq!(read_scale(600, 200, 10_000), 2.5);
        assert_eq!(read_scale(1600, 300, 10_000), 2.5);
        assert_eq!(read_scale(2000, 1000, 10_000), 2.0);
        assert_eq!(read_scale(4000, 3000, 10_000), 1.0);
        assert_eq!(read_scale(6000, 3000, 10_000), 1.0);
        assert_eq!(read_scale(5200, 1000, 2600), 0.5);
        // a small picture is not made larger than the engine takes
        assert_eq!(read_scale(1000, 100, 1500), 1.5);
        assert_eq!(read_scale(1500, 100, 1500), 1.0);
        assert_eq!(read_scale(0, 0, 0), 1.0);
    }

    #[test]
    fn see_through_pixels_are_laid_on_white() {
        let img = Bgra { width: 2, height: 1, data: vec![0, 0, 0, 0, 10, 20, 30, 255] };
        let p = prepared(&img, 1.0).unwrap();
        assert_eq!(p.data, vec![255, 255, 255, 255, 10, 20, 30, 255]);
        let half = Bgra { width: 1, height: 1, data: vec![0, 0, 0, 128] };
        assert_eq!(prepared(&half, 1.0).unwrap().data, vec![127, 127, 127, 255]);
        let big = prepared(&img, 2.0).unwrap();
        assert_eq!((big.width, big.height, big.data.len()), (4, 2, 32));
    }

    #[test]
    fn the_empty_space_around_the_text_goes_but_for_a_frame() {
        // a white picture of 100 by 60 with a black block of 3 by 2 at (40, 30)
        let mut data = vec![255u8; 100 * 60 * 4];
        for (x, y) in [(40, 30), (41, 30), (42, 30), (40, 31), (41, 31), (42, 31)] {
            data[(y * 100 + x) * 4..][..3].fill(0);
        }
        let (cut, left, top) = framed(&Bgra { width: 100, height: 60, data }).unwrap();
        assert_eq!((cut.width, cut.height, left, top), (23, 22, 30, 20));
        let black: Vec<usize> = cut.data.chunks_exact(4).enumerate().filter(|(_, px)| px[0] == 0).map(|(i, _)| i).collect();
        assert_eq!(black, [240, 241, 242, 263, 264, 265], "row 10 and 11, from column 10");
        // text that touches the edge gets a frame too
        let mut data = vec![255u8; 4 * 2 * 4];
        data[4..8].fill(0);
        let (cut, left, top) = framed(&Bgra { width: 4, height: 2, data }).unwrap();
        assert_eq!((cut.width, cut.height, left, top), (21, 21, -9, -10));
        // one colour, and nearly one colour
        assert!(framed(&Bgra { width: 9, height: 9, data: vec![200; 9 * 9 * 4] }).is_none());
        assert!(framed(&Bgra { width: 1, height: 2, data: vec![200, 200, 200, 255, 205, 200, 200, 255] }).is_none());
    }

    #[test]
    fn a_word_read_three_times_is_one_word_at_its_own_place() {
        let img = Bgra { width: 2, height: 2, data: (0..16).collect() };
        let three = three_times(&img, 0);
        assert_eq!((three.width, three.height, three.data.len()), (6, 2, 48));
        assert_eq!(&three.data[..16], [0, 1, 2, 3, 4, 5, 6, 7, 0, 1, 2, 3, 4, 5, 6, 7]);
        // a large one: the three stand apart by more than the frame
        let big = three_times(&Bgra { width: 50, height: 100, data: vec![9; 50 * 100 * 4] }, 90);
        assert_eq!((big.width, big.data.len()), ((50 + 90) * 3, 140 * 3 * 100 * 4));
        let read = Text { lines: vec![vec![word("a", 10.0, 0.0), word("b", 110.0, 0.0), word("c", 210.0, 0.0)]], spaced: true, ..Text::default() };
        let each = each_of_three(&read, 100.0);
        assert_eq!(each.each_ref().map(Text::all), ["a", "b", "c"]);
        assert!(each.iter().all(|t| t.lines[0][0].x == 10.0));
        assert!(each_of_three(&Text::default(), 100.0).iter().all(Text::is_empty));
    }

    #[test]
    fn letters_beyond_the_first_word_are_a_dropped_start() {
        // white, 200 by 40, with black columns; the word that was read stands at 50 to 90, 12 high
        let img = |ink: &[std::ops::Range<usize>]| {
            let mut data = vec![255u8; 200 * 40 * 4];
            for x in ink.iter().cloned().flatten() {
                data[(15 * 200 + x) * 4..][..3].fill(0);
            }
            Bgra { width: 200, height: 40, data }
        };
        let first = word("حبا", 50.0, 10.0);
        let alone = Text { lines: vec![vec![first.clone()]], spaced: true, ..Text::default() };
        assert_eq!(dropped_start(&img(&[50..90]), &alone, &first), None);
        assert_eq!(dropped_start(&img(&[50..93]), &alone, &first), None, "the edge of a letter");
        assert_eq!(dropped_start(&img(&[50..90, 92..104]), &alone, &first), Some(104.0));
        assert_eq!(dropped_start(&img(&[50..90, 110..120]), &alone, &first), None, "too far away to be of the line");
        // another column's word is not a start
        let two = Text { lines: vec![vec![first.clone()], vec![word("ب", 92.0, 10.0)]], spaced: true, ..Text::default() };
        assert_eq!(dropped_start(&img(&[50..90, 92..130]), &two, &first), None);
        // ink on another line does not count, nor a word at the very edge
        let low = word("حبا", 50.0, 25.0);
        assert_eq!(dropped_start(&img(&[50..90, 92..104]), &alone, &low), None);
        assert_eq!(dropped_start(&img(&[]), &alone, &word("ا", 190.0, 35.0)), None);
    }

    #[test]
    fn pale_text_is_made_black_on_white_and_strong_text_or_a_photo_is_left() {
        // 100 pixels of which 10 are ink and 5 the edge of a letter
        let img = |ground: u8, ink: u8, edge: u8| {
            let shade = |i: usize| if i < 85 { ground } else if i < 95 { ink } else { edge };
            Bgra { width: 100, height: 1, data: (0..100).flat_map(|i| [shade(i), shade(i), shade(i), 255]).collect() }
        };
        let shades = |b: Option<Bgra>| b.map(|b| [b.data[0], b.data[90 * 4], b.data[97 * 4]]);
        assert_eq!(shades(stronger(&img(240, 140, 190))), Some([255, 0, 128]));
        assert_eq!(shades(stronger(&img(30, 130, 80))), Some([255, 0, 128]), "dark ones too, as black on white");
        assert!(stronger(&img(255, 0, 128)).is_none(), "strong already");
        assert!(stronger(&img(200, 200, 200)).is_none(), "one colour");
        let photo = Bgra { width: 100, height: 1, data: (0..100u8).flat_map(|i| [i, i, i, 255]).collect() };
        assert!(stronger(&photo).is_none());
    }

    #[test]
    fn a_picture_falls_into_the_pieces_that_stand_apart() {
        // two cells beside each other, and one under the first
        let mut data = vec![255u8; 200 * 60 * 4];
        for (l, t, r, b) in [(10, 10, 40, 20), (100, 12, 130, 20), (10, 40, 30, 50)] {
            for (x, y) in (t..b).flat_map(|y| (l..r).map(move |x| (x, y))) {
                data[(y * 200 + x) * 4..][..3].fill(0);
            }
        }
        let img = Bgra { width: 200, height: 60, data };
        let mut pieces = Vec::new();
        pieces_of(&img, (0, 0, 200, 60), 0, &mut pieces);
        assert_eq!(pieces, [(10, 10, 40, 20), (100, 12, 130, 20), (10, 40, 30, 50)]);
        assert_eq!(ink_rows(&img), [(10, 20), (40, 50)]);
        let empty = Bgra { width: 3, height: 3, data: vec![7; 36] };
        let mut none = Vec::new();
        pieces_of(&empty, (0, 0, 3, 3), 0, &mut none);
        assert!(none.is_empty() && ink_rows(&empty).is_empty());
    }

    #[test]
    fn a_text_on_one_line() {
        assert_eq!(one_line("  fn a() {\r\n    b\tc\r\n}\r\n"), "fn a() { b c }");
        assert_eq!(one_line("今日は\r\n天気"), "今日は天気");
        assert_eq!([one_line(""), one_line("مرحبا\r\nبك")], ["", "مرحبا بك"]);
    }

    #[test]
    fn a_part_is_cut_to_the_picture() {
        let img = Bgra { width: 3, height: 2, data: (0..24).collect() };
        let part = part_of(&img, 1.0, 1.0, 9.0, 9.0).unwrap();
        assert_eq!((part.width, part.height, part.data), (2, 1, (16..24).collect()));
        assert!(part_of(&img, 3.0, 0.0, 9.0, 9.0).is_none() && part_of(&img, -5.0, -5.0, -1.0, 9.0).is_none());
    }

    #[test]
    fn a_small_picture_is_read_at_three_sizes_and_a_large_one_once() {
        assert_eq!(read_scales(800, 200, 10000), [2.0, 3.0, 4.0]);
        assert_eq!(read_scales(1300, 200, 10000), [2.0, 3.0]);
        assert_eq!(read_scales(1920, 1080, 10000), [read_scale(1920, 1080, 10000)]);
        assert_eq!(read_scales(800, 200, 2600), [2.0, 3.0], "an engine that takes less");
        assert_eq!(read_scales(20000, 10, 10000), [0.5]);
    }

    /// Draws `lines` in black Segoe UI on white, `size` pixels high, the way a screen shows text.
    fn drawn(lines: &[&str], size: f32) -> Bgra {
        use resvg::{tiny_skia, usvg};
        let (w, line_h) = (900u32, size * 1.6);
        let h = (line_h * lines.len() as f32 + size).ceil() as u32;
        let texts: String = lines
            .iter()
            .enumerate()
            .map(|(i, l)| format!(r#"<text x="12" y="{}" font-family="Segoe UI" font-size="{size}">{l}</text>"#, size + line_h * i as f32))
            .collect();
        let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}"><rect width="100%" height="100%" fill="white"/>{texts}</svg>"#);
        let tree = usvg::Tree::from_str(&svg, &usvg::Options::default(), &crate::look::decode::svg_resolvers()).unwrap();
        let mut pix = tiny_skia::Pixmap::new(w, h).unwrap();
        resvg::render(&tree, tiny_skia::Transform::identity(), &mut pix.as_mut());
        let mut data = pix.take();
        for px in data.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        Bgra { width: w, height: h, data }
    }

    /// Windows' own engine on text drawn here, at the size of a screen's text: runs only where an OCR language is installed (a build
    /// machine may have none).
    #[test]
    #[ignore = "needs an OCR language installed in Windows"]
    fn reads_screen_sized_text() {
        // (no "l" beside an "I": in Segoe UI the two are the same stroke, and the engine may take either for the other)
        let lines = ["Copy the text of a snip", "Invoice 2026-12-06 sum 1234.50"];
        let text = recognize(&drawn(&lines, 15.0)).unwrap();
        assert_eq!(text.lines.len(), 2, "{text:?}");
        assert_eq!(text.all(), lines.join("\r\n"));
        // the boxes are on the picture that was given, not on the larger one that was read
        let first = &text.lines[0][0];
        assert!(first.x >= 8.0 && first.x <= 16.0 && first.y >= 2.0 && first.y <= 15.0, "{first:?}");
    }

    /// Reads every PNG of the folder in `RF_OCR_DIR` and writes what came out beside it (`name.txt`): for trying real pictures.
    #[test]
    #[ignore = "needs a folder of pictures and an OCR language installed in Windows"]
    fn reads_a_folder_of_pictures() {
        let Some(dir) = std::env::var_os("RF_OCR_DIR") else { return };
        for f in std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "png")) {
            let started = std::time::Instant::now();
            let text = recognize_encoded(&std::fs::read(&f).unwrap()).unwrap();
            std::fs::write(f.with_extension("txt"), format!("{}\n{}", started.elapsed().as_millis(), text.all())).unwrap();
            let boxes: Vec<String> = text.words().map(|(at, w)| format!("{at:?} {} x{:.1} y{:.1} w{:.1} h{:.1}", w.text, w.x, w.y, w.w, w.h)).collect();
            std::fs::write(f.with_extension("box"), boxes.join("\n")).unwrap();
            let unsure: Vec<&str> = text.words().filter(|(_, w)| w.doubt).map(|(_, w)| w.text.as_str()).collect();
            std::fs::write(f.with_extension("doubt"), format!("{} {}\n{}", unsure.len(), text.doubtful().1, unsure.join("\n"))).unwrap();
        }
    }
}
