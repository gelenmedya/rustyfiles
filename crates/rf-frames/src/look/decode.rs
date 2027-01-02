//! What a picture file's bytes become with our own decoders (the `image` crate and the reader of `exr`): the pixels turned upright, in
//! the screen's colours, made smaller. The rest of the viewer's decoding, which asks the system's codecs, is in rf-win's `look::decode`.

use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;

use anyhow::anyhow;
use image::{AnimationDecoder, DynamicImage, ImageDecoder, RgbaImage};

#[cfg(windows)]
use crate::profile::{is_windows_srgb_profile, profile_to_srgb};
use crate::thumbs::Bgra;

#[cfg(not(windows))]
fn profile_to_srgb(_profile: &[u8], _width: u32, _height: u32, _rgb: &[u8], _bits: u16) -> Option<Vec<u8>> {
    None
}

#[cfg(not(windows))]
fn is_windows_srgb_profile(_profile: &[u8]) -> bool {
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodedSource {
    Image,
    WindowsCodec,
    EmbeddedJpeg,
    ShellThumbnail,
    /// Legacy shell result for callers that also accept a file icon.
    ShellImage,
}

/// Çözülmüş resim: kareler (BGRA, süre ms), yön (EXIF 1–8), EXIF alanları.
pub struct Decoded {
    pub source: DecodedSource,
    pub frames: Vec<(Bgra, u32)>,
    /// EXIF yönü (1 = düz). Kareler zaten bu yöne göre döndürülmüş gelir.
    pub orientation: u8,
    pub exif: Vec<(String, String)>,
    /// Asıl boyut (döndürülmüş, küçültülmemiş).
    pub width: u32,
    pub height: u32,
    /// The alphas an EXR file has, a byte a pixel of the only frame, where one of them is not the alpha that is shown (see [`cover`]).
    pub file_alpha: Option<Vec<u8>>,
}

const RAW_EXTENSIONS: &[&str] =
    &["arw", "cr2", "cr3", "crw", "dng", "erf", "kdc", "mef", "mos", "mrw", "nef", "nrw", "orf", "pef", "raf", "raw", "rw2", "rwl", "sr2", "srf", "srw", "x3f"];

pub fn is_raw(ext: &str) -> bool {
    RAW_EXTENSIONS.contains(&ext)
}

pub fn to_bgra(img: RgbaImage) -> Bgra {
    let (width, height) = img.dimensions();
    let mut data = img.into_raw();
    for px in data.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    Bgra { width, height, data }
}

/// En uzun kenarı `max_side`'ı aşmayacak boyut.
pub fn fit(w: u32, h: u32, max_side: u32) -> (u32, u32) {
    let m = w.max(h);
    if m <= max_side || m == 0 {
        return (w, h);
    }
    let s = max_side as f64 / m as f64;
    (((w as f64 * s).round() as u32).max(1), ((h as f64 * s).round() as u32).max(1))
}

fn shrink_fast(img: RgbaImage, max_side: u32, use_alpha: bool, filter: fast_image_resize::FilterType) -> RgbaImage {
    let (nw, nh) = fit(img.width(), img.height(), max_side);
    shrink_to(img, nw, nh, use_alpha, filter)
}

pub fn shrink_to(img: RgbaImage, nw: u32, nh: u32, use_alpha: bool, filter: fast_image_resize::FilterType) -> RgbaImage {
    use fast_image_resize::{PixelType, ResizeAlg, ResizeOptions, Resizer, images};

    let (w, h) = img.dimensions();
    if (nw, nh) == (w, h) {
        return img;
    }

    if let Ok(src) = images::ImageRef::new(w, h, img.as_raw(), PixelType::U8x4) {
        let mut dst = images::Image::new(nw, nh, PixelType::U8x4);
        let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(filter)).use_alpha(use_alpha);
        if Resizer::new().resize(&src, &mut dst, &options).is_ok() {
            if let Some(resized) = RgbaImage::from_raw(nw, nh, dst.into_vec()) {
                return resized;
            }
        }
    }
    image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle)
}

pub fn shrink(img: RgbaImage, max_side: u32) -> RgbaImage {
    shrink_fast(img, max_side, true, fast_image_resize::FilterType::Bilinear)
}

pub fn shrink_raw_preview(img: RgbaImage, max_side: u32) -> RgbaImage {
    // Embedded JPEGs are opaque, so alpha multiplication can be skipped.
    shrink_fast(img, max_side, false, fast_image_resize::FilterType::Bilinear)
}

pub fn exif_fields(raw: &[u8], default_orientation: u8) -> (u8, Vec<(String, String)>, bool) {
    let Ok(ex) = exif::Reader::new().read_raw(raw.to_vec()) else {
        return (default_orientation, Vec::new(), false);
    };
    let orientation =
        ex.get_field(exif::Tag::Orientation, exif::In::PRIMARY).and_then(|f| f.value.get_uint(0)).map_or(default_orientation, |v| v.clamp(1, 8) as u8);
    let fields = ex
        .fields()
        .filter(|f| !matches!(f.tag, exif::Tag::MakerNote | exif::Tag::UserComment) && f.tag.description().is_some())
        .map(|f| (f.tag.to_string(), f.display_value().with_unit(&ex).to_string().trim_matches('"').to_string()))
        .filter(|(_, v)| !v.is_empty() && v.len() < 200)
        .collect();
    let adobe = ex.get_field(exif::Tag::ColorSpace, exif::In::PRIMARY).and_then(|f| f.value.get_uint(0)) == Some(65535)
        && ex.get_field(exif::Tag::InteroperabilityIndex, exif::In::PRIMARY)
            .is_some_and(|f| matches!(&f.value, exif::Value::Ascii(values) if values.len() == 1 && values[0] == b"R03"));
    (orientation, fields, adobe)
}

// DCF R03 identifies Adobe RGB even if the camera wrote no APP2 ICC profile.
// The two spaces share D65. Convert in linear light and leave alpha untouched.
fn adobe_to_srgb(image: &mut RgbaImage) {
    let linear: [f32; 256] = std::array::from_fn(|i| (i as f32 / 255.).powf(563. / 256.));
    for p in image.pixels_mut() {
        let [r, g, b] = [p[0], p[1], p[2]].map(|v| linear[v as usize]);
        p[0] = srgb_byte(r + 0.39835575 * (r - g));
        p[1] = srgb_byte(g);
        p[2] = srgb_byte(b + 0.04292899 * (b - g));
    }
}

/// Whether the bytes are a Targa picture. The format has no signature, so the reader above never knew one and a `.tga` file could not be
/// opened at all: its header is told by numbers that fit together, or by the footer that newer files have.
pub fn is_tga(b: &[u8]) -> bool {
    b.ends_with(b"TRUEVISION-XFILE.\0") || b.first_chunk().is_some_and(|h| tga_size(h, b.len() as u64).is_some())
}

/// Properties and the preview pane need only the header and file length to show the size (#7920).
pub fn tga_size(h: &[u8; 18], len: u64) -> Option<(u32, u32)> {
    let (kind, side, depth) = (h[2], |i: usize| u32::from(u16::from_le_bytes([h[i], h[i + 1]])), h[16]);
    let (mapped, map) = (matches!(kind, 1 | 9), side(5) * u32::from(h[7]).div_ceil(8));
    let (width, height) = (side(12), side(14));
    let pixels = u64::from(width) * u64::from(height);
    let bytes = u64::from(depth).div_ceil(8);
    // A run can repeat one pixel up to 128 times and takes one extra byte for the count.
    let data = if kind > 3 { pixels.div_ceil(128) * (1 + bytes) } else { pixels * bytes };
    (matches!(kind, 1..=3 | 9..=11)
        && h[1] == u8::from(mapped)
        && mapped == (map > 0)
        && if matches!(kind, 2 | 10) { matches!(depth, 15 | 16 | 24 | 32) } else { matches!(depth, 8 | 16) }
        && h[17] & 0xc0 == 0
        && pixels > 0
        && len >= 18 + u64::from(h[0]) + u64::from(map) + data).then_some((width, height))
}

/// The sRGB byte of a linear light value. Below 0 and "not a number" are black, 1 and above (a lamp, the sky) are white.
///
/// WHY a table: a 4K frame has 25 million samples and `powf` takes several times as long as reading the file. The table is indexed by
/// the number's own bits (exponent and 11 bits of the fraction) from 2^-13 up, where the curve's result is still under half a step.
pub(super) fn srgb_byte(v: f32) -> u8 {
    const FIRST: u32 = 0x3900_0000; // 2^-13
    const ONE: u32 = 0x3f80_0000;
    const SHIFT: u32 = 12;
    static TABLE: std::sync::LazyLock<Vec<u8>> = std::sync::LazyLock::new(|| {
        (FIRST >> SHIFT..ONE >> SHIFT)
            .map(|i| {
                let v = f32::from_bits((i << SHIFT) | 1 << (SHIFT - 1));
                let s = if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1. / 2.4) - 0.055 };
                (s * 255.).round() as u8
            })
            .collect()
    });
    if !(v >= f32::from_bits(FIRST)) {
        0
    } else if v >= 1. {
        255
    } else {
        TABLE[((v.to_bits() - FIRST) >> SHIFT) as usize]
    }
}

/// The byte of an alpha from 0 to 1, the same as `(a * 255.).round()` gives.
///
/// WHY not `round`: in the C runtime we build in it is a slow call, and a 4K picture has 8 million alphas.
pub(super) fn alpha_byte(a: f32) -> u8 {
    // (half itself would take the number just below a half up)
    const HALF: f32 = 0.5f32.next_down();
    (a.clamp(0., 1.) * 255. + HALF) as u8
}

/// How much of what is behind it a pixel of an EXR (red, green, blue, alpha) covers when it is shown.
///
/// A glow or a flame has colour where its alpha is little or nothing: it adds light and covers nothing. Our pictures can only cover, so
/// it covers as much as it shines.
pub(super) fn cover(p: [f32; 4]) -> f32 {
    p[3].max(p[0]).max(p[1]).max(p[2]).clamp(0., 1.)
}

/// OpenEXR and Radiance pictures keep light as it is (linear), the screen wants sRGB: put on it unchanged, a render looks far too
/// dark. An EXR's colours are also already multiplied by its alpha, which our pictures are not.
pub(super) fn linear_to_srgb(img: DynamicImage) -> RgbaImage {
    let (w, h) = (img.width(), img.height());
    let mut out = Vec::with_capacity(w as usize * h as usize * 4);
    let mut put = |r: f32, g: f32, b: f32, a: u8| {
        out.extend_from_slice(&[srgb_byte(r), srgb_byte(g), srgb_byte(b), a]);
    };
    match &img {
        DynamicImage::ImageRgb32F(img) => img.pixels().for_each(|p| put(p[0], p[1], p[2], 255)),
        DynamicImage::ImageRgba32F(img) => img.pixels().for_each(|p| {
            let a = cover(p.0);
            let k = if a > 0. { 1. / a } else { 1. };
            put(p[0] * k, p[1] * k, p[2] * k, alpha_byte(a));
        }),
        _ => return img.into_rgba8(),
    }
    RgbaImage::from_raw(w, h, out).expect("four bytes were written for every pixel")
}

/// The picture as RGBA, eight bits a channel. `image` has no direct way from grey to colour: it turns every channel into a float,
/// rounds it and turns it back, which took longer than the decoding itself (a grey 8192 x 8192 JPEG: 411 ms after 124 ms of
/// decoding). The bytes are the same.
fn rgba8(img: DynamicImage) -> RgbaImage {
    fn spread<const N: usize, T: Copy>(from: &[T], pixel: impl Fn(&[T; N]) -> [u8; 4]) -> Vec<u8> {
        let from = from.as_chunks::<N>().0;
        let mut out = vec![255; from.len() * 4];
        for (to, from) in out.as_chunks_mut::<4>().0.iter_mut().zip(from) {
            *to = pixel(from);
        }
        out
    }
    let high = |v: u16| ((u32::from(v) + 128) / 257) as u8;
    let (w, h) = (img.width(), img.height());
    let out = match &img {
        DynamicImage::ImageLuma8(i) => spread(i.as_raw(), |&[g]| [g, g, g, 255]),
        DynamicImage::ImageLumaA8(i) => spread(i.as_raw(), |&[g, a]| [g, g, g, a]),
        DynamicImage::ImageLuma16(i) => spread(i.as_raw(), |&[g]| [high(g), high(g), high(g), 255]),
        DynamicImage::ImageLumaA16(i) => spread(i.as_raw(), |&[g, a]| [high(g), high(g), high(g), high(a)]),
        _ => return img.into_rgba8(),
    };
    RgbaImage::from_raw(w, h, out).expect("four bytes were written for every pixel")
}

pub fn orient(img: DynamicImage, o: u8) -> DynamicImage {
    match o {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img,
    }
}

/// The most frames of one animation that are kept, and the most bytes all its kept frames may take together.
///
/// WHY (a private security report, 2026-12-15). Every frame was decoded and kept, whatever their number: a frame costs a few bytes in
/// the file and up to `max_side` squared times four in memory, so a small file could ask for more memory than there is, and a
/// refused allocation ends the whole program. An animation longer than this plays as far as it was read.
const MAX_FRAMES: usize = 4096;
const MAX_FRAME_BYTES: usize = 768 << 20;

/// What a decoder of ours may allocate for one picture: the image crate's own default (512 MB), said out loud because the decoders
/// made directly (`animated`) start with no limit at all.
fn decode_limits() -> image::Limits {
    image::Limits::default()
}

/// One frame as it is shown, and its time as the file says it (ms): a viewer and the converter each have their own rule for a time too
/// short to be meant.
fn frame_of(f: image::Frame, max_side: u32) -> (Bgra, u32) {
    let (n, d) = f.delay().numer_denom_ms();
    let ms = if d == 0 { 100 } else { n / d };
    (to_bgra(shrink(f.into_buffer(), max_side)), ms)
}

fn frames_of<'a>(frames: image::Frames<'a>, max_side: u32) -> anyhow::Result<Vec<(Bgra, u32)>> {
    let mut out = Vec::new();
    let mut kept = 0usize;
    for f in frames {
        let (frame, ms) = frame_of(f?, max_side);
        kept = kept.saturating_add(frame.data.len());
        out.push((frame, ms));
        if out.len() >= MAX_FRAMES || kept >= MAX_FRAME_BYTES {
            break;
        }
    }
    Ok(out)
}

/// Animasyonlu GIF / APNG / WebP: birden çok kare varsa onları döner.
fn animated(bytes: &[u8], format: image::ImageFormat, max_side: u32) -> Option<Vec<(Bgra, u32)>> {
    let frames = frames_of(animation_frames(Cursor::new(bytes), format)?, max_side).ok()?;
    (frames.len() > 1).then_some(frames)
}

/// The frames of a GIF, an animated PNG or an animated WebP, each decoded when it is asked for; `None` for any other picture.
fn animation_frames<'a>(r: impl std::io::BufRead + Seek + 'a, format: image::ImageFormat) -> Option<image::Frames<'a>> {
    use image::codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder};
    match format {
        image::ImageFormat::Gif => {
            let mut d = GifDecoder::new(r).ok()?;
            d.set_limits(decode_limits()).ok()?;
            Some(d.into_frames())
        }
        image::ImageFormat::Png => {
            let d = PngDecoder::with_limits(r, decode_limits()).ok()?;
            if !d.is_apng().ok()? {
                return None;
            }
            Some(d.apng().ok()?.into_frames())
        }
        image::ImageFormat::WebP => {
            let mut d = WebPDecoder::new(r).ok()?;
            if !d.has_animation() {
                return None;
            }
            d.set_limits(decode_limits()).ok()?;
            Some(d.into_frames())
        }
        _ => None,
    }
}

/// How many pictures a GIF holds, counted by going from block to block: none is decoded. `None` when the file ends early or something
/// else than a block stands where one should.
fn gif_frames(bytes: &[u8]) -> Option<usize> {
    // (the colours after a header whose flags these are)
    let colours = |flags: u8| if flags & 0x80 != 0 { 3 << ((flags & 7) + 1) } else { 0 };
    let mut at = 13 + colours(*bytes.get(10)?);
    let mut count = 0;
    loop {
        at += match bytes.get(at)? {
            // a picture: its place and size, flags, colours of its own, the code size
            0x2c => {
                count += 1;
                11 + colours(*bytes.get(at + 9)?)
            }
            // an extension: its kind
            0x21 => 2,
            0x3b => return Some(count),
            _ => return None,
        };
        // the data of both: pieces of up to 255 bytes, each after its length, up to one of length 0
        loop {
            let len = usize::from(*bytes.get(at)?);
            at += 1 + len;
            if len == 0 {
                break;
            }
        }
    }
}

/// How many frames an animation holds, counted by going from chunk to chunk: none is decoded, and no number in the file is taken at
/// its word. 0 when that cannot be told.
fn frames_inside(bytes: &[u8], format: image::ImageFormat) -> usize {
    // (a chunk: in WebP its name, its size and the data padded to an even size; in PNG its size, its name, the data and a checksum)
    let (mut at, name_at, size_at, frame) = match format {
        image::ImageFormat::WebP => (12, 0, 4, b"ANMF"),
        image::ImageFormat::Png => (8, 4, 0, b"fcTL"),
        image::ImageFormat::Gif => return gif_frames(bytes).unwrap_or(0),
        _ => return 0,
    };
    let mut count = 0;
    while let Some(head) = bytes.get(at..).and_then(|b| b.first_chunk::<8>()) {
        count += usize::from(&head[name_at..name_at + 4] == frame);
        let size = [head[size_at], head[size_at + 1], head[size_at + 2], head[size_at + 3]];
        let data = if name_at == 0 { (u32::from_le_bytes(size) as usize).next_multiple_of(2) } else { u32::from_be_bytes(size) as usize + 4 };
        at += 8 + data;
    }
    count
}

/// A GIF, an animated PNG or an animated WebP for a player that takes the frames one by one (rf-win's `decode_full` decodes them all before
/// it gives the first).
pub struct Animation {
    bytes: Arc<[u8]>,
    format: image::ImageFormat,
}

impl Animation {
    /// `None` for a picture that does not move (told by its header, before the file is read) and for one that cannot be read. A GIF
    /// says nowhere how many frames it has: one with a single frame is an `Animation` too.
    pub fn open(path: &Path) -> Option<Self> {
        let mut file = std::io::BufReader::new(std::fs::File::open(path).ok()?);
        let mut head = Vec::new();
        file.by_ref().take(16).read_to_end(&mut head).ok()?;
        let format = image::guess_format(&head).ok()?;
        if !matches!(format, image::ImageFormat::Gif | image::ImageFormat::Png | image::ImageFormat::WebP) {
            return None;
        }
        file.seek(SeekFrom::Start(0)).ok()?;
        animation_frames(&mut file, format)?;
        // the same open file, read once: opening it again by path to read it whole was a second open of a
        // file that may be large, and could even name a different file by then
        file.seek(SeekFrom::Start(0)).ok()?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).ok()?;
        Some(Self { bytes: bytes.into(), format })
    }

    /// How many frames it seems to have, without decoding one; 0 when that is not known. One that is broken gives fewer.
    pub fn expected(&self) -> usize {
        frames_inside(&self.bytes, self.format)
    }

    /// The frames from the first one on, each with its time (ms). A frame that cannot be decoded ends them.
    pub fn frames(&self, max_side: u32) -> impl Iterator<Item = (Bgra, u32)> + use<> {
        let frames = animation_frames(Cursor::new(self.bytes.clone()), self.format);
        frames.into_iter().flatten().map_while(move |f| Some(frame_of(f.ok()?, max_side)))
    }
}

pub fn with_image_crate(bytes: &[u8], max_side: u32) -> anyhow::Result<Decoded> {
    with_image_crate_frames(bytes, max_side, 1, shrink, true, true)
}

pub fn with_image_crate_oriented(
    bytes: &[u8],
    max_side: u32,
    default_orientation: u8,
    resize: fn(RgbaImage, u32) -> RgbaImage,
) -> anyhow::Result<Decoded> {
    with_image_crate_frames(bytes, max_side, default_orientation, resize, true, false)
}

fn png16_resize_fits(w: u32, h: u32, nw: u32, nh: u32) -> bool {
    let bytes = |width, height, pixel_bytes| {
        (u64::from(width) * u64::from(height)).saturating_mul(pixel_bytes)
    };
    let mut limits = decode_limits();
    limits.reserve(bytes(w, h, 6)).is_ok()
        && limits.reserve(bytes(w, nh, 16)).is_ok()
        && limits.reserve(bytes(nw, nh, 6)).is_ok()
}

/// Whether [`tagged_png16`] has anything to do for a picture with this profile.
pub(super) fn own_colours(profile: &[u8]) -> bool {
    (128..=4 << 20).contains(&profile.len()) && &profile[16..20] == b"RGB " && !is_windows_srgb_profile(profile)
}

// Keep an RGB PNG's 16-bit samples through the preview fit and ICC transform.
fn tagged_png16(img: &DynamicImage, max_side: u32, profile: &[u8]) -> Option<RgbaImage> {
    if !own_colours(profile) {
        return None;
    }
    let src = img.as_rgb16()?;
    let (w, h) = (img.width(), img.height());
    let (nw, nh) = fit(w, h, max_side);
    let fitted;
    let pixels = if (nw, nh) == (w, h) {
        src
    } else {
        // The fast resizer in this build supports only 8-bit RGBA.
        // The 16-bit resizer holds a four-channel floating-point intermediate.
        // Keep the existing preview path if that allocation would exceed the image budget.
        if !png16_resize_fits(w, h, nw, nh) { return None; }
        fitted = image::imageops::resize(src, nw, nh, image::imageops::FilterType::Triangle);
        &fitted
    };
    // WIC expects native little-endian samples. Every u16 byte is valid as a u8.
    let (_, bytes, _) = unsafe { pixels.as_raw().as_slice().align_to::<u8>() };
    let rgba = profile_to_srgb(profile, nw, nh, bytes, 16)?;
    RgbaImage::from_raw(nw, nh, rgba)
}

/// [`with_image_crate_oriented`]; with `animate` false an animation gives its first frame alone and no other is decoded (a
/// thumbnail shows one picture).
pub fn with_image_crate_frames(
    bytes: &[u8],
    max_side: u32,
    default_orientation: u8,
    resize: fn(RgbaImage, u32) -> RgbaImage,
    animate: bool,
    manage_colour: bool,
) -> anyhow::Result<Decoded> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    reader.limits(decode_limits());
    if reader.format().is_none() && is_tga(bytes) {
        reader.set_format(image::ImageFormat::Tga);
    }
    let format = reader.format().ok_or_else(|| anyhow!("unknown format"))?;
    if animate && let Some(frames) = animated(bytes, format, max_side) {
        let (width, height) = (frames[0].0.width, frames[0].0.height);
        return Ok(Decoded { source: DecodedSource::Image, frames, orientation: 1, exif: Vec::new(), width, height, file_alpha: None });
    }
    if format == image::ImageFormat::OpenExr {
        super::exr_strips::check(bytes)?;
    }
    still_of(reader, format, max_side, default_orientation, resize, manage_colour)
}

/// One picture of a format already known: a frame of a sequence (`super::frame`), an animation's first frame alone.
pub(super) fn still(bytes: &[u8], format: image::ImageFormat, max_side: u32) -> anyhow::Result<Decoded> {
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(decode_limits());
    still_of(reader, format, max_side, 1, shrink, true)
}

/// Whether a picture of this many bytes is more than [`decode_limits`] lets a decoder take.
pub(super) fn too_large(bytes: u64) -> bool {
    decode_limits().reserve(bytes).is_err()
}

fn still_of(
    reader: image::ImageReader<Cursor<&[u8]>>,
    format: image::ImageFormat,
    max_side: u32,
    default_orientation: u8,
    resize: fn(RgbaImage, u32) -> RgbaImage,
    manage_colour: bool,
) -> anyhow::Result<Decoded> {
    let mut dec = reader.into_decoder()?;
    let (orientation, exif, adobe) = dec.exif_metadata().ok().flatten().map(|r| exif_fields(&r, default_orientation)).unwrap_or((default_orientation, Vec::new(), false));
    // DirectLook decodes JPEGs and PNGs here, bypassing the pane's colour transform (#2171).
    // (on the Mac the layer that shows the picture is given the file's own profile)
    let managed = cfg!(windows) && manage_colour && format == image::ImageFormat::Jpeg && dec.color_type() == image::ColorType::Rgb8;
    let managed_png16 = cfg!(windows) && manage_colour && format == image::ImageFormat::Png && dec.color_type() == image::ColorType::Rgb16;
    let managed_png8 =
        cfg!(windows) && manage_colour && format == image::ImageFormat::Png && matches!(dec.color_type(), image::ColorType::Rgb8 | image::ColorType::Rgba8);
    let profile = if managed || managed_png16 || managed_png8 { dec.icc_profile().ok().flatten() } else { None };
    // (`from_decoder` sets the whole picture's memory aside from the header's numbers and asks no limit, which only
    // `ImageReader::decode` does: a 54-byte BMP could ask for terabytes, and the program ended; reported privately)
    decode_limits().reserve(dec.total_bytes())?;
    let img = orient(DynamicImage::from_decoder(dec)?, orientation);
    let (width, height) = (img.width(), img.height());
    if managed_png16 && let Some(fitted) = profile.as_deref().and_then(|p| tagged_png16(&img, max_side, p)) {
        return Ok(Decoded { source: DecodedSource::Image, frames: vec![(to_bgra(fitted), 0)], orientation, exif, width, height, file_alpha: None });
    }
    let linear = matches!(format, image::ImageFormat::OpenExr | image::ImageFormat::Hdr);
    let mut whole = if linear { linear_to_srgb(img) } else { rgba8(img) };
    // Some programs write a TGA with a fourth byte that they leave at 0: a picture nobody could see is not what they meant.
    if format == image::ImageFormat::Tga && whole.pixels().all(|p| p[3] == 0) {
        whole.pixels_mut().for_each(|p| p[3] = 255);
    }
    let mut fitted = resize(whole, max_side);
    if managed && adobe && profile.is_none() {
        adobe_to_srgb(&mut fitted);
    } else if managed_png8 && let Some(profile) = profile.as_deref().filter(|p| !is_windows_srgb_profile(p)) {
        // (the transform takes no alpha: each pixel keeps its own)
        let (w, h) = fitted.dimensions();
        let rgb: Vec<u8> = fitted.pixels().flat_map(|p| [p[0], p[1], p[2]]).collect();
        if let Some(pixels) = profile_to_srgb(profile, w, h, &rgb, 8) {
            for (to, from) in fitted.pixels_mut().zip(pixels.chunks_exact(4)) {
                to.0[..3].copy_from_slice(&from[..3]);
            }
        }
    } else if managed && let Some(profile) = profile.filter(|p| p.get(16..20) == Some(b"RGB ")) {
        // Only transform the fitted pixels. A broken profile still leaves a usable picture.
        let (w, h) = fitted.dimensions();
        let rgb = DynamicImage::ImageRgba8(fitted).into_rgb8();
        fitted = profile_to_srgb(&profile, w, h, rgb.as_raw(), 8)
            .and_then(|pixels| RgbaImage::from_raw(w, h, pixels))
            .unwrap_or_else(|| DynamicImage::ImageRgb8(rgb).into_rgba8());
    }
    Ok(Decoded { source: DecodedSource::Image, frames: vec![(to_bgra(fitted), 0)], orientation, exif, width, height, file_alpha: None })
}

/// A layer of an EXR file; `None` is the one it begins with. It is read at its own size and made smaller like every other picture; only
/// one too large for that is made smaller while it is read.
pub fn exr_picture(path: &Path, layer: Option<&str>, max_side: u32, cancel: Option<&std::sync::atomic::AtomicBool>) -> anyhow::Result<Decoded> {
    let (w, h) = super::exr::layers(path)?.size;
    let whole = u64::from(w) * u64::from(h) * 4 <= 512 << 20;
    let ask = super::exr::Request { layer, max_side: if whole { u32::MAX } else { max_side }, threads: super::exr::threads(), range: None, cancel };
    let (mut d, _) = super::exr::read(path, &ask)?;
    if fit(w, h, max_side) != (w, h) && whole {
        d.file_alpha = d.file_alpha.and_then(|a| alphas_shrunk(&a, (w, h), max_side));
        d.frames = d.frames.into_iter().filter_map(|(b, ms)| Some((bgra_shrunk(b, max_side)?, ms))).collect();
    }
    Ok(d)
}

/// (the resizer treats the four bytes alike but for the alpha, so their order does not matter to it)
fn bgra_shrunk(b: Bgra, max_side: u32) -> Option<Bgra> {
    let img = shrink(RgbaImage::from_raw(b.width, b.height, b.data)?, max_side);
    Some(Bgra { width: img.width(), height: img.height(), data: img.into_raw() })
}

fn alphas_shrunk(alphas: &[u8], (w, h): (u32, u32), max_side: u32) -> Option<Vec<u8>> {
    let data = alphas.iter().flat_map(|a| [*a, *a, *a, 255]).collect();
    Some(bgra_shrunk(Bgra { width: w, height: h, data }, max_side)?.data.chunks_exact(4).map(|p| p[0]).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every grey there is, with its alpha running the other way: the direct way gives the bytes `image` gives.
    #[test]
    fn grey_pictures_become_the_colours_image_makes_of_them() {
        use image::DynamicImage;
        let g8: Vec<u8> = (0..=255).collect();
        let g16: Vec<u16> = (0..=65535).collect();
        let la8 = g8.iter().flat_map(|&g| [g, 255 - g]).collect();
        let la16 = g16.iter().flat_map(|&g| [g, 65535 - g]).collect();
        for img in [
            DynamicImage::ImageLuma8(image::ImageBuffer::from_raw(16, 16, g8).unwrap()),
            DynamicImage::ImageLumaA8(image::ImageBuffer::from_raw(16, 16, la8).unwrap()),
            DynamicImage::ImageLuma16(image::ImageBuffer::from_raw(256, 256, g16).unwrap()),
            DynamicImage::ImageLumaA16(image::ImageBuffer::from_raw(256, 256, la16).unwrap()),
        ] {
            let kind = img.color();
            assert!(super::rgba8(img.clone()) == img.into_rgba8(), "{kind:?}");
        }
    }

    /// Issue 2171: an 8-bit PNG's profile was passed over; its transparency stays as it is.
    #[cfg(windows)]
    #[test]
    fn directlook_converts_8_bit_pngs_and_keeps_their_alpha() {
        use image::ImageEncoder;
        let source = png::Decoder::new(Cursor::new(include_bytes!("../../../rf-win/tests/data/linear16.png"))).read_info().unwrap();
        let profile = source.info().icc_profile.as_ref().unwrap().to_vec();
        for (format, pixel) in [(image::ExtendedColorType::Rgb8, &[128u8, 128, 128][..]), (image::ExtendedColorType::Rgba8, &[128, 128, 128, 90][..])] {
            let encode = |tagged: bool| {
                let mut bytes = Vec::new();
                let mut encoder = image::codecs::png::PngEncoder::new(&mut bytes);
                if tagged {
                    encoder.set_icc_profile(profile.clone()).unwrap();
                }
                encoder.write_image(&pixel.repeat(16 * 8), 16, 8, format).unwrap();
                with_image_crate(&bytes, 16).unwrap().frames[0].0.data.clone()
            };
            let (tagged, plain) = (encode(true), encode(false));
            assert_ne!(tagged[..3], plain[..3]);
            assert!(tagged.chunks_exact(4).zip(plain.chunks_exact(4)).all(|(t, p)| t[3] == p[3] && t[..3] == tagged[..3]));
        }
    }

    #[cfg(windows)]
    #[test]
    fn directlook_converts_16_bit_pngs_without_losing_shadow_detail() {
        use image::ImageEncoder;
        let source = png::Decoder::new(Cursor::new(include_bytes!("../../../rf-win/tests/data/linear16.png"))).read_info().unwrap();
        let profile = source.info().icc_profile.as_ref().unwrap().to_vec();
        let encode = |alpha, tagged| {
            let mut bytes = Vec::new();
            let mut encoder = image::codecs::png::PngEncoder::new(&mut bytes);
            if tagged {
                encoder.set_icc_profile(profile.clone()).unwrap();
            }
            // Most of a step below the first nonzero byte. In linear light the raw 16-bit value
            // still gives a nonzero sRGB byte, while half light gives 188.
            let rgb = if alpha { vec![100u16, 32768, 32768, 32768] } else { vec![100, 32768, 32768] };
            let bytes16 = rgb.into_iter().flat_map(u16::to_ne_bytes).collect::<Vec<_>>().repeat(16 * 8);
            let format = if alpha { image::ExtendedColorType::Rgba16 } else { image::ExtendedColorType::Rgb16 };
            encoder.write_image(&bytes16, 16, 8, format).unwrap();
            bytes
        };
        for alpha in [false, true] {
            let tagged = encode(alpha, true);
            let untagged = encode(alpha, false);
            for max_side in [16, 8] {
                let d = with_image_crate(&tagged, max_side).unwrap();
                let frame = &d.frames[0].0;
                let expected_alpha = if alpha { 128 } else { 255 };
                assert_eq!((d.width, d.height, frame.width, frame.height), (16, 8, max_side, max_side / 2));
                let original = with_image_crate_oriented(&tagged, max_side, 1, shrink).unwrap();
                if alpha {
                    assert_eq!(frame.data, original.frames[0].0.data);
                } else {
                    let invalid = frame.data.chunks_exact(4).find(|p| p[0].abs_diff(188) > 2
                        || p[1].abs_diff(188) > 2 || p[2].abs_diff(5) > 2 || p[3] != expected_alpha);
                    assert!(invalid.is_none(), "fit={max_side}: {invalid:?}");
                }
                assert_eq!(with_image_crate(&untagged, max_side).unwrap().frames[0].0.data, original.frames[0].0.data);
                assert_eq!(&original.frames[0].0.data[..4], &[128, 128, 0, expected_alpha]);
            }
        }
    }

    #[test]
    fn directlook_limits_16_bit_png_resize_memory() {
        assert!(png16_resize_fits(8256, 5504, 654, 436));
        assert!(!png16_resize_fits(9000, 9000, 4096, 4096));
    }

    #[cfg(windows)]
    #[test]
    fn directlook_keeps_windows_srgb_16_bit_png_values() {
        use image::ImageEncoder;
        let Some(windows) = std::env::var_os("SystemRoot") else { return };
        let Ok(profile) = std::fs::read(Path::new(&windows).join("System32/spool/drivers/color/sRGB Color Space Profile.icm")) else { return };
        if !crate::profile::is_windows_srgb_profile(&profile) { return; }
        let mut same_name = profile.clone();
        // Change only the creator signature. The profile still has the same description and colour data.
        same_name[80..84].copy_from_slice(b"test");
        let rgb = DynamicImage::ImageRgb16(image::ImageBuffer::from_pixel(16, 8, image::Rgb([100, 511, 32768])));
        let encode = |tagged| {
            let mut bytes = Vec::new();
            let mut encoder = image::codecs::png::PngEncoder::new(&mut bytes);
            if tagged { encoder.set_icc_profile(profile.clone()).unwrap(); }
            let rgb = [100u16, 511, 32768].into_iter().flat_map(u16::to_ne_bytes).collect::<Vec<_>>().repeat(16 * 8);
            encoder.write_image(&rgb, 16, 8, image::ExtendedColorType::Rgb16).unwrap();
            bytes
        };
        for max_side in [16, 8] {
            assert!(tagged_png16(&rgb, max_side, &same_name).is_some());
            let tagged = with_image_crate(&encode(true), max_side).unwrap();
            let untagged = with_image_crate(&encode(false), max_side).unwrap();
            assert_eq!(tagged.frames[0].0.data, untagged.frames[0].0.data);
        }
    }

    #[test]
    fn the_frames_of_an_animation_are_counted_without_decoding() {
        use image::ImageFormat::{Png, WebP};
        let webp = |chunks: &[(&[u8; 4], u32, usize)]| {
            let mut b = b"RIFF\0\0\0\0WEBP".to_vec();
            for (name, size, data) in chunks {
                b.extend_from_slice(*name);
                b.extend_from_slice(&size.to_le_bytes());
                b.extend(vec![0; *data]);
            }
            b
        };
        let film = webp(&[(b"VP8X", 10, 10), (b"ANMF", 5, 6), (b"ANMF", 4, 4), (b"EXIF", 2, 2)]);
        assert_eq!(super::frames_inside(&film, WebP), 2, "an odd size is padded");
        assert_eq!(super::frames_inside(&webp(&[(b"ANMF", u32::MAX, 0), (b"ANMF", 4, 4)]), WebP), 1, "a size past the end ends it");
        assert_eq!(super::frames_inside(b"RIFF", WebP), 0);
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        for (name, size) in [(b"acTL", 8u32), (b"fcTL", 26), (b"IDAT", 3), (b"fcTL", 26), (b"fdAT", 7), (b"IEND", 0)] {
            png.extend_from_slice(&size.to_be_bytes());
            png.extend_from_slice(name);
            png.extend(vec![0xff; size as usize + 4]);
        }
        assert_eq!(super::frames_inside(&png, Png), 2, "not the number in acTL");
    }

    #[test]
    fn the_pictures_of_a_gif_are_counted_without_decoding() {
        let data = |name: &str| Path::new(env!("CARGO_MANIFEST_DIR")).join("../rf-win/tests/data").join(name);
        let count = |b: &[u8]| super::frames_inside(b, image::ImageFormat::Gif);
        let film = std::fs::read(data("look/anim.gif")).unwrap();
        assert_eq!(count(&film), 3);
        assert_eq!(count(&std::fs::read(data("look/a.gif")).unwrap()), 1);
        for end in 0..film.len() {
            assert_eq!(count(&film[..end]), 0, "cut after {end} bytes");
        }
        // two pictures, the second with colours of its own; an extension between them
        let mut made = b"GIF89a\x01\0\x01\0\0\0\0".to_vec();
        made.extend_from_slice(b"\x2c\0\0\0\0\x01\0\x01\0\0\x02\x02\x44\x01\0");
        made.extend_from_slice(b"\x21\xf9\x04\0\0\0\0\0");
        made.extend_from_slice(b"\x2c\0\0\0\0\x01\0\x01\0\x80\x3b\x3b\x3b\x3b\x3b\x3b\x02\x02\x44\x01\0\x3b");
        assert_eq!(count(&made), 2);
        made[28] = 0x55;
        assert_eq!(count(&made), 0, "no block starts like that");
    }

    #[test]
    fn the_linear_table_matches_the_srgb_curve() {
        for i in 0..=100_000u32 {
            let v = i as f32 / 100_000.;
            let s = if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1. / 2.4) - 0.055 };
            assert!((s * 255. - f32::from(srgb_byte(v))).abs() < 0.6, "{v}");
        }
        assert_eq!([-1., f32::NAN, 0., 1., 40., f32::INFINITY, f32::NEG_INFINITY].map(srgb_byte), [0, 0, 0, 255, 255, 255, 0]);
    }

    #[test]
    fn an_alpha_becomes_the_nearest_byte() {
        let round = |a: f32| (a.clamp(0., 1.) * 255.).round() as u8;
        // the numbers around every border between two bytes, where the rounding decides
        for i in 0..255u32 {
            let border = ((i as f32 + 0.5) / 255.).to_bits();
            for a in (border - 8..=border + 8).map(f32::from_bits) {
                assert_eq!(alpha_byte(a), round(a), "{a:?}");
            }
        }
        let odd = [-0., -1., f32::MIN_POSITIVE, 1f32.next_down(), 1., 1f32.next_up(), 40., f32::INFINITY, f32::NEG_INFINITY, f32::NAN];
        assert_eq!(odd.map(alpha_byte), odd.map(round));
        assert_eq!(odd.map(alpha_byte), [0, 0, 0, 255, 255, 255, 255, 255, 0, 0]);
    }

    #[test]
    fn a_plain_exr_looks_the_same_as_the_image_crate_reads_it() {
        use super::super::exr::tests::{ZIP, part, save};
        use exr::prelude::*;
        let (w, h) = (150usize, 70usize);
        let value = |i: usize, seed: usize| ((i * 7919 + seed * 104_729) % 1009) as f32 / 700.;
        let whole = IntegerBounds::from_dimensions((w, h));
        let lines = |compression| Encoding { compression, ..ZIP };
        let tiles = Encoding { blocks: Blocks::Tiles((32, 16).into()), ..ZIP };
        // (larger than its picture on one side and smaller on another, as a crop or an overscan is)
        let moved = IntegerBounds::new((20, -10), (w, h));
        for (n, (encoding, shown)) in [Compression::Uncompressed, Compression::RLE, Compression::ZIP1, Compression::ZIP16, Compression::PIZ, Compression::PXR24]
            .map(|c| (lines(c), whole))
            .into_iter()
            .chain([(tiles, whole), (ZIP, moved), (tiles, moved)])
            .enumerate()
        {
            for (half, alpha) in [(true, true), (true, false), (false, true), (false, false)] {
                let samples = |seed: usize| {
                    let all = (0..w * h).map(|i| value(i, seed));
                    if half { FlatSamples::F16(all.map(f16::from_f32).collect()) } else { FlatSamples::F32(all.collect()) }
                };
                let channels = ["R", "G", "B", "A"][..if alpha { 4 } else { 3 }].iter().zip(1..).map(|(c, i)| (*c, samples(i))).collect();
                let path = save(&format!("plain-{n}-{half}-{alpha}"), shown, vec![part("", (w, h), encoding, channels)]);
                let bytes = std::fs::read(&path).unwrap();
                for max_side in [8192, 64] {
                    let (new, old) = (exr_picture(&path, None, max_side, None).unwrap(), with_image_crate(&bytes, max_side).unwrap());
                    assert_eq!((new.width, new.height, new.orientation), (old.width, old.height, old.orientation));
                    let (new, old) = (&new.frames[0].0, &old.frames[0].0);
                    assert_eq!((new.width, new.height), (old.width, old.height));
                    assert!(new.data == old.data, "{encoding:?} {shown:?} half {half} alpha {alpha} {max_side}");
                }
                assert_eq!(super::super::exr::layers(&path).unwrap().size, (w as u32, h as u32));
                std::fs::remove_file(path).unwrap();
            }
        }
    }
}
