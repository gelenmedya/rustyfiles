//! One frame of an image sequence, for playing: what is wrong with a file is told apart (gone, held by another program, still being
//! written, damaged), and nothing is ever shown in a frame's place. The viewer's own reader falls back to whatever Windows can say
//! about a file (a small thumbnail, half a picture): right for one file somebody opened, wrong in the middle of a film.

use std::io::{Cursor, Read};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};

use image::{ImageDecoder, ImageFormat, ImageReader};

use crate::thumbs::Bgra;

// (the paths are written out because the Linux build takes this file from here too)
#[path = "frame_rows.rs"]
mod rows;
#[cfg(any(windows, target_os = "macos"))]
#[path = "frame_exr.rs"]
mod exr_rows;
#[cfg(any(windows, target_os = "macos"))]
use exr_rows::Place;
/// (only OpenEXR files are read in pieces, and not in the Linux app)
#[cfg(not(any(windows, target_os = "macos")))]
type Place = std::convert::Infallible;

/// Why a frame has no picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Fault {
    /// No such file (any more).
    Missing,
    /// Another program holds it.
    Locked,
    /// Written to a moment ago and not a whole picture yet.
    Unfinished,
    /// The drive or the share does not answer.
    Unreachable,
    /// Not a picture, or not all of it.
    Damaged,
    /// Its header asks for more memory than one picture may have.
    TooLarge,
    /// It has no such layer (see [`Pass`]).
    NoLayer,
}

/// The layer of an OpenEXR film that is shown in place of the finished picture.
#[derive(Clone, Debug, PartialEq)]
pub struct Pass {
    /// As the list of layers names it.
    pub layer: String,
    /// The numbers shown as black and as white in a layer that is no light. One range for the whole film: with one of its own for every
    /// frame a depth would flicker.
    pub range: Option<(f32, f32)>,
}

/// A frame ready to be drawn.
pub struct Picture {
    pub pixels: Bgra,
    /// The alphas of the file, a byte a pixel, where one of them is not the alpha of `pixels`: a glow is shown covering as much as it
    /// shines, and in the file it covers nothing.
    pub file_alpha: Option<Vec<u8>>,
    /// The size in the file, turned upright.
    pub width: u32,
    pub height: u32,
    pub see_through: bool,
    pub exif: Vec<(String, String)>,
}

/// A frame's file read from the disk and its header understood: how much memory the rest will take is known before it is taken.
pub struct Opened {
    bytes: Vec<u8>,
    #[cfg(any(windows, target_os = "macos"))]
    place: exr_rows::Place,
    pass: Option<Pass>,
    format: ImageFormat,
    fresh: bool,
    size: (u32, u32),
    /// The memory it takes to read the picture whole, the file not counted.
    whole: u64,
    /// It is unpacked row by row, straight into the size asked for (see [`rows`]).
    in_rows: bool,
    /// An 8-bit PNG's own colours, where the picture has to be made sRGB from them.
    profile: Option<Vec<u8>>,
}

/// No frame is this big; a file that is (a multi-page TIFF, a wrong extension) is not read into memory to find that out.
const MAX_FILE: u64 = 1 << 30;

/// A picture that does not read this soon after the file was written to is taken for one still being written.
const FRESH: Duration = Duration::from_secs(10);

/// The computer's memory in bytes: all of it, and what nothing uses at the moment.
#[derive(Clone, Copy, Debug)]
pub struct Memory {
    pub total: u64,
    pub free: u64,
}

/// `None` when it cannot be told.
pub fn memory() -> Option<Memory> {
    #[cfg(windows)]
    {
        use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        unsafe { GlobalMemoryStatusEx(&mut m) }.ok().map(|()| Memory { total: m.ullTotalPhys, free: m.ullAvailPhys })
    }
    #[cfg(not(windows))]
    {
        let text = std::fs::read_to_string("/proc/meminfo").ok()?;
        let of = |what: &str| Some(text.lines().find_map(|l| l.strip_prefix(what))?.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()? * 1024);
        Some(Memory { total: of("MemTotal:")?, free: of("MemAvailable:")? })
    }
}

/// Whether this computer's own decoders read the format, by its extension.
pub fn playable(ext: &str) -> bool {
    format_of(ext).is_some_and(|f| f.reading_enabled())
}

fn format_of(ext: &str) -> Option<ImageFormat> {
    ImageFormat::from_extension(ext)
}

/// How many frames of a format are worth reading at once on `cores` cores, one thread each. Two are left for the window and everything
/// else. Pictures read whole wait for each other in memory: more of them than this at once are not ready sooner.
pub fn at_once(ext: &str, cores: usize) -> usize {
    match format_of(ext) {
        Some(ImageFormat::OpenExr) if cfg!(any(windows, target_os = "macos")) => cores.saturating_sub(2).clamp(1, 24),
        Some(ImageFormat::OpenExr) => (cores / 6).clamp(1, 3),
        Some(ImageFormat::Png) => cores.saturating_sub(2).clamp(1, 24),
        _ => (cores * 3 / 4).clamp(1, 12),
    }
}

fn io_fault(e: &std::io::Error) -> Fault {
    #[cfg(windows)]
    match e.raw_os_error() {
        // access denied is what a file that is being deleted answers while somebody still has it open
        Some(5 | 32 | 33 | 303) => return Fault::Locked,
        // not ready, bad network path, network busy, device gone, the network name is gone, timeout, device not connected
        Some(21 | 53 | 54 | 55 | 59 | 64 | 67 | 121 | 433 | 1117 | 1167 | 1231 | 1232) => return Fault::Unreachable,
        _ => {}
    }
    match e.kind() {
        std::io::ErrorKind::NotFound => Fault::Missing,
        std::io::ErrorKind::PermissionDenied => Fault::Locked,
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::NotConnected => Fault::Unreachable,
        _ => Fault::Damaged,
    }
}

/// Reads the file and its header; of an OpenEXR file with a part for every layer only the one that is shown (`pass`: another than the
/// finished picture).
pub fn open(path: &Path, pass: Option<&Pass>) -> Result<Opened, Fault> {
    let mut file = std::fs::File::open(path).map_err(|e| io_fault(&e))?;
    let meta = file.metadata().map_err(|e| io_fault(&e))?;
    let fresh = meta.modified().is_ok_and(|m| SystemTime::now().duration_since(m).is_ok_and(|age| age < FRESH));
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let mut bytes = Vec::new();
    #[cfg(any(windows, target_os = "macos"))]
    if format_of(ext) == Some(ImageFormat::OpenExr) {
        file.by_ref().take(8).read_to_end(&mut bytes).map_err(|e| io_fault(&e))?;
        if exr_rows::in_parts(&bytes) {
            let place;
            (bytes, place) = exr_rows::read_part(&mut file, meta.len(), bytes, pass).map_err(|e| io_fault(&e))?;
            if let Some(place) = place {
                return from_bytes(bytes, Some(place), ext, fresh, pass);
            }
        }
    }
    if meta.len() > MAX_FILE {
        return Err(Fault::TooLarge);
    }
    bytes.reserve_exact((meta.len() as usize).saturating_sub(bytes.len()));
    file.read_to_end(&mut bytes).map_err(|e| io_fault(&e))?;
    from_bytes(bytes, None, ext, fresh, pass)
}

/// What is shown as black and as white in this frame of a layer that is no light, at the size the film is shown in (where a picture is
/// made smaller, its darkest and its brightest points go).
#[cfg(any(windows, target_os = "macos"))]
pub fn range(path: &Path, layer: &str, max_side: u32) -> Result<(f32, f32), Fault> {
    let frame = open(path, Some(&Pass { layer: layer.to_owned(), range: None }))?;
    let threads = crate::look::exr::threads().div_ceil(2);
    let ask = crate::look::exr::Request { layer: Some(layer), max_side: max_side.max(16), threads, range: None, cancel: None };
    let read = crate::look::exr::read_from(frame.place.file(&frame.bytes), frame.place.len(), &ask);
    read.ok().and_then(|(_, range)| range).ok_or_else(|| frame.bad())
}

/// (the layers of OpenEXR files are not read in the Linux app so far)
#[cfg(not(any(windows, target_os = "macos")))]
pub fn range(_path: &Path, _layer: &str, _max_side: u32) -> Result<(f32, f32), Fault> {
    Err(Fault::NoLayer)
}

/// `place`: where in the file the bytes are from, when they are not all of it.
fn from_bytes(bytes: Vec<u8>, place: Option<Place>, ext: &str, fresh: bool, pass: Option<&Pass>) -> Result<Opened, Fault> {
    // what is in the file decides, and only a format without a mark of its own (TGA) is taken from the name
    let bad = if fresh { Fault::Unfinished } else { Fault::Damaged };
    let format = image::guess_format(&bytes).ok().or_else(|| format_of(ext).filter(|f| *f == ImageFormat::Tga)).ok_or(bad)?;
    #[cfg(any(windows, target_os = "macos"))]
    if format == ImageFormat::OpenExr {
        let place = place.unwrap_or_else(|| Place::whole(bytes.len()));
        let (size, in_rows) = exr_rows::facts(place.file(&bytes), pass).map_err(|_| bad)?.ok_or(Fault::NoLayer)?;
        // the picture, and as much again for its pieces
        let whole = u64::from(size.0) * u64::from(size.1) * 8;
        if crate::look::decode::too_large(whole / 2) {
            return Err(Fault::TooLarge);
        }
        return Ok(Opened { bytes, place, pass: pass.cloned(), format, fresh, size, whole, in_rows, profile: None });
    }
    let _ = place;
    if pass.is_some() {
        return Err(Fault::NoLayer);
    }
    let (size, colour, profiled, profile) = {
        let decoder = ImageReader::with_format(Cursor::new(&bytes), format).into_decoder().map_err(|_| bad)?;
        let (w, h) = decoder.dimensions();
        if w == 0 || h == 0 {
            return Err(bad);
        }
        let colour = decoder.total_bytes();
        // A 16-bit PNG with colours of its own is made sRGB from all its bits when it stands (`decode::tagged_png16`). Row by row only
        // 8 of them would be left, in the file's colours: such a film would change its colours whenever it stops.
        // (one with 8 bits loses nothing that way, and is made sRGB at the size it is shown in, as when it stands)
        #[cfg(windows)]
        let (profiled, profile) = {
            use image::ColorType::{Rgb8, Rgb16, Rgba8};
            let mut decoder = decoder;
            let kind = decoder.color_type();
            let managed = format == ImageFormat::Png && matches!(kind, Rgb8 | Rgba8 | Rgb16);
            let profile = if managed { decoder.icc_profile().ok().flatten().filter(|p| crate::look::decode::own_colours(p)) } else { None };
            if kind == Rgb16 { (profile.is_some(), None) } else { (false, profile) }
        };
        #[cfg(not(windows))]
        let (profiled, profile) = (false, None);
        ((w, h), colour, profiled, profile)
    };
    let rgba = u64::from(size.0) * u64::from(size.1) * 4;
    if crate::look::decode::too_large(colour.max(rgba)) {
        return Err(Fault::TooLarge);
    }
    // the picture in its own colours, the same as RGBA, and for OpenEXR its rows once more
    let twice = if format == ImageFormat::OpenExr { 2 } else { 1 };
    if format == ImageFormat::Jpeg && !jpeg_is_whole(&bytes) {
        return Err(bad);
    }
    // (byte 28 of a PNG says that its rows come in another order)
    let in_rows = format == ImageFormat::Png && bytes.get(28) == Some(&0) && !profiled;
    // (made smaller with its 16 bits, it passes through four floats a pixel)
    let floats = if profiled { rgba * 4 } else { 0 };
    Ok(Opened {
        #[cfg(any(windows, target_os = "macos"))]
        place: Place::whole(bytes.len()),
        bytes,
        pass: None,
        format,
        fresh,
        size,
        whole: colour * twice + rgba + floats,
        in_rows,
        profile,
    })
}

impl Opened {
    /// The memory (bytes) that [`Opened::picture`] needs while it works, the file itself included.
    pub fn cost(&self, max_side: u32) -> u64 {
        // (beside the small picture there are a few strips of the large one)
        const STRIPS: u64 = 8 << 20;
        let (w, h) = rows::fit(self.size.0, self.size.1, max_side.max(16));
        let work = if self.in_rows { u64::from(w) * u64::from(h) * 4 + STRIPS } else { self.whole };
        // (the small picture without its alpha, Windows' copy of that, and the sRGB one)
        let colours = if self.profile.is_some() { u64::from(w) * u64::from(h) * 10 } else { 0 };
        self.bytes.len() as u64 + work.min(self.whole) + colours
    }

    /// The picture for the running film, its longer side at most `max_side`: made on this thread alone, because the frames after it are
    /// being made on others. Once it is `unwanted` it ends soon, with any fault.
    pub fn picture(self, max_side: u32, unwanted: &AtomicBool) -> Result<Picture, Fault> {
        use rows::No;
        let max_side = max_side.max(16);
        let small = match self.format {
            ImageFormat::Png if self.in_rows => rows::png(&self.bytes, max_side, unwanted),
            #[cfg(any(windows, target_os = "macos"))]
            ImageFormat::OpenExr => exr_rows::read(self.place.file(&self.bytes), self.pass.as_ref(), max_side, unwanted),
            _ => Err(No::NotThisWay),
        };
        match small {
            #[cfg(windows)]
            Ok(mut s) if self.profile.is_some() => {
                self.to_srgb(&mut s.pixels);
                Ok(Picture { pixels: s.pixels, file_alpha: s.file_alpha, width: s.size.0, height: s.size.1, see_through: s.see_through, exif: Vec::new() })
            }
            Ok(s) => Ok(Picture { pixels: s.pixels, file_alpha: s.file_alpha, width: s.size.0, height: s.size.1, see_through: s.see_through, exif: Vec::new() }),
            Err(No::Broken) => Err(self.bad()),
            Err(No::NotThisWay) if self.format == ImageFormat::OpenExr => {
                // (the usual reader takes the mean of the light, which would flash when the film stops: see `rows`)
                let p = self.read_whole(u32::MAX, 1)?;
                let small = rows::Shrink::picture(&p.pixels, p.file_alpha.as_deref(), max_side).ok_or(Fault::Damaged)?;
                Ok(Picture { pixels: small.pixels, file_alpha: small.file_alpha, ..p })
            }
            Err(No::NotThisWay) => self.read_whole(max_side, 1),
        }
    }

    /// The picture for looking at while the film stands, as soon as it can be had.
    pub fn whole(self, max_side: u32) -> Result<Picture, Fault> {
        self.read_whole(max_side, std::thread::available_parallelism().map_or(1, |n| n.get()).min(8))
    }

    /// The colours of an 8-bit PNG as `decode::still` makes them; each pixel keeps its alpha. A broken profile leaves them as they are.
    #[cfg(windows)]
    fn to_srgb(&self, pixels: &mut Bgra) {
        let Some(profile) = &self.profile else { return };
        let rgb: Vec<u8> = pixels.data.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0]]).collect();
        if let Some(srgb) = crate::profile::profile_to_srgb(profile, pixels.width, pixels.height, &rgb, 8) {
            for (to, from) in pixels.data.as_chunks_mut::<4>().0.iter_mut().zip(srgb.as_chunks::<4>().0) {
                (to[0], to[1], to[2]) = (from[2], from[1], from[0]);
            }
        }
    }

    fn bad(&self) -> Fault {
        if self.fresh { Fault::Unfinished } else { Fault::Damaged }
    }

    fn read_whole(&self, max_side: u32, threads: usize) -> Result<Picture, Fault> {
        let decoded = match self.format {
            #[cfg(any(windows, target_os = "macos"))]
            ImageFormat::OpenExr => {
                let (layer, range) = self.pass.as_ref().map_or((None, None), |p| (Some(p.layer.as_str()), p.range));
                let ask = crate::look::exr::Request { layer, max_side, threads, range, cancel: None };
                crate::look::exr::read_from(self.place.file(&self.bytes), self.place.len(), &ask).map(|(picture, _)| picture)
            }
            _ => {
                let _ = threads;
                crate::look::decode::still(&self.bytes, self.format, max_side)
            }
        };
        let decoded = decoded.map_err(|e| {
            log::debug!("sequence frame: {e:#}");
            self.bad()
        })?;
        let (width, height) = (decoded.width, decoded.height);
        let (pixels, _) = decoded.frames.into_iter().next().ok_or(Fault::Damaged)?;
        let see_through = pixels.data.chunks_exact(4).any(|p| p[3] < 255);
        Ok(Picture { pixels, file_alpha: decoded.file_alpha, width, height, see_through, exif: decoded.exif })
    }
}

/// What a file's header alone says.
pub struct Facts {
    pub size: (u32, u32),
    /// A camera's or a phone's name is in it.
    pub camera: bool,
}

/// [`Facts`] of a picture, without reading its pixels.
pub fn facts(path: &Path) -> Option<Facts> {
    let mut decoder = ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_decoder().ok()?;
    let camera = decoder.exif_metadata().ok().flatten().is_some_and(|raw| names_camera(&raw));
    Some(Facts { size: decoder.dimensions(), camera })
}

/// Whether an EXIF block's first directory has the maker (0x010F) or the model (0x0110) in it.
fn names_camera(exif: &[u8]) -> bool {
    let little = exif.starts_with(b"II");
    let word = |at: usize| exif.get(at..at + 2).map(|b| if little { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) });
    let (Some(a), Some(b)) = (word(4), word(6)) else { return false };
    let first = if little { usize::from(b) << 16 | usize::from(a) } else { usize::from(a) << 16 | usize::from(b) };
    let entries = usize::from(word(first).unwrap_or(0));
    (0..entries).map_while(|i| word(first + 2 + i * 12)).any(|tag| matches!(tag, 0x010F | 0x0110))
}

/// Whether a JPEG has its end mark after its pixels. The decoder fills what is missing with grey and says nothing, so a frame cut in
/// half (a copy that stopped, a render still being written) would be shown as if it were one.
fn jpeg_is_whole(bytes: &[u8]) -> bool {
    // over the header's parts first: a small preview in there has an end mark of its own
    let mut i = 2;
    while let Some(&[0xFF, mark, a, b]) = bytes.get(i..i + 4) {
        if mark == 0xDA {
            return bytes[i..].windows(2).rev().any(|w| w == [0xFF, 0xD9]);
        }
        i += if mark == 0xFF { 1 } else { 2 + usize::from(u16::from_be_bytes([a, b])) };
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(format: ImageFormat, w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x * 7) as u8, (y * 5) as u8, (x * y) as u8]));
        let mut out = Cursor::new(Vec::new());
        let img = image::DynamicImage::ImageRgb8(img);
        let img = if matches!(format, ImageFormat::OpenExr | ImageFormat::Hdr) { image::DynamicImage::ImageRgb32F(img.into_rgb32f()) } else { img };
        img.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    fn formats() -> impl Iterator<Item = (ImageFormat, &'static str)> {
        [
            (ImageFormat::Png, "png"),
            (ImageFormat::Jpeg, "jpg"),
            (ImageFormat::Bmp, "bmp"),
            (ImageFormat::Tiff, "tif"),
            (ImageFormat::Tga, "tga"),
            (ImageFormat::WebP, "webp"),
            (ImageFormat::Qoi, "qoi"),
            (ImageFormat::OpenExr, "exr"),
            (ImageFormat::Hdr, "hdr"),
        ]
        .into_iter()
        .filter(|(_, ext)| playable(ext))
    }

    fn small(opened: Opened, max_side: u32) -> Result<Picture, Fault> {
        opened.picture(max_side, &AtomicBool::new(false))
    }

    fn read(bytes: &[u8], ext: &str, fresh: bool) -> Result<Picture, Fault> {
        small(from_bytes(bytes.to_vec(), None, ext, fresh, None)?, 4096)
    }

    #[test]
    fn a_whole_frame_of_every_format_reads_at_its_size_and_smaller() {
        for (format, ext) in formats() {
            let bytes = picture(format, 160, 90);
            let p = read(&bytes, ext, false).unwrap_or_else(|f| panic!("{ext}: {f:?}"));
            assert_eq!((p.width, p.height, p.pixels.width, p.pixels.height, p.see_through), (160, 90, 160, 90, false), "{ext}");
            let small = small(from_bytes(bytes, None, ext, false, None).unwrap(), 40).unwrap();
            assert_eq!((small.width, small.height, small.pixels.width), (160, 90, 40), "{ext}: the file's own size is still told");
        }
    }

    #[test]
    fn a_frame_cut_short_is_damaged_and_never_half_a_picture() {
        for (format, ext) in formats() {
            let whole = picture(format, 160, 90);
            for part in [0, 1, 10, 100, whole.len() / 4, whole.len() / 2, whole.len() * 9 / 10] {
                let got = read(&whole[..part.min(whole.len())], ext, false).map(|_| ());
                assert_eq!(got, Err(Fault::Damaged), "{ext}, {part} of {} bytes", whole.len());
            }
            let half = read(&whole[..whole.len() / 2], ext, true).map(|_| ());
            assert_eq!(half, Err(Fault::Unfinished), "{ext}: written to a moment ago");
        }
    }

    /// Every row is there and only the end of the file is not: the film shows it, and the whole reading says what is wrong.
    #[test]
    fn a_png_with_nothing_missing_but_its_end_still_plays() {
        let png = picture(ImageFormat::Png, 160, 90);
        let cut = &png[..png.len() - 12];
        assert_eq!(read(cut, "png", false).map(|p| p.pixels.data), read(&png, "png", false).map(|p| p.pixels.data));
        assert_eq!(from_bytes(cut.to_vec(), None, "png", false, None).unwrap().whole(4096).map(|_| ()), Err(Fault::Damaged));
    }

    #[test]
    fn a_header_overwritten_with_nonsense_is_damaged() {
        for (format, ext) in formats() {
            let mut bytes = picture(format, 160, 90);
            bytes[..16].fill(0xAB);
            assert!(read(&bytes, ext, false).is_err(), "{ext}");
        }
    }

    #[test]
    fn a_picture_of_another_format_under_the_name_is_still_the_picture() {
        assert!(read(&picture(ImageFormat::Jpeg, 32, 32), "png", false).is_ok());
    }

    /// A header that asks for 60000 × 60000 is refused before any memory is taken for it.
    #[test]
    fn a_huge_size_in_the_header_is_refused() {
        let mut png = picture(ImageFormat::Png, 16, 16);
        png[16..20].copy_from_slice(&60_000u32.to_be_bytes());
        png[20..24].copy_from_slice(&60_000u32.to_be_bytes());
        let crc = crc32(&png[12..29]);
        png[29..33].copy_from_slice(&crc.to_be_bytes());
        assert_eq!(read(&png, "png", false).map(|_| ()), Err(Fault::TooLarge));
        let mut bmp = picture(ImageFormat::Bmp, 16, 16);
        bmp[18..22].copy_from_slice(&60_000u32.to_le_bytes());
        bmp[22..26].copy_from_slice(&60_000u32.to_le_bytes());
        assert!(matches!(read(&bmp, "bmp", false), Err(Fault::TooLarge | Fault::Damaged)));
    }

    fn crc32(bytes: &[u8]) -> u32 {
        !bytes.iter().fold(!0u32, |crc, b| (0..8).fold(crc ^ u32::from(*b), |c, _| if c & 1 == 1 { c >> 1 ^ 0xEDB8_8320 } else { c >> 1 }))
    }

    #[test]
    fn what_is_wrong_with_the_file_is_told_apart() {
        let dir = std::env::temp_dir().join(format!("rf-frame-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.0001.png");
        assert_eq!(open(&path, None).map(|_| ()), Err(Fault::Missing));
        std::fs::write(&path, picture(ImageFormat::Png, 16, 16)).unwrap();
        assert!(open(&path, None).is_ok());
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let held = std::fs::OpenOptions::new().write(true).share_mode(0).open(&path).unwrap();
            assert_eq!(open(&path, None).map(|_| ()), Err(Fault::Locked));
            drop(held);
            assert!(open(&path, None).is_ok(), "let go again");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_camera_is_known_by_its_name_in_the_exif() {
        // one entry: Orientation, Make; in both byte orders; and nonsense
        let block = |tag: u16, little: bool| {
            let mut b = if little { b"II*\0\x08\0\0\0\x01\0".to_vec() } else { b"MM\0*\0\0\0\x08\0\x01".to_vec() };
            b.extend(if little { tag.to_le_bytes() } else { tag.to_be_bytes() });
            b.extend([0; 14]);
            b
        };
        for little in [true, false] {
            assert!(names_camera(&block(0x010F, little)));
            assert!(!names_camera(&block(0x0112, little)));
        }
        assert!(!names_camera(b"II*\0\xFF\xFF\xFF\xFF"));
        assert!(!names_camera(b""));
    }

    #[test]
    fn the_memory_a_frame_needs_is_known_before() {
        let png = from_bytes(picture(ImageFormat::Png, 100, 50), None, "png", false, None).unwrap();
        assert!((35_000..60_000).contains(&png.cost(4096)), "{}", png.cost(4096));
        // a 4K frame for a window of half its width: the file, the small picture and a few strips, and never the 58 MB of it whole
        let large = Opened { bytes: vec![0; 12 << 20], size: (3840, 2160), whole: 58 << 20, in_rows: true, ..png };
        assert!((25 << 20..30 << 20).contains(&large.cost(1920)), "{}", large.cost(1920));
    }

    /// Every kind of PNG looks the same in the film (row by row) and when it stands (read whole).
    #[test]
    fn a_png_plays_as_it_stands() {
        use image::DynamicImage;
        let (w, h) = (61, 33);
        let rgba = image::Rgba32FImage::from_fn(w, h, |x, y| image::Rgba([x as f32 / 60., y as f32 / 32., (x * y % 17) as f32 / 16., (x + y) as f32 / 92.]));
        let all = DynamicImage::ImageRgba32F(rgba);
        let kinds: [DynamicImage; 8] = [
            all.to_luma8().into(), all.to_luma_alpha8().into(), all.to_rgb8().into(), all.to_rgba8().into(),
            all.to_luma16().into(), all.to_luma_alpha16().into(), all.to_rgb16().into(), all.to_rgba16().into(),
        ];
        for picture in kinds {
            let mut out = Cursor::new(Vec::new());
            picture.write_to(&mut out, ImageFormat::Png).unwrap();
            let open = || from_bytes(out.get_ref().clone(), None, "png", false, None).unwrap();
            assert!(open().in_rows);
            let (film, still) = (small(open(), 4096).unwrap(), open().whole(4096).unwrap());
            assert_eq!((film.width, film.height, film.see_through), (still.width, still.height, still.see_through), "{:?}", picture.color());
            assert!(film.pixels.data == still.pixels.data, "{:?}", picture.color());
            let side = small(open(), 30).unwrap().pixels;
            assert_eq!((side.width, side.height), (30, 16));
        }
    }

    /// A 16-bit PNG with a profile looks the same in the film, when it stands and opened alone, and not as its bare numbers do.
    #[cfg(windows)]
    #[test]
    fn a_film_of_16_bit_pngs_plays_in_the_colours_of_their_profile() {
        use image::ImageEncoder;
        let linear = include_bytes!("../../../rf-win/tests/data/linear16.png");
        let profile = image::codecs::png::PngDecoder::new(Cursor::new(&linear[..])).unwrap().icc_profile().unwrap().unwrap();
        let encode = |tagged: bool| {
            let mut out = Vec::new();
            let mut encoder = image::codecs::png::PngEncoder::new(&mut out);
            if tagged {
                encoder.set_icc_profile(profile.clone()).unwrap();
            }
            let samples: Vec<u8> = [100u16, 32768, 32768].into_iter().flat_map(u16::to_ne_bytes).collect::<Vec<_>>().repeat(64 * 32);
            encoder.write_image(&samples, 64, 32, image::ExtendedColorType::Rgb16).unwrap();
            out
        };
        let open = |tagged| from_bytes(encode(tagged), None, "png", false, None).unwrap();
        assert!(!open(true).in_rows && open(false).in_rows);
        for side in [64, 32] {
            let (film, still) = (small(open(true), side).unwrap(), open(true).whole(side).unwrap());
            let alone = crate::look::decode::with_image_crate(&encode(true), side).unwrap();
            assert!(film.pixels.data == still.pixels.data && film.pixels.data == alone.frames[0].0.data, "{side}");
            let p = &film.pixels.data[..4];
            assert!(p[0].abs_diff(188) <= 2 && p[1].abs_diff(188) <= 2 && p[2].abs_diff(5) <= 2 && p[3] == 255, "{side}: {p:?}");
            assert_eq!(small(open(false), side).unwrap().pixels.data[..4], [128, 128, 0, 255]);
        }
    }

    /// An 8-bit one too, and it is still unpacked row by row.
    #[cfg(windows)]
    #[test]
    fn a_film_of_8_bit_pngs_plays_in_the_colours_of_their_profile() {
        use image::ImageEncoder;
        let linear = include_bytes!("../../../rf-win/tests/data/linear16.png");
        let profile = image::codecs::png::PngDecoder::new(Cursor::new(&linear[..])).unwrap().icc_profile().unwrap().unwrap();
        for (kind, pixel) in [(image::ExtendedColorType::Rgb8, &[10u8, 128, 60][..]), (image::ExtendedColorType::Rgba8, &[10, 128, 60, 90][..])] {
            let encode = |tagged: bool| {
                let mut out = Vec::new();
                let mut encoder = image::codecs::png::PngEncoder::new(&mut out);
                if tagged {
                    encoder.set_icc_profile(profile.clone()).unwrap();
                }
                encoder.write_image(&pixel.repeat(64 * 32), 64, 32, kind).unwrap();
                out
            };
            let open = |tagged| from_bytes(encode(tagged), None, "png", false, None).unwrap();
            assert!(open(true).in_rows && open(true).cost(64) > open(false).cost(64));
            for side in [64, 32] {
                let (film, still) = (small(open(true), side).unwrap(), open(true).whole(side).unwrap());
                let plain = small(open(false), side).unwrap();
                let near = film.pixels.data.iter().zip(&still.pixels.data).all(|(f, s)| f.abs_diff(*s) <= 2);
                assert!(near, "{side} {kind:?}: {:?} {:?}", &film.pixels.data[..4], &still.pixels.data[..4]);
                assert!(film.pixels.data[1] > plain.pixels.data[1] + 30 && film.pixels.data[3] == plain.pixels.data[3], "{side} {kind:?}");
            }
        }
    }

    #[test]
    fn a_frame_nobody_wants_any_more_is_given_up() {
        for (format, ext) in formats() {
            let opened = from_bytes(picture(format, 160, 90), None, ext, false, None).unwrap();
            assert!(!opened.in_rows || opened.picture(4096, &AtomicBool::new(true)).is_err(), "{ext}");
        }
    }
}
