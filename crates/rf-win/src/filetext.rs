//! The text of a picture file or of the pages of a PDF, as Windows' text recognition reads it. A PDF is read as it looks, so a scanned
//! one works like any other. Blocks: a worker thread only.

use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::ocr::{self, OcrError};
use crate::thumbs::Bgra;

/// The longest side a picture is decoded at. (A long screenshot of a phone is 20,000 px high.)
const MAX_SIDE: u32 = 24_000;

/// Up to how many pixels a picture is read as it is: four bytes each, and more than once while it is made ready.
pub const MOST_PIXELS: u64 = 60_000_000;

/// The shorter side a picture is read at, at most: letters of a photo of 24 megapixels are too large for the engine, and it takes long.
const SHORT_SIDE: u32 = 2400;

/// A picture higher than this is read in strips: the engine would shrink it as a whole until its letters are too small.
const STRIP: u32 = 4000;

/// How sharp a PDF's page is drawn to be read: 200 dots to an inch, a page is 96 units of it. Not below or above these widths.
const PDF_SCALE: f32 = 200.0 / 96.0;
const PDF_WIDTH: Range<f32> = 1000.0..3600.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unread {
    NoLanguage,
    /// The PDF asks for a password.
    Password,
    Stopped,
    Failed(String),
}

impl From<OcrError> for Unread {
    fn from(e: OcrError) -> Self {
        if matches!(e, OcrError::NoLanguage) { Unread::NoLanguage } else { Unread::Failed(e.to_string()) }
    }
}

fn is_pdf(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

/// Whether [`read`] can be asked for the file, by its name.
pub fn readable(p: &Path) -> bool {
    is_pdf(p) || crate::fileactions::is_image(p)
}

/// Lays a see-through picture on white, or on black when what is drawn on it is light: a white logo on nothing has its letters too.
pub fn flat(mut img: Bgra) -> Bgra {
    let (mut light, mut all, mut clear) = (0u64, 0u64, false);
    for px in img.data.chunks_exact(4) {
        clear |= px[3] < 250;
        light += (u64::from(px[0]) + u64::from(px[1]) + u64::from(px[2])) / 3 * u64::from(px[3]);
        all += u64::from(px[3]);
    }
    if clear {
        let ground = if all > 0 && light / all > 170 { 0u32 } else { 255 };
        for px in img.data.chunks_exact_mut(4) {
            let a = u32::from(px[3]);
            px[..3].iter_mut().for_each(|c| *c = ((u32::from(*c) * a + ground * (255 - a)) / 255) as u8);
            px[3] = 255;
        }
    }
    img
}

/// A picture file's pixels, ready to be read.
pub fn picture(path: &Path, max_side: u32) -> Result<Bgra, Unread> {
    let decoded = crate::look::decode::decode_picture(path, max_side).map_err(|e| Unread::Failed(format!("{e:#}")))?;
    decoded.frames.into_iter().next().map(|(img, _)| flat(img)).ok_or_else(|| Unread::Failed("no picture in the file".into()))
}

/// The longest side a picture of this size is read with: a long screenshot whole, a giant scan smaller.
fn side_for((w, h): (u32, u32)) -> u32 {
    let pixels = u64::from(w) * u64::from(h);
    let long = w.max(h).min(MAX_SIDE);
    if pixels <= MOST_PIXELS { long.max(1) } else { ((f64::from(w.max(h)) * (MOST_PIXELS as f64 / pixels as f64).sqrt()) as u32).clamp(1, MAX_SIDE) }
}

/// The text of a picture of any size.
fn read_picture(img: Bgra, stop: &AtomicBool) -> Result<String, Unread> {
    let img = smaller(img);
    let cuts = cuts(&img);
    if cuts.len() < 3 {
        return Ok(ocr::read_screen(&img, None)?.all());
    }
    let row = img.width as usize * 4;
    let mut texts = Vec::new();
    for part in cuts.windows(2) {
        if stop.load(Ordering::Relaxed) {
            return Err(Unread::Stopped);
        }
        let strip = Bgra { width: img.width, height: part[1] - part[0], data: img.data[part[0] as usize * row..part[1] as usize * row].to_vec() };
        let text = ocr::read_screen(&strip, None)?.all();
        if !text.trim().is_empty() {
            texts.push(text);
        }
    }
    Ok(texts.join("\r\n"))
}

/// The picture with its shorter side at [`SHORT_SIDE`] or below.
fn smaller(img: Bgra) -> Bgra {
    let short = img.width.min(img.height);
    if short <= SHORT_SIDE {
        return img;
    }
    let to = |side: u32| ((u64::from(side) * u64::from(SHORT_SIDE) / u64::from(short)) as u32).max(1);
    let (w, h) = (to(img.width), to(img.height));
    use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer, images};
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear)).use_alpha(false);
    let mut out = images::Image::new(w, h, PixelType::U8x4);
    let done = images::ImageRef::new(img.width, img.height, &img.data, PixelType::U8x4).ok().and_then(|from| Resizer::new().resize(&from, &mut out, &options).ok());
    if done.is_some() { Bgra { width: w, height: h, data: out.into_vec() } } else { img }
}

/// Where a high picture is cut: rows with as little as possible in them, [`STRIP`] apart at most. The first is 0 and the last its height.
fn cuts(img: &Bgra) -> Vec<u32> {
    let mut at = vec![0];
    // (one a little higher than a strip stays whole)
    while img.height - at[at.len() - 1] > STRIP * 3 / 2 {
        let from = at[at.len() - 1];
        let busy = |y: &u32| {
            let row = &img.data[*y as usize * img.width as usize * 4..][..img.width as usize * 4];
            row.chunks_exact(4).zip(row.chunks_exact(4).skip(1)).map(|(a, b)| u64::from(a[1].abs_diff(b[1]))).sum::<u64>()
        };
        // (the middle of the lowest stretch of empty rows would be nicer; the last empty row does)
        let best = (from + STRIP * 3 / 4..from + STRIP).rev().min_by_key(busy).unwrap_or(from + STRIP);
        at.push(best);
    }
    at.push(img.height);
    at
}

/// The text of the file; of a PDF that of `pages` (from 0), or of all of them. `on_page` hears which one is read and how many there are.
pub fn read(path: &Path, pages: Option<Range<u32>>, stop: &AtomicBool, on_page: &mut dyn FnMut(u32, u32)) -> Result<String, Unread> {
    if !is_pdf(path) {
        // (one that does not say its size, a camera's own format: as large as those are)
        let size = crate::look::decode::dimensions(path);
        let side = size.map_or(8000, side_for);
        let giant = size.filter(|&(w, h)| u64::from(w) * u64::from(h) > MOST_PIXELS).and_then(|_| crate::look::decode::decode_giant(path, side));
        let img = giant.map_or_else(|| picture(path, side), |img| Ok(flat(img)))?;
        if stop.load(Ordering::Relaxed) {
            return Err(Unread::Stopped);
        }
        return read_picture(img, stop);
    }
    use crate::look::pdf::{Pdf, PdfError};
    let pdf = Pdf::open(path, None).map_err(|e| match e.downcast_ref::<PdfError>() {
        Some(PdfError::Password) => Unread::Password,
        _ => Unread::Failed(format!("{e:#}")),
    })?;
    let count = pdf.page_count();
    let pages = pages.map_or(0..count, |p| p.start.min(count)..p.end.min(count));
    let (first, wanted) = (pages.start, pages.len() as u32);
    let (mut texts, mut failed, mut read) = (Vec::new(), None, 0);
    for page in pages {
        if stop.load(Ordering::Relaxed) {
            return Err(Unread::Stopped);
        }
        on_page(page - first + 1, wanted);
        let img = pdf.page_size(page).and_then(|(w, _)| {
            let width = (w * PDF_SCALE).clamp(PDF_WIDTH.start, PDF_WIDTH.end) as u32;
            pdf.render_up_to(page, width, PDF_WIDTH.end as u32)
        });
        // (one broken page does not take the others away)
        match img.map_err(|e| Unread::Failed(format!("{e:#}"))).and_then(|img| Ok(ocr::read_screen(&img, None)?.all())) {
            Ok(t) => {
                read += 1;
                if !t.trim().is_empty() {
                    texts.push(t);
                }
            }
            Err(Unread::NoLanguage) => return Err(Unread::NoLanguage),
            Err(e) => {
                log::warn!("text of a file: page {}: {e:?}", page + 1);
                failed = Some(e);
            }
        }
    }
    match failed {
        Some(e) if read == 0 => Err(e),
        _ => Ok(texts.join("\r\n\r\n")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_and_pdfs_are_readable_by_name() {
        for yes in ["a.png", "A.JPG", "b.webp", "c.PDF", "d.heic"] {
            assert!(readable(Path::new(yes)), "{yes}");
        }
        for no in ["a.txt", "pdf", "a.pdf.exe", "", "a.mp4"] {
            assert!(!readable(Path::new(no)), "{no}");
        }
    }

    #[test]
    fn a_see_through_picture_gets_the_ground_its_ink_shows_on() {
        let img = |ink: [u8; 4]| Bgra { width: 2, height: 1, data: [ink, [0, 0, 0, 0]].concat() };
        assert_eq!(flat(img([0, 0, 0, 255])).data, [0, 0, 0, 255, 255, 255, 255, 255]);
        assert_eq!(flat(img([255, 255, 255, 255])).data, [255, 255, 255, 255, 0, 0, 0, 255]);
        let solid = Bgra { width: 1, height: 1, data: vec![9, 8, 7, 255] };
        assert_eq!(flat(solid).data, [9, 8, 7, 255]);
        assert_eq!(flat(Bgra { width: 1, height: 1, data: vec![0; 4] }).data, [255; 4], "nothing at all");
    }

    #[test]
    fn a_high_picture_is_cut_between_its_lines_and_a_large_one_made_smaller() {
        // lines of 30 rows with 10 empty ones between them
        let lines = |w: u32, h: u32| Bgra { width: w, height: h, data: (0..h).flat_map(|y| (0..w).flat_map(move |x| [if y % 40 < 30 && x % 2 == 0 { 0u8 } else { 255 }; 4])).collect() };
        let img = lines(20, 15_000);
        let at = cuts(&img);
        assert_eq!((at[0], at[at.len() - 1]), (0, 15_000));
        assert!(at.windows(2).all(|p| p[1] > p[0] && p[1] - p[0] <= STRIP * 3 / 2), "{at:?}");
        assert!(at[1..at.len() - 1].iter().all(|y| y % 40 >= 30), "{at:?}");
        assert_eq!(cuts(&lines(20, 5000)), [0, 5000]);
        let full = Bgra { width: 4, height: 9000, data: (0..9000u32 * 4).flat_map(|i| [(i % 2 * 255) as u8; 4]).collect() };
        assert!(cuts(&full).windows(2).all(|p| p[1] > p[0]), "no empty row at all");
        let small = smaller(Bgra { width: 6000, height: 4800, data: vec![200; 6000 * 4800 * 4] });
        assert_eq!((small.width, small.height, small.data.len()), (3000, 2400, 3000 * 2400 * 4));
        assert_eq!(smaller(lines(20, 9000)).height, 9000, "narrow and high: as it is");
    }

    #[test]
    fn a_giant_picture_is_not_taken_into_memory_whole() {
        assert_eq!([side_for((1080, 18_000)), side_for((6000, 4000)), side_for((1, 1)), side_for((0, 0))], [18_000, 6000, 1, 1]);
        assert_eq!(side_for((300, 40_000)), MAX_SIDE);
        for (w, h) in [(20_000u32, 20_000u32), (60_000, 3000), (u32::MAX, u32::MAX), (9000, 9000)] {
            let (side, long) = (side_for((w, h)), u64::from(w.max(h)));
            let short = u64::from(w.min(h)) * u64::from(side) / long;
            assert!(side >= 1 && u64::from(side) * short <= MOST_PIXELS, "{w} x {h}: {side}");
        }
    }

    #[test]
    fn a_missing_or_wrong_file_is_an_error() {
        let stop = AtomicBool::new(false);
        let dir = std::env::temp_dir().join(format!("rf-filetext-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["none.png", "bad.png", "none.pdf", "bad.pdf"] {
            let p = dir.join(name);
            if name.starts_with("bad") {
                std::fs::write(&p, b"this is no picture and no document").unwrap();
            }
            assert!(matches!(read(&p, None, &stop, &mut |_, _| {}), Err(Unread::Failed(_))), "{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `RF_TEXT_FILES=a;b`: reads real files and writes `<file>.read.txt`.
    #[test]
    fn reads_the_files_named() {
        let Some(files) = std::env::var_os("RF_TEXT_FILES") else { return };
        for f in std::env::split_paths(&files) {
            let start = std::time::Instant::now();
            let mut last = (0, 0);
            let text = read(&f, None, &AtomicBool::new(false), &mut |a, b| last = (a, b));
            println!("{} {last:?} {:?} {:?}", f.display(), start.elapsed(), text.as_ref().map(|t| t.chars().count()));
            let _ = std::fs::write(format!("{}.read.txt", f.display()), text.unwrap_or_default());
        }
    }
}
