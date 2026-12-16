//! Pictures on Linux: the source is decoded here (the `image` crate covers the formats this
//! app opens) and `rf-convert` writes it in the asked format next to the original, as the
//! Windows layer does. Part of the Linux port (issue 1362).
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use rf_convert::{Frame, Picture, PictureFormat, PictureOptions};

pub struct Outcome {
    pub source: PathBuf,
    pub result: anyhow::Result<PathBuf>,
}

/// The source's EXIF note as the result is to carry it, when the options ask for it and the format holds one (JPEG, PNG,
/// WebP): the same rule as the Windows layer's converter.
fn exif_for(source: &Path, format: PictureFormat, options: &PictureOptions) -> Option<Vec<u8>> {
    if options.metadata == rf_convert::Metadata::Remove || !matches!(format, PictureFormat::Jpeg | PictureFormat::Png | PictureFormat::Webp) {
        return None;
    }
    rf_convert::read_exif(source).and_then(|raw| rf_convert::prepare_exif(&raw, options.metadata))
}

/// The frames of an animated source (GIF, APNG, WebP), each a full canvas of the animation's size, or `None` when the source
/// holds one frame or its decoder is not here. A frame is drawn at its own place on the canvas (`left`, `top`) over the one
/// before it, which is what a GIF that does not clear its frames expects.
fn animation(source: &Path) -> Option<Vec<Frame>> {
    use image::AnimationDecoder as _;
    let reader = image::ImageReader::open(source).ok()?.with_guessed_format().ok()?;
    let format = reader.format()?;
    let file = reader.into_inner();
    let frames = match format {
        image::ImageFormat::Gif => image::codecs::gif::GifDecoder::new(file).ok()?.into_frames().collect_frames().ok()?,
        image::ImageFormat::Png => image::codecs::png::PngDecoder::new(file).ok()?.apng().ok()?.into_frames().collect_frames().ok()?,
        image::ImageFormat::WebP => image::codecs::webp::WebPDecoder::new(file).ok()?.into_frames().collect_frames().ok()?,
        _ => return None,
    };
    if frames.len() < 2 {
        return None;
    }
    let (w, h) = frames.iter().fold((0u32, 0u32), |(w, h), f| {
        (w.max(f.left().saturating_add(f.buffer().width())), h.max(f.top().saturating_add(f.buffer().height())))
    });
    if w == 0 || h == 0 {
        return None;
    }
    let mut out = Vec::with_capacity(frames.len());
    let mut canvas = image::RgbaImage::new(w, h);
    for f in frames {
        let (num, den) = f.delay().numer_denom_ms();
        image::imageops::replace(&mut canvas, f.buffer(), i64::from(f.left()), i64::from(f.top()));
        out.push(Frame { width: w, height: h, rgba: canvas.clone().into_raw(), delay_ms: num / den.max(1) });
    }
    Some(out)
}

/// One picture: `source` decoded, written as `format` into the folder it is in. Gives the new file, which is never the
/// original (`rf_convert::write_new` numbers a name that is taken). An animated source keeps its frames for a format that
/// holds them, unless the options ask for the first frame only.
pub fn picture(source: &Path, format: PictureFormat, options: &PictureOptions) -> anyhow::Result<PathBuf> {
    let dir = source.parent().ok_or_else(|| anyhow::anyhow!("{} has no folder", source.display()))?;
    let name = rf_convert::target_name(source, format.ext());
    let exif = exif_for(source, format, options);
    if !options.first_frame_only && rf_convert::holds_animation(format)
        && let Some(frames) = animation(source)
    {
        let bytes = rf_convert::encode_animation(&frames, format, options)?;
        return Ok(rf_convert::write_new(dir, &name, &bytes)?);
    }
    let decoded = image::ImageReader::open(source)?.with_guessed_format()?.decode()?;
    let rgba = decoded.to_rgba8();
    let bytes = rf_convert::encode_picture_with(
        Picture { width: rgba.width(), height: rgba.height(), rgba: rgba.as_raw() },
        format,
        options,
        exif.as_deref(),
    )?;
    Ok(rf_convert::write_new(dir, &name, &bytes)?)
}

/// Converts a batch, one file after another: `progress(done, total, name)` as each file ends, and `cancel` stops the files not
/// yet begun (one in work is finished, so no half-written file is left). The outcomes are in the order of `sources`, and a
/// file that was not begun is not among them.
pub fn pictures(
    sources: &[PathBuf],
    format: PictureFormat,
    options: &PictureOptions,
    cancel: &AtomicBool,
    progress: &(dyn Fn(u32, u32, &str) + Sync),
) -> Vec<Outcome> {
    let total = sources.len() as u32;
    let mut out = Vec::with_capacity(sources.len());
    for (i, source) in sources.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let result = picture(source, format, options);
        let name = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        progress(i as u32 + 1, total, &name);
        out.push(Outcome { source: source.clone(), result });
    }
    out
}

/// Run a picture batch with the caller's choice of how to convert each file: the Linux counterpart of
/// `rf-win`'s `convert::pictures_with`, so shared callers that pass their own converter compile and work here.
pub fn pictures_with(
    sources: &[PathBuf],
    cancel: &AtomicBool,
    progress: &(dyn Fn(u32, u32, &str) + Sync),
    convert: &(dyn Fn(&Path) -> anyhow::Result<PathBuf> + Sync + std::panic::RefUnwindSafe),
) -> Vec<Outcome> {
    let total = sources.len() as u32;
    let mut out = Vec::with_capacity(sources.len());
    for (i, source) in sources.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let result = convert(source);
        let name = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        progress(i as u32 + 1, total, &name);
        out.push(Outcome { source: source.clone(), result });
    }
    out
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::AtomicBool;

    use rf_convert::{PictureFormat, PictureOptions};

    use super::{picture, pictures};

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rf-linux-convert-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn png(path: &Path, w: u32, h: u32) {
        image::RgbaImage::from_pixel(w, h, image::Rgba([200, 30, 40, 255])).save(path).unwrap();
    }

    /// A two-frame animated GIF, 8x8.
    fn gif(path: &Path) {
        use image::codecs::gif::GifEncoder;
        let mut bytes = Vec::new();
        {
            let mut enc = GifEncoder::new(&mut bytes);
            for color in [[255, 0, 0, 255], [0, 0, 255, 255]] {
                let img = image::RgbaImage::from_pixel(8, 8, image::Rgba(color));
                enc.encode_frame(image::Frame::from_parts(img, 0, 0, image::Delay::from_numer_denom_ms(100, 1))).unwrap();
            }
        }
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn a_picture_is_converted_next_to_its_original() {
        let d = scratch("one");
        let src = d.join("photo.png");
        png(&src, 40, 20);
        let out = picture(&src, PictureFormat::Jpeg, &PictureOptions::default()).unwrap();
        assert_eq!(out.parent(), Some(d.as_path()));
        assert_eq!(out.file_name().unwrap(), "photo.jpg");
        let back = image::open(&out).unwrap();
        assert_eq!((back.width(), back.height()), (40, 20));
        assert!(src.exists(), "the original stays");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_asked_longest_side_is_kept() {
        let d = scratch("side");
        let src = d.join("big.png");
        png(&src, 400, 200);
        let options = PictureOptions { max_side: Some(40), ..Default::default() };
        let out = picture(&src, PictureFormat::Png, &options).unwrap();
        let back = image::open(&out).unwrap();
        assert_eq!((back.width(), back.height()), (40, 20));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_icon_holds_the_usual_sizes() {
        let d = scratch("ico");
        let src = d.join("logo.png");
        png(&src, 300, 150);
        let out = picture(&src, PictureFormat::Ico, &PictureOptions::default()).unwrap();
        let bytes = std::fs::read(&out).unwrap();
        // ICONDIR: reserved 0, type 1, then the number of pictures inside
        assert_eq!(&bytes[..4], [0, 0, 1, 0]);
        let count = u16::from_le_bytes([bytes[4], bytes[5]]);
        assert!(count >= 4, "an icon of a 300 px picture holds several sizes, not {count}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_animated_gif_keeps_its_frames() {
        use image::AnimationDecoder as _;
        let d = scratch("anim");
        let src = d.join("anim.gif");
        gif(&src);
        let out = picture(&src, PictureFormat::Gif, &PictureOptions::default()).unwrap();
        let bytes = std::fs::read(&out).unwrap();
        let frames = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(bytes)).unwrap().into_frames().collect_frames().unwrap();
        assert_eq!(frames.len(), 2);
        // and the first frame only, when asked
        let still = picture(&src, PictureFormat::Gif, &PictureOptions { first_frame_only: true, ..Default::default() }).unwrap();
        let bytes = std::fs::read(&still).unwrap();
        let frames = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(bytes)).unwrap().into_frames().collect_frames().unwrap();
        assert_eq!(frames.len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_batch_reports_each_file_and_stops_when_cancelled() {
        let d = scratch("batch");
        for n in ["a.png", "b.png", "c.png"] {
            png(&d.join(n), 10, 10);
        }
        let sources = [d.join("a.png"), d.join("b.png"), d.join("c.png")];
        let seen = std::sync::Mutex::new(Vec::new());
        let progress = |done: u32, total: u32, name: &str| seen.lock().unwrap().push((done, total, name.to_string()));
        let out = pictures(&sources, PictureFormat::Jpeg, &PictureOptions::default(), &AtomicBool::new(false), &progress);
        assert_eq!(out.len(), 3);
        assert!(out.iter().all(|o| o.result.is_ok()));
        assert_eq!(seen.lock().unwrap().len(), 3);
        assert_eq!(seen.lock().unwrap().last().unwrap(), &(3, 3, "c.png".to_string()));
        // cancelled before it starts: nothing is begun, nothing is reported
        let seen = std::sync::Mutex::new(Vec::new());
        let progress = |done: u32, total: u32, name: &str| seen.lock().unwrap().push((done, total, name.to_string()));
        let out = pictures(&sources, PictureFormat::Jpeg, &PictureOptions::default(), &AtomicBool::new(true), &progress);
        assert!(out.is_empty());
        assert!(seen.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}
