//! The converter's work on this system: a picture file is decoded here (the image crate, then Windows' own codecs for HEIC, AVIF
//! and the like: `look::decode`) and written by `rf_convert` next to the original. Nothing is ever replaced, and the shell's
//! thumbnail is never taken for the picture (`decode_whole`).
//!
//! Many files run side by side on a few threads of their own: a decoded 24-megapixel photo is about 100 MB, and one thread a core
//! would ask for gigabytes at once.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use rayon::prelude::*;
use rf_convert::{Picture, PictureFormat, PictureOptions};

/// The source's EXIF note as the result is to carry it, when `options` ask for it and `format` holds one (JPEG, PNG, WebP).
fn exif_for(source: &Path, format: PictureFormat, options: &PictureOptions) -> Option<Vec<u8>> {
    if options.metadata == rf_convert::Metadata::Remove || !matches!(format, PictureFormat::Jpeg | PictureFormat::Png | PictureFormat::Webp) {
        return None;
    }
    rf_convert::read_exif(source).and_then(|raw| rf_convert::prepare_exif(&raw, options.metadata))
}

/// One picture: `source` decoded, written as `format` into the folder it is in. Gives the new file.
pub fn picture(source: &Path, format: PictureFormat, options: &PictureOptions) -> anyhow::Result<PathBuf> {
    let bytes = Opened::open(source, format, options)?.encode(format, options)?;
    let dir = source.parent().ok_or_else(|| anyhow::anyhow!("{} has no folder", source.display()))?;
    Ok(rf_convert::write_new(dir, &rf_convert::target_name(source, format.ext()), &bytes)?)
}

/// A picture read once, to be encoded as often as asked: the conversion does it one time, the preview of the convert window for every
/// change of the options, so that what it shows is what the conversion writes.
pub struct Opened {
    /// Where the camera's notes are read; `None` for what [`Opened::of_bytes`] read back.
    source: Option<PathBuf>,
    pixels: Pixels,
    /// All that is in the file was kept: every frame of an animation.
    whole: bool,
    /// The longest side a drawing (SVG) was drawn at.
    drawn_at: Option<u32>,
}

enum Pixels {
    /// 16 bits a channel.
    Deep(rf_convert::Deep),
    /// 8-bit RGBA: one frame, or those of an animation.
    Frames(Vec<rf_convert::Frame>),
}

impl Opened {
    /// Three ways in, by what the source is: a 16-bit PNG or TIFF going to PNG or TIFF stays 16-bit (the decoders below give 8 bits); an
    /// animation going to GIF, PNG or WebP keeps its frames; anything else is its first frame as 8-bit RGBA.
    pub fn open(source: &Path, format: PictureFormat, options: &PictureOptions) -> anyhow::Result<Opened> {
        crate::shell::ensure_com();
        if holds_deep(format)
            && let Some(deep) = rf_convert::read_deep(source)
        {
            return Ok(Opened { source: Some(source.to_path_buf()), pixels: Pixels::Deep(deep), whole: true, drawn_at: None });
        }
        // a camera RAW file whole, through Windows' codec, never from the preview inside it
        let ext = rf_convert::ext_of(source);
        let mut drawn_at = None;
        let decoded = if rf_convert::is_camera_raw(&ext) {
            crate::look::decode::decode_raw_whole(source)?
        } else if is_drawing(&ext) {
            // (a drawing has no size of its own in pixels: it is drawn at the size asked for, not made big and then small)
            let side = options.max_side.unwrap_or(u32::MAX);
            drawn_at = Some(side);
            crate::look::decode::decode_svg_whole(source, side)?
        } else {
            crate::look::decode::decode_whole(source)?
        };
        Ok(Opened { source: Some(source.to_path_buf()), drawn_at, ..Opened::of_decoded(decoded, wants_animation(format, options))? })
    }

    /// What a file with these bytes shows: its first frame. An `Err` too when Windows has no codec for it (AVIF and JPEG XL come from
    /// the Microsoft Store).
    pub fn of_bytes(bytes: &[u8]) -> anyhow::Result<Opened> {
        Opened::of_decoded(crate::look::decode::decode_bytes(bytes)?, false)
    }

    fn of_decoded(decoded: crate::look::decode::Decoded, animation: bool) -> anyhow::Result<Opened> {
        let whole = animation || decoded.frames.len() == 1;
        let frames: Vec<rf_convert::Frame> = decoded
            .frames
            .into_iter()
            .take(if animation { usize::MAX } else { 1 })
            .map(|(f, delay_ms)| {
                // (the decoders here give BGRA)
                let mut rgba = f.data;
                swap_red_and_blue(&mut rgba);
                // (at least 20 ms a frame in every format, whatever shorter time the original gives)
                rf_convert::Frame { width: f.width, height: f.height, rgba, delay_ms: delay_ms.max(20) }
            })
            .collect();
        anyhow::ensure!(!frames.is_empty(), "the picture has no frame");
        Ok(Opened { source: None, pixels: Pixels::Frames(frames), whole, drawn_at: None })
    }

    /// See [`rf_convert::Frame::keep_middle`].
    pub fn keep_middle(&mut self, size: (u32, u32)) {
        if let Pixels::Frames(frames) = &mut self.pixels {
            frames.iter_mut().for_each(|f| f.keep_middle(size));
        }
    }

    /// Whether [`Opened::open`] would read the same for these options: if not, the source has to be opened again.
    pub fn serves(&self, format: PictureFormat, options: &PictureOptions) -> bool {
        let deep = match self.pixels {
            Pixels::Deep(_) => holds_deep(format),
            // (only these can hold 16 bits, and whether this one does was not looked at if it was opened for another format)
            Pixels::Frames(_) => !holds_deep(format) || !self.source.as_ref().is_some_and(|s| matches!(rf_convert::ext_of(s).as_str(), "png" | "tif" | "tiff")),
        };
        deep && (self.whole || !wants_animation(format, options)) && self.drawn_at.is_none_or(|side| side == options.max_side.unwrap_or(u32::MAX))
    }

    /// The whole file of `format`, as the conversion writes it.
    pub fn encode(&self, format: PictureFormat, options: &PictureOptions) -> anyhow::Result<Vec<u8>> {
        let exif = self.source.as_ref().and_then(|s| exif_for(s, format, options));
        match &self.pixels {
            Pixels::Deep(deep) => rf_convert::encode_deep(deep, format, options, exif.as_deref()),
            Pixels::Frames(frames) if frames.len() > 1 && wants_animation(format, options) => rf_convert::encode_animation(frames, format, options),
            Pixels::Frames(frames) => {
                let f = &frames[0];
                rf_convert::encode_picture_with(Picture { width: f.width, height: f.height, rgba: &f.rgba }, format, options, exif.as_deref())
            }
        }
    }

    pub fn size(&self) -> (u32, u32) {
        match &self.pixels {
            Pixels::Deep(d) => (d.width, d.height),
            Pixels::Frames(frames) => (frames[0].width, frames[0].height),
        }
    }

    /// The part `[left, top, width, height]` (in pixels) of the picture's first frame, `width` x `height` large, for the screen.
    pub fn cut(&self, part: [f64; 4], width: u32, height: u32) -> anyhow::Result<crate::thumbs::Bgra> {
        let (w, h) = self.size();
        let eight: Vec<u8>;
        let rgba = match &self.pixels {
            Pixels::Deep(d) => {
                eight = d.rgba16.iter().map(|v| (v >> 8) as u8).collect();
                &eight
            }
            Pixels::Frames(frames) => &frames[0].rgba,
        };
        let mut data = crate::look::decode::cut(rgba, (w, h), part, (width, height))?;
        swap_red_and_blue(&mut data);
        Ok(crate::thumbs::Bgra { width, height, data })
    }
}

fn holds_deep(format: PictureFormat) -> bool {
    matches!(format, PictureFormat::Png | PictureFormat::Tiff)
}

fn wants_animation(format: PictureFormat, options: &PictureOptions) -> bool {
    !options.first_frame_only && rf_convert::holds_animation(format)
}

fn is_drawing(ext: &str) -> bool {
    matches!(ext, "svg" | "svgz")
}

fn swap_red_and_blue(data: &mut [u8]) {
    for px in data.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
}

/// What became of one file of a batch.
pub struct Outcome {
    pub source: PathBuf,
    /// The new file, or why there is none.
    pub result: anyhow::Result<PathBuf>,
}

/// How many pictures are worked on at once (see the top of this file).
fn workers() -> usize {
    (std::thread::available_parallelism().map_or(2, |n| n.get()) / 2).clamp(1, 6)
}

/// Converts `sources` to `format`, a few at a time. `progress(done, total, name)` is called from the workers as each file ends.
/// `cancel` stops the files not yet begun (one in work is finished: a half-written file is never left). The outcomes come in the
/// order of `sources`; a file that was not begun is not among them.
pub fn pictures(sources: &[PathBuf], format: PictureFormat, options: &PictureOptions, cancel: &AtomicBool, progress: &(dyn Fn(u32, u32, &str) + Sync)) -> Vec<Outcome> {
    pictures_with(sources, cancel, progress, &|source| picture(source, format, options))
}

/// Run a picture batch with the caller's choice of how to convert each file.
pub fn pictures_with(
    sources: &[PathBuf],
    cancel: &AtomicBool,
    progress: &(dyn Fn(u32, u32, &str) + Sync),
    convert: &(dyn Fn(&Path) -> anyhow::Result<PathBuf> + Sync + std::panic::RefUnwindSafe),
) -> Vec<Outcome> {
    let total = sources.len() as u32;
    let done = AtomicU32::new(0);
    let run = || {
        sources
            .par_iter()
            .filter_map(|source| {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                // (a decoder that panics on a broken file ends this file, not the batch. Only where panics unwind: the released
                // build aborts on a panic, here as for every picture decoder in the app; the lasting answer is a helper process)
                let result = std::panic::catch_unwind(|| convert(source)).unwrap_or_else(|_| Err(anyhow::anyhow!("the file could not be read as a picture")));
                let name = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                progress(done.fetch_add(1, Ordering::Relaxed) + 1, total, &name);
                Some(Outcome { source: source.clone(), result })
            })
            .collect()
    };
    match rayon::ThreadPoolBuilder::new().num_threads(workers().min(sources.len().max(1))).thread_name(|i| format!("convert-{i}")).build() {
        Ok(pool) => pool.install(run),
        // (no threads to be had: one after the other on this one)
        Err(_) => run(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data").join(name)
    }

    /// A folder of this test's own with copies of the sample pictures.
    fn folder(name: &str, files: &[&str]) -> (PathBuf, Vec<PathBuf>) {
        let dir = std::env::temp_dir().join(format!("rf-convert-win-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let copies = files
            .iter()
            .map(|f| {
                let to = dir.join(Path::new(f).file_name().unwrap());
                std::fs::copy(data(f), &to).unwrap();
                to
            })
            .collect();
        (dir, copies)
    }

    #[test]
    fn a_picture_is_written_next_to_its_original_and_the_original_stays() {
        let (dir, files) = folder("one", &["look/a.jpg"]);
        let before = std::fs::read(&files[0]).unwrap();
        let out = picture(&files[0], PictureFormat::Png, &PictureOptions::default()).unwrap();
        assert_eq!(out, dir.join("a.png"));
        assert_eq!(std::fs::read(&files[0]).unwrap(), before, "the original is not touched");
        let (a, b) = (image::open(&files[0]).unwrap(), image::open(&out).unwrap());
        assert_eq!((a.width(), a.height()), (b.width(), b.height()), "the whole picture, not a thumbnail of it");
        // a second run keeps the first result
        let again = picture(&files[0], PictureFormat::Png, &PictureOptions::default()).unwrap();
        assert_eq!(again, dir.join("a (2).png"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_picture_opened_once_gives_the_files_the_conversion_writes() {
        let (dir, files) = folder("opened", &["look/a.png", "look/anim.gif", "look/rot6.jpg", "look/a.svg"]);
        for source in &files {
            let mut opened: Option<Opened> = None;
            for format in [PictureFormat::Jpeg, PictureFormat::Webp, PictureFormat::Png, PictureFormat::Gif, PictureFormat::Tiff] {
                for options in [PictureOptions { quality: 40, ..Default::default() }, PictureOptions { max_side: Some(20), first_frame_only: true, ..Default::default() }] {
                    let held = match opened.take().filter(|o| o.serves(format, &options)) {
                        Some(o) => o,
                        None => Opened::open(source, format, &options).unwrap(),
                    };
                    let bytes = held.encode(format, &options).unwrap();
                    let file = picture(source, format, &options).unwrap();
                    assert!(std::fs::read(&file).unwrap() == bytes, "{} to {} {options:?}", source.display(), format.label());
                    // and what it shows is read back from the bytes, at the size that was said
                    let back = Opened::of_bytes(&bytes).unwrap();
                    assert_eq!(back.size(), rf_convert::written_size(held.size(), format, &options));
                    opened = Some(held);
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_picture_is_opened_again_only_when_more_of_it_is_needed() {
        use PictureFormat as F;
        let usual = PictureOptions::default();
        let still = PictureOptions { first_frame_only: true, ..usual };
        let small = PictureOptions { quality: 10, max_side: Some(9), background: [0; 3], ..usual };
        let gif = Opened::open(&data("look/anim.gif"), F::Jpeg, &usual).unwrap();
        assert!(gif.serves(F::Bmp, &small) && gif.serves(F::Png, &still));
        assert!(!gif.serves(F::Png, &usual), "only its first frame was kept");
        assert!(Opened::open(&data("look/anim.gif"), F::Gif, &usual).unwrap().serves(F::Jpeg, &usual));
        let png = Opened::open(&data("look/a.png"), F::Jpeg, &usual).unwrap();
        assert!(png.serves(F::Jpeg, &small) && !png.serves(F::Tiff, &usual), "it may hold 16 bits");
        let svg = Opened::open(&data("look/a.svg"), F::Jpeg, &small).unwrap();
        assert!(svg.serves(F::Png, &small) && !svg.serves(F::Png, &usual), "a drawing is drawn at the size asked for");
    }

    #[test]
    fn a_part_is_cut_out_as_it_is_or_made_smaller() {
        // 4 x 2: red, green, blue, white over black, black, black, black
        let rgba = [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255], [255, 255, 255, 255], [0, 0, 0, 255], [0, 0, 0, 255], [0, 0, 0, 255], [0, 0, 0, 255]].concat();
        let o = Opened { source: None, pixels: Pixels::Frames(vec![rf_convert::Frame { width: 4, height: 2, rgba, delay_ms: 0 }]), whole: true, drawn_at: None };
        // (BGRA)
        assert_eq!(o.cut([1.0, 0.0, 2.0, 1.0], 2, 1).unwrap().data, [0, 255, 0, 255, 255, 0, 0, 255]);
        let half = o.cut([0.0, 0.0, 4.0, 2.0], 2, 1).unwrap();
        assert_eq!((half.width, half.height, half.data.len()), (2, 1, 8));
        assert!(half.data[2] > 40 && half.data[2] < 90, "a quarter of the red: {:?}", half.data);
        for bad in [[3.0, 0.0, 2.0, 1.0], [-1.0, 0.0, 2.0, 1.0], [0.0, 0.0, f64::NAN, 1.0]] {
            assert!(o.cut(bad, 2, 1).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_batch_reports_every_file_and_a_broken_one_does_not_stop_the_rest() {
        let (dir, mut files) = folder("batch", &["look/a.png", "look/a.jpg", "look/a.webp", "look/a.gif"]);
        let broken = dir.join("broken.png");
        std::fs::write(&broken, b"this is no picture").unwrap();
        files.push(broken.clone());
        let calls = AtomicU32::new(0);
        let out = pictures(&files, PictureFormat::Jpeg, &PictureOptions::default(), &AtomicBool::new(false), &|done, total, _| {
            assert!(done >= 1 && done <= total && total == 5);
            calls.fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!(calls.load(Ordering::Relaxed), 5);
        assert_eq!(out.len(), 5);
        for o in &out {
            if o.source == broken {
                assert!(o.result.is_err(), "a file that is no picture is an error, not a small thumbnail");
            } else {
                let made = o.result.as_ref().unwrap_or_else(|e| panic!("{}: {e:#}", o.source.display()));
                assert!(image::open(made).is_ok(), "{}", made.display());
            }
        }
        // a.jpg was a JPEG already: its copy got a number, the original stayed
        assert!(dir.join("a (2).jpg").is_file() || dir.join("a (3).jpg").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The result carries no EXIF, so a photo taken with the camera turned has to be written the way it is seen.
    #[test]
    fn a_photo_the_camera_marked_as_turned_is_written_upright() {
        let (dir, files) = folder("turned", &["look/rot6.jpg"]);
        let stored = image::open(&files[0]).unwrap();
        let out = picture(&files[0], PictureFormat::Png, &PictureOptions::default()).unwrap();
        let made = image::open(&out).unwrap();
        assert_ne!(stored.width(), stored.height(), "the sample has to be oblong for this to say anything");
        assert_eq!((made.width(), made.height()), (stored.height(), stored.width()), "orientation 6 is a quarter turn");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_animated_gif_keeps_its_frames_into_png_and_webp_and_gives_one_when_asked() {
        use image::AnimationDecoder;
        let (dir, files) = folder("anim", &["look/anim.gif"]);
        let count = |path: &Path, format: PictureFormat| -> usize {
            let bytes = std::fs::read(path).unwrap();
            match format {
                PictureFormat::Png => image::codecs::png::PngDecoder::new(std::io::Cursor::new(bytes)).unwrap().apng().unwrap().into_frames().count(),
                _ => image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(bytes)).unwrap().into_frames().count(),
            }
        };
        for format in [PictureFormat::Png, PictureFormat::Webp] {
            let out = picture(&files[0], format, &PictureOptions::default()).unwrap();
            assert_eq!(count(&out, format), 3, "{}", format.label());
        }
        let still = picture(&files[0], PictureFormat::Png, &PictureOptions { first_frame_only: true, ..Default::default() }).unwrap();
        let d = image::codecs::png::PngDecoder::new(std::io::Cursor::new(std::fs::read(&still).unwrap())).unwrap();
        assert!(d.is_apng().is_ok_and(|a| !a), "one frame, no animation");
        // into a format with no frames: the first one
        let jpg = picture(&files[0], PictureFormat::Jpeg, &PictureOptions::default()).unwrap();
        assert!(image::open(&jpg).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The previewer shows a frame of 10 ms or less for 100; what is written keeps the times it always had.
    #[test]
    fn the_shortest_frame_times_are_written_as_20_ms() {
        use image::AnimationDecoder;
        let (dir, _) = folder("times", &[]);
        let gif = dir.join("times.gif");
        let mut enc = image::codecs::gif::GifEncoder::new(std::fs::File::create(&gif).unwrap());
        for (i, ms) in [0, 10, 20, 40].into_iter().enumerate() {
            let img = image::RgbaImage::from_pixel(8, 8, image::Rgba([i as u8 * 60, 0, 0, 255]));
            enc.encode_frame(image::Frame::from_parts(img, 0, 0, image::Delay::from_numer_denom_ms(ms, 1))).unwrap();
        }
        drop(enc);
        let read: Vec<u32> = crate::look::decode::decode_whole(&gif).unwrap().frames.iter().map(|f| f.1).collect();
        assert_eq!(read, [0, 10, 20, 40], "as the file says it");
        let ms = |f: image::ImageResult<image::Frame>| {
            let (n, d) = f.unwrap().delay().numer_denom_ms();
            n / d
        };
        for format in [PictureFormat::Png, PictureFormat::Webp, PictureFormat::Gif] {
            let made = std::io::Cursor::new(std::fs::read(picture(&gif, format, &PictureOptions::default()).unwrap()).unwrap());
            let times: Vec<u32> = match format {
                PictureFormat::Png => image::codecs::png::PngDecoder::new(made).unwrap().apng().unwrap().into_frames().map(ms).collect(),
                PictureFormat::Webp => image::codecs::webp::WebPDecoder::new(made).unwrap().into_frames().map(ms).collect(),
                _ => image::codecs::gif::GifDecoder::new(made).unwrap().into_frames().map(ms).collect(),
            };
            assert_eq!(times, [20, 20, 20, 40], "{}", format.label());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_svg_becomes_a_picture_and_the_new_formats_are_written() {
        let (dir, files) = folder("svg", &["look/a.svg", "look/a.png"]);
        let out = picture(&files[0], PictureFormat::Png, &PictureOptions::default()).unwrap();
        // (80 x 60 in the file; a small drawing is drawn at 1024 pixels, and at the size asked for when one is)
        assert_eq!((image::open(&out).unwrap().width(), image::open(&out).unwrap().height()), (1024, 768));
        let small = picture(&files[0], PictureFormat::Png, &PictureOptions { max_side: Some(200), ..Default::default() }).unwrap();
        assert_eq!(image::open(&small).unwrap().width(), 200);
        // (and bigger than the usual 1024 when that is what was asked for)
        let big = picture(&files[0], PictureFormat::Png, &PictureOptions { max_side: Some(2000), ..Default::default() }).unwrap();
        assert_eq!(image::open(&big).unwrap().width(), 2000);
        let avif = picture(&files[1], PictureFormat::Avif, &PictureOptions { quality: 60, ..Default::default() }).unwrap();
        assert_eq!(&std::fs::read(&avif).unwrap()[4..8], b"ftyp");
        let lossy = picture(&files[1], PictureFormat::Webp, &PictureOptions::default()).unwrap();
        assert!(image::open(&lossy).is_ok());
        let ico = picture(&files[1], PictureFormat::Ico, &PictureOptions::default()).unwrap();
        assert!(u16::from_le_bytes(std::fs::read(&ico).unwrap()[4..6].try_into().unwrap()) >= 2, "several sizes inside");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The camera's notes: left out as before, or carried over upright (the sample is marked as turned a quarter).
    #[test]
    fn exif_is_carried_over_only_when_asked_and_never_with_the_old_turn() {
        let (dir, files) = folder("exif", &["look/rot6.jpg"]);
        let plain = picture(&files[0], PictureFormat::Jpeg, &PictureOptions::default()).unwrap();
        assert!(rf_convert::read_exif(&plain).is_none(), "nothing carried over unless asked");
        let kept = picture(&files[0], PictureFormat::Jpeg, &PictureOptions { metadata: rf_convert::Metadata::Keep, ..Default::default() }).unwrap();
        let note = rf_convert::read_exif(&kept).expect("the note is in the result");
        assert_eq!(rf_convert::prepare_exif(&note, rf_convert::Metadata::Keep).unwrap(), note, "the turn already says 'not turned'");
        let (a, b) = (image::open(&files[0]).unwrap(), image::open(&kept).unwrap());
        assert_eq!((b.width(), b.height()), (a.height(), a.width()), "written upright");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_16_bit_tiff_stays_16_bit_into_png() {
        let dir = std::env::temp_dir().join(format!("rf-convert-win-deep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (w, h) = (8u32, 6u32);
        let words: Vec<u16> = (0..w * h).flat_map(|i| [i as u16 * 1000, 40_000 + i as u16, 7, 65_535]).collect();
        let tif = rf_convert::encode_deep(&rf_convert::Deep { width: w, height: h, rgba16: words.clone() }, PictureFormat::Tiff, &PictureOptions::default(), None).unwrap();
        std::fs::write(dir.join("deep.tif"), tif).unwrap();
        let out = picture(&dir.join("deep.tif"), PictureFormat::Png, &PictureOptions::default()).unwrap();
        assert_eq!(rf_convert::read_deep(&out).expect("16 bits still").rgba16, words);
        // into a format of 8 bits it is the usual picture
        let jpg = picture(&dir.join("deep.tif"), PictureFormat::Jpeg, &PictureOptions::default()).unwrap();
        assert_eq!(image::open(&jpg).unwrap().width(), w);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cancelled_batch_begins_nothing() {
        let (dir, files) = folder("cancel", &["look/a.png", "look/a.jpg"]);
        let out = pictures(&files, PictureFormat::Bmp, &PictureOptions::default(), &AtomicBool::new(true), &|_, _, _| panic!("nothing was to run"));
        assert!(out.is_empty());
        assert!(!dir.join("a.bmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
