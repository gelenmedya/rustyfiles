//! Which codec a video or sound file holds ("H.264", "ProRes 422 HQ", "AV1"), for the Format line of the preview pane.
//!
//! The extension names the box and not what is in it: an .mp4 can hold H.264, HEVC or AV1, a .mov can hold ProRes, and an .m4a
//! can hold AAC or lossless ALAC. Only headers are read: MP4 / MOV, Matroska / WebM, AVI, WMV / WMA (ASF), FLV, MPEG transport and
//! program streams, MXF, Ogg, R3D, RealMedia, NSV, DV and a few old ones. A file with a picture gives its video codec, and with it
//! its sound and subtitle tracks (discussions 8889 and 1897). A name that is not known here is shown as the four letters the file has.
//!
//! A camera's raw photo is named after its maker ("Canon RAW"), a .dng "Digital Negative", and an ordinary picture by what the
//! letters of its format stand for ("Portable Network Graphics"). A game's texture says how its pixels are packed ("BC7 (sRGB)"),
//! and so does a film's OpenEXR ("OpenEXR (DWAA, half float)").

#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::media_duration::{ebml_elem_at, find_iso_box, read_at, read_ebml_id, read_ebml_size, read_iso_box};

type Name = Cow<'static, str>;

/// How much of a file without a table of contents at its start (MPEG streams, MXF) is searched for its codec.
const HEAD: usize = 1 << 20;
/// A track's description is far smaller than this; a broken length must not ask for more.
const ENTRY_MAX: u64 = 4096;

/// What the Format line says of a file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Format {
    pub name: String,
    /// The sound and the subtitles that go with a picture, in the file's order. Empty for every other kind of file.
    pub sounds: Vec<Track>,
    pub subtitles: Vec<Track>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Track {
    pub codec: Cow<'static, str>,
    pub channels: Option<u16>,
    /// The code in the file ("eng", "pt-BR"); `None` where it says nothing.
    pub language: Option<String>,
    /// Subtitles meant to be shown even to somebody who understands the sound.
    pub forced: bool,
}

/// The format; `None` for a file not read here, or one whose extension already is the format (MP3, FLAC, WAV).
pub fn format(path: &Path) -> Option<Format> {
    let only = |name: String| Format { name, ..Default::default() };
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    // bare pictures without any header: the name is all there is to go by
    if ext == "yuv" && len > 0 {
        return Some(only("Uncompressed YUV".into()));
    }
    if let Some(brand) = raw_brand(&ext) {
        let raw = raw_photo(&mut f, len, &ext, brand);
        if raw.is_some() || !is_image_ext(&ext) {
            return raw.map(only);
        }
    }
    if is_image_ext(&ext) {
        let b = start(&mut f, 4096)?;
        return texture_format(&b)
            .or_else(|| open_exr(&start(&mut f, 1 << 16)?))
            .or_else(|| tiff_name(&mut f, &b, &ext).or_else(|| image_name(&b, &ext)).map(str::to_string))
            .map(only);
    }
    format_of(&mut f, len, is_sound_ext(&ext))
}

/// The four kinds that Settings turns on and off one by one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Video,
    Image,
    RawImage,
    Audio,
}

/// The kind of a file with this ending, if it can have a format line; `None` leaves it to the file list's own kinds.
pub fn media_kind(ext: &str) -> Option<MediaKind> {
    // (.tif comes first: it is in the raw list only for the few cameras that wrote their raw photos under that name)
    if is_image_ext(ext) {
        Some(MediaKind::Image)
    } else if raw_brand(ext).is_some() {
        Some(MediaKind::RawImage)
    } else if is_sound_ext(ext) || ext == "mp2" {
        Some(MediaKind::Audio)
    } else {
        is_other_video_ext(ext).then_some(MediaKind::Video)
    }
}

/// Names of video and sound files that the file list's kinds do not count as either, and that are read here all the same.
/// Some mean something else more often (.ts is TypeScript, .mod a module): only the bytes give such a file a format.
fn is_other_video_ext(ext: &str) -> bool {
    matches!(
        ext,
        "ogv" | "asf" | "m2v" | "m1v" | "vob" | "3g2" | "f4v" | "f4p" | "f4a" | "f4b" | "divx" | "m4b" | "m4p" | "mka" | "oga" | "mp2" | "mpe" | "mpv"
            | "ts" | "mod" | "svi" | "dv" | "crm" | "yuv" | "rm" | "rmvb" | "nsv" | "roq" | "amv" | "gifv" | "qt" | "drc" | "viv"
            | "ari" | "264" | "h264" | "265" | "h265" | "hevc"
    )
}

/// In a sound file the pictures are its cover or its chapters, never the format somebody asks about.
fn is_sound_ext(ext: &str) -> bool {
    matches!(ext, "m4a" | "m4b" | "m4p" | "f4a" | "f4b" | "mka" | "wma" | "ogg" | "oga" | "opus")
}

/// [`format`] from any reader of `len` bytes. `sound`: the file is named as a sound file.
pub fn format_of<R: Read + Seek>(r: &mut R, len: u64, sound: bool) -> Option<Format> {
    let mut head = [0u8; 16];
    read_at(r, 0, &mut head)?;
    let mut found = Found::default();
    match head {
        [0x1A, 0x45, 0xDF, 0xA3, ..] => matroska(r, len, &mut found)?,
        [b'R', b'I', b'F', b'F', _, _, _, _, b'A', b'V', b'I', ..] => avi(&start(r, 256 << 10)?, &mut found),
        ASF_HEADER => asf(r, len, &mut found)?,
        [b'F', b'L', b'V', ..] => found.video(flv(r, len)?),
        [b'O', b'g', b'g', b'S', ..] => ogg(&start(r, 4096)?, &mut found),
        [_, _, _, _, b'R', b'E', b'D', b'1' | b'2', ..] => found.video("REDCODE RAW".into()),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'A', b'M', b'V', ..] => found.video("AMV".into()),
        [b'.', b'R', b'M', b'F', ..] => real_media(&start(r, 64 << 10)?, &mut found)?,
        [b'N', b'S', b'V', b'f' | b's', ..] => nsv(&start(r, HEAD)?, &mut found)?,
        [0x84, 0x10, 0xFF, 0xFF, 0xFF, 0xFF, ..] => found.video("RoQ".into()),
        [b'A', b'R', b'R', b'I', ..] => found.video("ARRIRAW".into()),
        [b'B', b'B', b'C', b'D', ..] => found.video("Dirac".into()),
        [0, _, _, b'\r', b'\n', b'V', b'e', b'r', b's', b'i', b'o', b'n', b':', b'V', b'i', b'v'] => found.video("Vivo".into()),
        [0, 0, 1, 0xBA | 0xB3, ..] => found.video(raw_stream(&start(r, HEAD)?)?.into()),
        [0x06, 0x0E, 0x2B, 0x34, ..] => found.video(mxf(&start(r, HEAD)?)?),
        [_, _, _, _, k @ ..] if ISO_FIRST.iter().any(|b| k.starts_with(*b)) => iso(r, len, &mut found)?,
        _ => {
            let b = start(r, HEAD)?;
            match transport_stream(&b, &mut found) {
                Some(()) => {}
                None if is_mp2(&b) => found.sound("MP2".into()),
                None => found.video(dv(&b).or_else(|| raw_stream(&b))?.into()),
            }
        }
    }
    found.pick(sound)
}

/// The boxes an MP4 or MOV file starts with.
const ISO_FIRST: [&[u8]; 8] = [b"ftyp", b"moov", b"mdat", b"free", b"skip", b"wide", b"pnot", b"uuid"];

/// The first picture, and every track of sound and subtitles.
#[derive(Default)]
struct Found {
    video: Option<Name>,
    /// A track of JPEG or PNG pictures: the video of an old camera, or only the chapter pictures beside the real one.
    stills: Option<Name>,
    sounds: Vec<Track>,
    subtitles: Vec<Track>,
}

impl Found {
    fn video(&mut self, name: Name) {
        let slot = if matches!(&*name, "MJPEG" | "PNG") { &mut self.stills } else { &mut self.video };
        slot.get_or_insert(name);
    }

    fn sound(&mut self, name: Name) {
        self.sounds.push(Track { codec: name, ..Default::default() });
    }

    fn pick(self, sound: bool) -> Option<Format> {
        let first = self.sounds.first().map(|t| t.codec.clone());
        match self.video.or(self.stills) {
            Some(picture) if !sound || first.is_none() => Some(Format { name: picture.into_owned(), sounds: self.sounds, subtitles: self.subtitles }),
            _ => first.map(|name| Format { name: name.into_owned(), ..Default::default() }),
        }
    }
}

/// A language code as files write it; "und" and the like say that nobody knows.
fn language(code: &[u8]) -> Option<String> {
    let code = std::str::from_utf8(code).ok()?.trim_end_matches('\0');
    let known = code.len() >= 2 && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') && !matches!(code, "und" | "mis" | "zxx" | "qaa");
    known.then(|| code.to_string())
}

/// Up to `max` bytes from the start of the file.
fn start<R: Read + Seek>(r: &mut R, max: usize) -> Option<Vec<u8>> {
    r.seek(SeekFrom::Start(0)).ok()?;
    let mut out = Vec::new();
    r.take(max as u64).read_to_end(&mut out).ok()?;
    Some(out)
}

fn bytes_at<R: Read + Seek>(r: &mut R, from: u64, to: u64) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; to.checked_sub(from)?.min(ENTRY_MAX) as usize];
    read_at(r, from, &mut buf)?;
    Some(buf)
}

fn four(b: &[u8], at: usize) -> Option<[u8; 4]> {
    b.get(at..at + 4)?.try_into().ok()
}

fn le16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    four(b, at).map(u32::from_le_bytes)
}

fn find(b: &[u8], what: &[u8]) -> Option<usize> {
    b.windows(what.len()).position(|w| w == what)
}

/// A video codec from its four letters, as MP4, MOV, AVI and WMV files carry them. The letters are compared in upper case: the
/// same codec is written both ways.
fn video_name(code: [u8; 4]) -> Option<Name> {
    let upper = code.map(|b| b.to_ascii_uppercase());
    let known = match &upper {
        b"AVC1" | b"AVC2" | b"AVC3" | b"AVC4" | b"H264" | b"X264" | b"DAVC" | b"DVA1" | b"DVAV" | b"AVIN" => "H.264",
        // AVC-Intra
        [b'A', b'I', b'1' | b'2' | b'5', _] => "H.264",
        b"HVC1" | b"HEV1" | b"HEVC" | b"H265" | b"X265" | b"DVHE" | b"LHV1" | b"LHE1" => "HEVC",
        b"VVC1" | b"VVI1" => "VVC",
        b"AV01" => "AV1",
        b"AV02" => "AV2",
        b"VP80" | b"VP08" => "VP8",
        b"VP90" | b"VP09" => "VP9",
        b"VP30" | b"VP31" => "VP3",
        b"VP50" => "VP5",
        b"VP60" | b"VP61" | b"VP62" | b"VP6F" | b"VP6A" => "VP6",
        b"APCO" => "ProRes 422 Proxy",
        b"APCS" => "ProRes 422 LT",
        b"APCN" => "ProRes 422",
        b"APCH" => "ProRes 422 HQ",
        b"AP4H" | b"AP4C" => "ProRes 4444",
        b"AP4X" => "ProRes 4444 XQ",
        b"APRN" => "ProRes RAW",
        b"APRH" => "ProRes RAW HQ",
        b"AVDN" => "DNxHD",
        b"AVDH" => "DNxHR",
        b"CFHD" => "CineForm",
        // the Nikon ZR's .R3D files, which are MP4 inside
        b"NR3D" => "R3D NE",
        b"CRAW" => "Cinema RAW Light",
        [b'B', b'R', b'L' | b'X' | b'S' | b'V' | b'H', _] => "Blackmagic RAW",
        b"WMV1" => "WMV 7",
        b"WMV2" => "WMV 8",
        b"WMV3" | b"WMVP" | b"WVP2" => "WMV 9",
        b"WVC1" | b"WMVA" | b"VC-1" | b"OVC1" => "VC-1",
        b"MSS1" | b"MSS2" => "Windows Media Screen",
        b"M1V " | b"MPG1" => "MPEG-1",
        b"M2V1" | b"MPG2" | b"MP2V" | b"AVMP" => "MPEG-2",
        // HDV, XDCAM and IMX, whose last letters are the size and the frame rate
        [b'H', b'D', b'V', _] | [b'X', b'D', b'V' | b'H' | b'5', _] | [b'M', b'X', b'3'..=b'5', b'N' | b'P'] => "MPEG-2",
        b"MP4V" | b"FMP4" | b"MP4S" | b"M4S2" => "MPEG-4",
        b"XVID" => "Xvid",
        b"DIVX" | b"DX50" => "DivX",
        b"MPG4" | b"MP41" | b"MP42" | b"MP43" | b"DIV3" | b"DIV4" => "MS MPEG-4",
        b"H263" | b"S263" | b"U263" => "H.263",
        b"H261" => "H.261",
        b"JPEG" | b"MJPG" | b"MJPA" | b"MJPB" | b"AVDJ" => "MJPEG",
        b"MJP2" | b"MJ2C" => "JPEG 2000",
        b"PNG " => "PNG",
        b"DVSD" | b"DVSL" | b"DVHD" | b"DVC " | b"DVCP" | b"AVDV" | b"AVD1" => "DV",
        b"DV5N" | b"DV5P" | b"DVPP" => "DVCPRO",
        [b'D', b'V', b'H', b'1'..=b'6' | b'P' | b'Q'] => "DVCPRO HD",
        b"ICOD" => "Apple Intermediate Codec",
        b"RLE " => "QuickTime Animation",
        b"SMC " => "QuickTime Graphics",
        b"RLE1" => "SGI RLE",
        b"SVQ1" => "Sorenson Video",
        b"SVQ3" => "Sorenson Video 3",
        b"CVID" => "Cinepak",
        b"IV31" | b"IV32" => "Indeo 3",
        b"IV41" => "Indeo 4",
        b"IV50" => "Indeo 5",
        b"MSVC" | b"CRAM" => "Microsoft Video 1",
        b"HFYU" | b"FFVH" => "HuffYUV",
        b"FFV1" => "FFV1",
        b"LAGS" => "Lagarith",
        [b'U', b'L' | b'Q', ..] => "Ut Video",
        [b'M', b'8' | b'0' | b'2', b'R' | b'Y' | b'G', _] | b"MAGY" => "MagicYUV",
        b"FPS1" => "Fraps",
        b"TSCC" | b"TSC2" => "TechSmith Screen Capture",
        b"HAP1" | b"HAP5" | b"HAPY" | b"HAPM" | b"HAPA" => "Hap",
        b"DXD3" => "DXV",
        b"CUVC" => "Canopus HQ",
        b"CHQX" => "Canopus HQX",
        b"CLLC" => "Canopus Lossless",
        b"THEO" => "Theora",
        b"RAW " | b"2VUY" | b"V210" | b"V410" | b"R210" | b"R10K" | b"YUY2" | b"UYVY" | b"YUV2" | b"YV12" | b"I420" | b"NV12" | b"B48R" | b"B64A"
        | [0, 0, 0, 0] | [3, 0, 0, 0] => "Uncompressed",
        // an encrypted track says only that it is one
        b"ENCV" | b"DRMI" => return None,
        _ => return letters(code),
    };
    Some(known.into())
}

/// A sound codec from its four letters in an MP4 or MOV file.
fn sound_name(code: [u8; 4]) -> Option<Name> {
    let known = match &code {
        b"mp4a" | b"aac " => "AAC",
        b"alac" => "ALAC",
        b"ac-3" => "AC-3",
        b"ec-3" => "E-AC-3",
        b"ac-4" => "AC-4",
        b"Opus" => "Opus",
        b"fLaC" => "FLAC",
        b".mp3" => "MP3",
        b"dtsc" | b"dtsh" | b"dtsl" | b"dtse" => "DTS",
        b"mlpa" => "TrueHD",
        b"samr" | b"sawb" => "AMR",
        b"spex" => "Speex",
        b"twos" | b"sowt" | b"lpcm" | b"ipcm" | b"fpcm" | b"in24" | b"in32" | b"fl32" | b"fl64" | b"raw " | b"NONE" => "PCM",
        b"alaw" | b"ulaw" => "G.711",
        b"ima4" => "ADPCM",
        b"enca" | b"drms" => return None,
        _ => return letters(code),
    };
    Some(known.into())
}

/// The four letters themselves, for a codec with no name here.
fn letters(code: [u8; 4]) -> Option<Name> {
    let text = std::str::from_utf8(&code).ok()?.trim_end_matches([' ', '\0']);
    (text.len() >= 3 && text.bytes().all(|b| b.is_ascii_graphic())).then(|| text.to_string().into())
}

/// A sound codec from the number AVI, WMA and Matroska's Windows tracks carry.
fn wave_name(tag: u16) -> Option<Name> {
    Some(
        match tag {
            0x0001 | 0x0003 | 0xFFFE => "PCM",
            0x0002 | 0x0011 => "ADPCM",
            0x0006 | 0x0007 => "G.711",
            0x000A => "WMA Voice",
            0x0050 => "MP2",
            0x0055 => "MP3",
            0x00FF | 0x1600 | 0x1610 => "AAC",
            0x0160 | 0x0161 => "WMA",
            0x0162 => "WMA Pro",
            0x0163 => "WMA Lossless",
            0x2000 => "AC-3",
            0x2001 => "DTS",
            _ => return None,
        }
        .into(),
    )
}

// ---------------------------------------------------------------- ordinary pictures

fn is_image_ext(ext: &str) -> bool {
    [
        "jpg jpeg jpe jfif jfi jif jps mpo jls jxs jp2 jpg2 j2k jpf jpx jpm j2c jpc jph jhc mj2 jxl jxr wdp hdp png apng pns gif webp heic heics heif heifs hif avci avif avifs",
        "tif tiff bmp dib ico cur ani psd psb pdd svg svgz eps ai cdr wmf emf wmz emz cgm odg hvif tvg qoi bpg flif mng jng pgf icns dds ktx ktx2 pvr vtf astc basis pkm crn blp",
        "pbm pgm ppm pnm pam pfm pcx dcx tga icb vda vst iff ilbm lbm ham pct pict pic sgi rgb rgba bw ras sun xbm xpm xwd wbmp fli flc ff miff nrrd cal",
        "czi nd2 oib oif svs ndpi mrxs vsi dicom nii mha xisf nitf ntf procreate sketch sai2 indd xd aseprite ase tx sxr rla",
        "exr hdr rgbe dpx cin fits fit fts dcm ecw sid jbg jbig bie jb2 jbig2 djvu djv fpx pcd sct cd5 cpt kra ora xcf psp pspimage clip sai pdn pld afphoto afdesign",
    ]
    .iter()
    .any(|line| one_of(line, ext))
}

fn one_of(list: &str, ext: &str) -> bool {
    list.split(' ').any(|e| e == ext)
}

/// Not a text file under a borrowed name.
fn is_binary(b: &[u8]) -> bool {
    b.iter().any(|&c| c < 9)
}

/// What a picture's first bytes say it is: the endings a line counts for (none: whatever the file is called), where the mark
/// lies, the mark and the name. The first line that fits is taken, so the endings that say more than the mark come first.
#[rustfmt::skip]
const IMAGE_MARKS: &[(&str, usize, &[u8], &str)] = &[
    ("jfif jfi jif", 0, b"\xff\xd8\xff", "JPEG File Interchange Format"),
    ("jps", 0, b"\xff\xd8\xff", "JPEG Stereo"),
    ("mrxs", 0, b"\xff\xd8\xff", "MIRAX"),
    ("mpo", 0, b"\xff\xd8\xff", "Multi-Picture Format"),
    ("", 0, b"\xff\xd8\xff\xf7", "JPEG-LS"),
    ("", 0, b"\xff\xd8\xff", "Joint Photographic Experts Group"),
    ("", 0, b"\xff\x10\xff\x50", "JPEG XS"),
    ("", 0, b"\0\0\0\x0cJXS ", "JPEG XS"),
    ("mj2", 0, b"\0\0\0\x0cjP  ", "Motion JPEG 2000"),
    ("", 0, b"\0\0\0\x0cjP  ", "JPEG 2000"),
    ("", 0, b"\xff\x4f\xff\x51", "JPEG 2000"),
    ("", 0, b"\0\0\0\x0cJXL ", "JPEG XL"),
    ("jxl", 0, b"\xff\x0a", "JPEG XL"),
    ("", 0, b"II\xbc\x01", "JPEG XR"),
    ("apng", 0, b"\x89PNG\r\n", "Animated Portable Network Graphics"),
    ("pns", 0, b"\x89PNG\r\n", "PNG Stereo"),
    ("", 0, b"\x89PNG\r\n", "Portable Network Graphics"),
    ("", 0, b"\x8aMNG", "Multiple-image Network Graphics"),
    ("", 0, b"\x8bJNG", "JPEG Network Graphics"),
    ("", 0, b"GIF8", "Graphics Interchange Format"),
    ("", 8, b"WEBP", "WebP"),
    ("", 0, b"II\x2a\0", "Tag Image File Format"),
    ("", 0, b"MM\0\x2a", "Tag Image File Format"),
    ("", 0, b"II\x2b\0", "Tag Image File Format"),
    ("", 0, b"MM\0\x2b", "Tag Image File Format"),
    ("dib", 0, b"\x28\0\0\0", "Device-Independent Bitmap"),
    ("ico cur", 0, b"\0\0\x01\0", "Windows Icon"),
    ("ico cur", 0, b"\0\0\x02\0", "Windows Cursor"),
    ("ani", 8, b"ACON", "Animated Cursor"),
    ("", 0, b"8BPS\0\x01", "Photoshop Document"),
    ("", 0, b"8BPS\0\x02", "Photoshop Big"),
    ("eps", 0, b"%!PS", "Encapsulated PostScript"),
    ("eps", 0, b"\xc5\xd0\xd3\xc6", "Encapsulated PostScript"),
    ("ai", 0, b"%!PS", "Adobe Illustrator Artwork"),
    ("ai", 0, b"%PDF", "Adobe Illustrator Artwork"),
    ("cdr", 8, b"CDR", "CorelDRAW"),
    ("cdr", 8, b"cdr", "CorelDRAW"),
    ("cdr", 0, b"PK\x03\x04", "CorelDRAW"),
    ("wmf", 0, b"\xd7\xcd\xc6\x9a", "Windows Metafile"),
    ("wmf", 0, b"\x01\0\x09\0", "Windows Metafile"),
    ("wmz", 0, b"\x1f\x8b", "Windows Metafile (compressed)"),
    ("emf", 40, b" EMF", "Enhanced Metafile"),
    ("emz", 0, b"\x1f\x8b", "Enhanced Metafile (compressed)"),
    ("svgz", 0, b"\x1f\x8b", "Scalable Vector Graphics (compressed)"),
    ("cgm", 0, b"BEGMF", "Computer Graphics Metafile"),
    ("odg", 38, b"application/vnd.oasis.opendocument.graphics", "OpenDocument Graphics"),
    ("hvif", 0, b"ncif", "Haiku Vector Icon Format"),
    ("tvg", 0, b"\x72\x56", "TinyVG"),
    ("", 0, b"qoif", "Quite OK Image Format"),
    ("", 0, b"BPG\xfb", "Better Portable Graphics"),
    ("", 0, b"FLIF", "Free Lossless Image Format"),
    ("pgf", 0, b"PGF", "Progressive Graphics File"),
    ("icns", 0, b"icns", "Apple Icon Image"),
    ("", 0, b"DDS ", "DirectDraw Surface"),
    ("", 0, b"\xabKTX ", "Khronos Texture"),
    ("pvr", 0, b"PVR\x03", "PowerVR Texture"),
    ("pvr", 0, b"PVRT", "PowerVR Texture"),
    ("pvr", 0, b"GBIX", "PowerVR Texture"),
    ("pvr", 44, b"PVR!", "PowerVR Texture"),
    ("vtf", 0, b"VTF\0", "Valve Texture Format"),
    ("basis", 0, b"sB", "Basis Universal"),
    ("pkm", 0, b"PKM ", "Ericsson Texture"),
    ("crn", 0, b"Hx", "Crunch"),
    ("blp", 0, b"BLP", "Blizzard Texture"),
    ("pcx", 2, b"\x01", "PiCture eXchange"),
    ("dcx", 0, b"\xb1\x68\xde\x3a", "Multi-page PCX"),
    ("", 8, b"ILBM", "InterLeaved BitMap"),
    ("", 8, b"PBM ", "InterLeaved BitMap"),
    ("ilbm lbm ham", 0, b"FORM", "InterLeaved BitMap"),
    ("iff", 0, b"FOR4", "Maya IFF"),
    ("iff", 0, b"FORM", "Interchange File Format"),
    ("pct pict pic", 522, b"\0\x11\x02\xff", "QuickDraw Picture"),
    ("pct pict pic", 522, b"\x11\x01", "QuickDraw Picture"),
    ("pic", 0, b"\x53\x80\xf6\x34", "Softimage PIC"),
    ("pic", 0, b"\x34\x12", "PICtor"),
    ("hdr rgbe pic", 0, b"#?R", "Radiance HDR"),
    ("sgi rgb rgba bw", 0, b"\x01\xda", "Silicon Graphics Image"),
    ("ras sun", 0, b"\x59\xa6\x6a\x95", "Sun Raster"),
    ("xbm", 0, b"#define", "X BitMap"),
    ("xpm", 0, b"/* XPM", "X PixMap"),
    ("xwd", 4, b"\0\0\0\x07", "X Window Dump"),
    ("fli flc", 4, b"\x11\xaf", "Autodesk FLIC"),
    ("fli flc", 4, b"\x12\xaf", "Autodesk FLIC"),
    ("ff", 0, b"farbfeld", "Farbfeld"),
    ("miff", 0, b"id=ImageMagick", "Magick Image File Format"),
    ("nrrd", 0, b"NRRD", "Nearly Raw Raster Data"),
    ("cal", 0, b"srcdocid:", "CALS Raster"),
    ("", 0, b"\x76\x2f\x31\x01", "OpenEXR"),
    ("dpx", 0, b"SDPX", "Digital Picture Exchange"),
    ("dpx", 0, b"XPDS", "Digital Picture Exchange"),
    ("cin", 0, b"\x80\x2a\x5f\xd7", "Cineon Image File Format"),
    ("cin", 0, b"\xd7\x5f\x2a\x80", "Cineon Image File Format"),
    ("fits fit fts", 0, b"SIMPLE  =", "Flexible Image Transport System"),
    ("czi", 0, b"ZISRAWFILE", "Zeiss CZI"),
    ("nd2", 0, b"\xda\xce\xbe\x0a", "Nikon NIS-Elements"),
    ("oib", 0, b"\xd0\xcf\x11\xe0", "Olympus FluoView"),
    ("oif", 0, b"\xff\xfe[\0", "Olympus FluoView"),
    ("nii", 344, b"n+1\0", "Neuroimaging Informatics Technology Initiative"),
    ("nii", 4, b"n+2\0", "Neuroimaging Informatics Technology Initiative"),
    ("mha", 0, b"ObjectType", "MetaImage"),
    ("mha", 0, b"NDims", "MetaImage"),
    ("xisf", 0, b"XISF0100", "Extensible Image Serialization Format"),
    ("nitf ntf", 0, b"NITF", "National Imagery Transmission Format"),
    ("nitf ntf", 0, b"NSIF", "National Imagery Transmission Format"),
    ("procreate", 0, b"PK\x03\x04", "Procreate"),
    ("sketch", 0, b"PK\x03\x04", "Sketch"),
    ("xd", 0, b"PK\x03\x04", "Adobe XD"),
    ("sai2", 0, b"SAI-CANVAS", "PaintTool SAI"),
    ("indd", 0, b"\x06\x06\xed\xf5\xd8\x1d\x46\xe5", "Adobe InDesign"),
    ("aseprite ase", 4, b"\xe0\xa5", "Aseprite"),
    ("rla", 26, b"\xff\xfe", "Wavefront RLA"),
    ("dcm dicom", 128, b"DICM", "Digital Imaging and Communications in Medicine"),
    ("sid", 0, b"msid", "Multiresolution Seamless Image Database"),
    ("jb2 jbig2", 0, b"\x97JB2", "Joint Bi-level Image Experts Group 2"),
    ("djvu djv", 0, b"AT&TFORM", "DjVu"),
    ("fpx", 0, b"\xd0\xcf\x11\xe0", "FlashPix"),
    ("pcd", 2048, b"PCD_IPI", "Kodak Photo CD"),
    ("sct", 80, b"CT", "Scitex Continuous Tone"),
    ("cd5", 0, b"_CD5", "Chasys Draw Image"),
    ("cpt", 0, b"CPT7FILE", "Corel Photo-Paint"),
    ("cpt", 0, b"CPT9FILE", "Corel Photo-Paint"),
    ("kra", 38, b"application/x-krita", "Krita"),
    ("ora", 38, b"image/openraster", "OpenRaster"),
    ("", 0, b"gimp xcf", "eXperimental Computing Facility"),
    ("psp pspimage", 0, b"Paint Shop Pro", "PaintShop Pro"),
    ("clip", 0, b"CSFCHUNK", "Clip Studio Paint"),
    ("pdn", 0, b"PDN3", "Paint.NET"),
    ("pld", 0, b"Photo Line Doc", "PhotoLine Document"),
];

/// Pictures without a mark of their own: the ending names them, unless the file is a text.
const IMAGE_ENDINGS: &[(&str, &str)] = &[
    ("ecw", "Enhanced Compression Wavelet"),
    ("jbg jbig bie", "Joint Bi-level Image Experts Group"),
    ("wbmp", "Wireless Application Protocol Bitmap"),
    ("sai", "PaintTool SAI"),
    ("afphoto", "Affinity Photo"),
    ("afdesign", "Affinity Designer"),
];

fn image_name(b: &[u8], ext: &str) -> Option<&'static str> {
    if let Some((.., name)) = IMAGE_MARKS.iter().find(|(exts, at, mark, _)| (exts.is_empty() || one_of(exts, ext)) && b.get(*at..).is_some_and(|b| b.starts_with(mark))) {
        return Some(name);
    }
    // HEIC and AVIF are boxes as in an MP4; the brands in the first one say which
    if b.get(4..8) == Some(b"ftyp") {
        let brands = b.get(8..(u32::from_be_bytes(four(b, 0)?) as usize).min(b.len()))?;
        let has = |names: &[&[u8; 4]]| brands.chunks_exact(4).any(|c| names.iter().any(|n| c == *n));
        return if has(&[b"avif", b"avis"]) {
            Some("AV1 Image File Format")
        } else if !has(&[b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx", b"mif1", b"msf1", b"avci"]) {
            None
        } else if one_of("heif heifs hif avci", ext) {
            Some("High Efficiency Image File Format")
        } else {
            Some("High Efficiency Image Container")
        };
    }
    match (ext, b) {
        ("svg", _) => b.trim_ascii_start().strip_prefix(b"\xef\xbb\xbf").unwrap_or(b.trim_ascii_start()).starts_with(b"<").then_some("Scalable Vector Graphics"),
        // (two letters alone would also be the start of a text: the four bytes after the size are empty)
        (_, [b'B', b'M', _, _, _, _, 0, 0, 0, 0, ..]) => Some(if ext == "dib" { "Device-Independent Bitmap" } else { "Windows Bitmap" }),
        ("cgm", [0, 0x20..=0x3f, ..]) => Some("Computer Graphics Metafile"),
        ("tga" | "icb" | "vda" | "vst", [_, 0 | 1, 1..=3 | 9..=11, ..]) if matches!(b.get(16), Some(8 | 15 | 16 | 24 | 32)) => Some("Truevision TARGA"),
        ("pbm" | "pgm" | "ppm" | "pnm" | "pam" | "pfm", [b'P', b'1'..=b'7' | b'F' | b'f', b'\t'..=b'\r' | b' ', ..]) => Some(match b[1] {
            b'F' | b'f' => "Portable FloatMap",
            b'7' => "Portable Arbitrary Map",
            _ if ext == "pnm" => "Portable Any Map",
            b'1' | b'4' => "Portable Bitmap",
            b'2' | b'5' => "Portable Graymap",
            _ => "Portable Pixmap",
        }),
        _ => IMAGE_ENDINGS.iter().find(|(exts, _)| one_of(exts, ext) && is_binary(b)).map(|(_, name)| *name),
    }
}

/// The pictures that are a TIFF inside and still something of their own: a microscope's slides, and a map (which has the tag of the
/// GeoTIFF standard for its place on the earth).
fn tiff_name<R: Read + Seek>(r: &mut R, b: &[u8], ext: &str) -> Option<&'static str> {
    matches!(b, [b'I', b'I', 0x2A | 0x2B, 0, ..] | [b'M', b'M', 0, 0x2A | 0x2B, ..]).then_some(())?;
    match ext {
        "svs" => Some("Aperio SVS"),
        "ndpi" => Some("Hamamatsu NDPI"),
        "vsi" => Some("CellSens VSI"),
        // (the tags of the 64-bit kind, 2B, are not read here)
        _ if b[2..4].contains(&0x2A) => tiff_find(r, |tag| tag == 34735).map(|_| "GeoTIFF"),
        _ => None,
    }
}

/// In the order of OpenEXR's own numbers.
const EXR_COMPRESSIONS: [&str; 14] = ["uncompressed", "RLE", "ZIPS", "ZIP", "PIZ", "PXR24", "B44", "B44A", "DWAA", "DWAB", "HTJ2K", "HTJ2K", "LJ2K", "ZSTD"];

/// How an OpenEXR file is compressed and what its numbers are, from the header of its first part. `None`: no such file, or not
/// all of that is known here.
fn open_exr(b: &[u8]) -> Option<String> {
    b.starts_with(b"\x76\x2f\x31\x01").then_some(())?;
    // a text up to its zero, and what comes after
    let text = |at: usize| {
        let len = b.get(at..)?.iter().position(|&c| c == 0)?;
        Some((&b[at..at + len], at + len + 1)).filter(|(text, _)| !text.is_empty())
    };
    let (mut at, mut packed, mut depth) = (8, None, None);
    while packed.is_none() || depth.is_none() {
        // an attribute: name, type, size, data
        let (name, next) = text(at)?;
        let size = text(next)?.1;
        let data = size + 4;
        match name {
            b"compression" => packed = Some(EXR_COMPRESSIONS.get(*b.get(data)? as usize)?),
            b"channels" => {
                let (mut channel, mut kinds) = (data, Vec::new());
                while let Some((_, kind)) = text(channel) {
                    kinds.push(le32(b, kind)?);
                    channel = kind + 16;
                }
                depth = Some(match kinds.first().filter(|k| kinds.iter().all(|other| other == *k)) {
                    Some(0) => ", 32-bit integer",
                    Some(1) => ", half float",
                    Some(2) => ", 32-bit float",
                    _ => "",
                });
            }
            _ => {}
        }
        at = data.checked_add(le32(b, size)? as usize)?;
    }
    Some(format!("OpenEXR ({}{})", packed?, depth?))
}

// ---------------------------------------------------------------- game textures

/// The ways to pack a texture's pixels, with the numbers that DirectX (DDS), Vulkan (KTX 2), PowerVR and OpenGL (KTX) have for them.
const PACKINGS: &[(&str, [&[u32]; 4])] = &[
    ("BC1 (DXT1)", [&[70, 71, 72], &[131, 132, 133, 134], &[7], &[0x83F0, 0x83F1, 0x8C4C, 0x8C4D]]),
    ("BC2 (DXT3)", [&[73, 74, 75], &[135, 136], &[8, 9], &[0x83F2, 0x8C4E]]),
    ("BC3 (DXT5)", [&[76, 77, 78], &[137, 138], &[10, 11], &[0x83F3, 0x8C4F]]),
    ("BC4", [&[79, 80, 81], &[139, 140], &[12], &[0x8DBB, 0x8DBC]]),
    ("BC5", [&[82, 83, 84], &[141, 142], &[13], &[0x8DBD, 0x8DBE]]),
    ("BC6H", [&[94, 95, 96], &[143, 144], &[14], &[0x8E8E, 0x8E8F]]),
    ("BC7", [&[97, 98, 99], &[145, 146], &[15], &[0x8E8C, 0x8E8D]]),
    ("ETC1", [&[], &[], &[6], &[0x8D64]]),
    ("ETC2", [&[], &[147, 148, 149, 150, 151, 152], &[22, 23, 24], &[0x9274, 0x9275, 0x9276, 0x9277, 0x9278, 0x9279]]),
    ("EAC", [&[], &[153, 154, 155, 156], &[25, 26], &[0x9270, 0x9271, 0x9272, 0x9273]]),
    ("PVRTC", [&[], &[], &[0, 1, 2, 3], &[0x8C00, 0x8C01, 0x8C02, 0x8C03]]),
    ("PVRTC-II", [&[], &[], &[4, 5], &[]]),
    ("Uncompressed R8", [&[61], &[9], &[], &[]]),
    ("Uncompressed RG8", [&[49], &[16], &[], &[]]),
    ("Uncompressed RGB8", [&[], &[23, 29], &[], &[0x8051, 0x8C41]]),
    ("Uncompressed RGBA8", [&[28, 29], &[37, 43], &[], &[0x8058, 0x8C43]]),
    ("Uncompressed BGRA8", [&[87, 91], &[44, 50], &[], &[]]),
    ("Uncompressed RGB10A2", [&[24], &[], &[], &[]]),
    ("Uncompressed RG11B10F", [&[26], &[], &[], &[]]),
    ("Uncompressed RGBA16F", [&[10], &[97], &[], &[0x881A]]),
    ("Uncompressed RGBA32F", [&[2], &[109], &[], &[0x8814]]),
];
/// Those of the numbers that mean sRGB (PowerVR has a field of its own for it).
const SRGB: [&[u32]; 4] = [
    &[29, 72, 75, 78, 91, 99],
    &[29, 43, 50, 132, 134, 136, 138, 146, 148, 150, 152],
    &[],
    &[0x8C41, 0x8C43, 0x8C4C, 0x8C4D, 0x8C4E, 0x8C4F, 0x8E8D, 0x9275, 0x9277, 0x9279],
];
const DIRECTX: usize = 0;
const VULKAN: usize = 1;
const POWERVR: usize = 2;
const OPENGL: usize = 3;
/// In the order in which all of them number these.
const ASTC_BLOCKS: [&str; 14] = ["4x4", "5x4", "5x5", "6x5", "6x6", "8x5", "8x6", "8x8", "10x5", "10x6", "10x8", "10x10", "12x10", "12x12"];

/// The name for a number, and whether it means sRGB.
fn packing(whose: usize, n: u32) -> Option<(String, bool)> {
    let (block, srgb) = match (whose, n) {
        (VULKAN, 157..=184) => ((n - 157) / 2, n % 2 == 0),
        (POWERVR, 27..=40) => (n - 27, false),
        (OPENGL, 0x93B0..=0x93BD) => (n - 0x93B0, false),
        (OPENGL, 0x93D0..=0x93DD) => (n - 0x93D0, true),
        _ => return PACKINGS.iter().find(|p| p.1[whose].contains(&n)).map(|p| (p.0.to_string(), SRGB[whose].contains(&n))),
    };
    Some((format!("ASTC {}", ASTC_BLOCKS[block as usize]), srgb))
}

/// How the pixels of a game's texture are packed, which matters more to the people who make them than the file around it; "sRGB"
/// (colours, not data such as a normal map) only where the file says so. `None`: no texture, or a number not known here, and the
/// file's own name has to do.
fn texture_format(b: &[u8]) -> Option<String> {
    let u32_at = |at| four(b, at).map(u32::from_le_bytes);
    let (name, srgb) = match b {
        [b'D', b'D', b'S', b' ', ..] => match &four(b, 84)? {
            // no code: so many bits for a pixel, and which of them are red, green, blue and alpha
            _ if u32_at(80)? & 4 == 0 => match (u32_at(88)?, u32_at(92)?, u32_at(104)?) {
                (32, 0xFF_0000, 0xFF00_0000) => packing(DIRECTX, 87)?,
                (32, 0xFF, 0xFF00_0000) => packing(DIRECTX, 28)?,
                (24, 0xFF_0000, _) => ("Uncompressed BGR8".into(), false),
                (bits @ 1..=128, ..) => (format!("Uncompressed, {bits}-bit"), false),
                _ => return None,
            },
            b"DX10" => packing(DIRECTX, u32_at(128)?)?,
            b"DXT1" => packing(DIRECTX, 71)?,
            b"DXT2" | b"DXT3" => packing(DIRECTX, 74)?,
            b"DXT4" | b"DXT5" => packing(DIRECTX, 77)?,
            b"ATI1" | b"BC4U" | b"BC4S" => packing(DIRECTX, 80)?,
            b"ATI2" | b"BC5U" | b"BC5S" => packing(DIRECTX, 83)?,
            // Direct3D 9's own numbers in place of a code
            [113, 0, 0, 0] => packing(DIRECTX, 10)?,
            [116, 0, 0, 0] => packing(DIRECTX, 2)?,
            _ => return None,
        },
        [0xAB, b'K', b'T', b'X', b' ', b'2', b'0', ..] => match u32_at(12)? {
            // no format of its own: the data format descriptor has the colour model, and 2 for sRGB
            0 => {
                let dfd = u32_at(48)? as usize;
                let model = match b.get(dfd.checked_add(12)?)? {
                    163 => "Basis Universal (ETC1S)",
                    166 => "Basis Universal (UASTC)",
                    _ => return None,
                };
                (model.into(), b.get(dfd + 14) == Some(&2))
            }
            n => packing(VULKAN, n)?,
        },
        [0xAB, b'K', b'T', b'X', b' ', b'1', b'1', ..] => {
            let n = four(b, 28)?;
            packing(OPENGL, if b.get(12) == Some(&1) { u32::from_le_bytes(n) } else { u32::from_be_bytes(n) })?
        }
        [0x13, 0xAB, 0xA1, 0x5C, x, y, 1, ..] => (format!("ASTC {x}x{y}"), false),
        // Valve's numbers, as DirectX's
        [b'V', b'T', b'F', 0, ..] => packing(DIRECTX, match u32_at(52)? { 0 => 28, 12 => 87, 13 | 20 => 71, 14 => 74, 15 => 77, 24 => 10, _ => return None })?,
        // (the upper half holds the channels' names when the pixels are not compressed)
        [b'P', b'V', b'R', 3, ..] if u32_at(12)? == 0 => (packing(POWERVR, u32_at(8)?)?.0, u32_at(16)? == 1),
        [b's', b'B', ..] if b.len() > 77 => (match b[20] { 0 => "Basis Universal (ETC1S)", 1 => "Basis Universal (UASTC)", _ => return None }.into(), false),
        _ => return None,
    };
    Some(match name.strip_suffix(')') {
        _ if !srgb => name,
        Some(start) => format!("{start}, sRGB)"),
        None => format!("{name} (sRGB)"),
    })
}

// ---------------------------------------------------------------- raw photos

/// Who makes the cameras that write this ending. Empty: several makers or other programs do too, and only the file can tell.
fn raw_brand(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "cr2" | "cr3" | "crw" => "Canon",
        "nef" | "nrw" => "Nikon",
        "arw" | "arq" | "srf" | "sr2" => "Sony",
        "raf" => "Fujifilm",
        "rw2" => "Panasonic",
        "rwl" => "Leica",
        "pef" => "Pentax",
        "3fr" | "fff" => "Hasselblad",
        "iiq" | "cap" | "eip" => "Phase One",
        "srw" => "Samsung",
        "dcr" | "kdc" | "k25" => "Kodak",
        "erf" => "Epson",
        "mef" => "Mamiya",
        "mos" => "Leaf",
        "mrw" | "mdc" => "Minolta",
        "pxn" => "Logitech",
        "x3f" => "Sigma",
        "gpr" => "GoPro",
        "dng" | "cdng" | "raw" | "orf" | "ptx" | "dcs" | "drf" | "tif" => "",
        "bay" => "Casio",
        "rwz" => "Rawzor",
        _ => return None,
    })
}

fn raw_photo<R: Read + Seek>(r: &mut R, len: u64, ext: &str, brand: &str) -> Option<String> {
    let mut head = [0u8; 12];
    read_at(r, 0, &mut head)?;
    // most are TIFF inside, some with a mark of the maker's own in place of TIFF's 42
    let tiff = matches!(head, [b'I', b'I', 0x2A | 0x55, 0, ..] | [b'M', b'M', 0, 0x2A, ..] | [b'I', b'I', b'R', b'O' | b'S', ..] | [b'M', b'M', b'O', b'R', ..]);
    let known = match ext {
        "crw" => tiff || head[6..].starts_with(b"HEAPCC"),
        "cr3" => &head[4..] == b"ftypcrx ",
        "raf" => head.starts_with(b"FUJIFILM"),
        "x3f" => head.starts_with(b"FOVb"),
        "mrw" => head.starts_with(b"\0MR"),
        "pxn" => head.starts_with(b"PXN\0"),
        "eip" => head.starts_with(b"PK\x03\x04"),
        "cap" => tiff || head.starts_with(b"IIIITwaR") || head.starts_with(b"MMMMRawT"),
        // no mark is known, and nothing else is known to use the ending
        "bay" => is_binary(&head),
        // a packer for raw photos; Outlook's rules have the same ending
        "rwz" => return head.starts_with(b"rawzor").then(|| brand.into()),
        // the Minolta RD-175 writes the sensor's bytes and nothing else, always as many
        "mdc" => len == 1_138_688,
        _ => tiff,
    };
    known.then_some(())?;
    let brand = match ext {
        "cdng" => return Some("CinemaDNG".into()),
        "dng" => return Some(if tiff_find(r, |tag| matches!(tag, 51043 | 51044)).is_some() { "CinemaDNG" } else { "Digital Negative" }.into()),
        // an ordinary picture, but for the first digital EOS-1 bodies, which put a mark of their own after the header
        "tif" => (head[8..] == [0xBA, 0xB0, 0xAC, 0xBB]).then_some("Canon")?,
        _ if brand.is_empty() => tiff_maker(r)?,
        _ => brand,
    };
    Some(format!("{brand} RAW"))
}

/// The brand in a TIFF file's Make tag.
fn tiff_maker<R: Read + Seek>(r: &mut R) -> Option<&'static str> {
    let (at, len) = tiff_find(r, |tag| tag == 271)?;
    let make = String::from_utf8_lossy(&bytes_at(r, at, at + len)?).to_ascii_lowercase();
    [
        ("om digital", "OM System"), ("olympus", "Olympus"), ("panasonic", "Panasonic"), ("leica", "Leica"), ("pentax", "Pentax"), ("ricoh", "Pentax"),
        ("phase one", "Phase One"), ("kodak", "Kodak"), ("canon", "Canon"), ("nikon", "Nikon"), ("sony", "Sony"),
    ]
    .into_iter()
    .find_map(|(word, brand)| make.contains(word).then_some(brand))
}

/// Where the value of the first tag that is `wanted` lies and how many values it has, in the first directory or one inside it.
fn tiff_find<R: Read + Seek>(r: &mut R, wanted: fn(u16) -> bool) -> Option<(u64, u64)> {
    let mut head = [0u8; 8];
    read_at(r, 0, &mut head)?;
    let big = head[0] == b'M';
    let n16 = |b: &[u8]| if big { u16::from_be_bytes([b[0], b[1]]) } else { u16::from_le_bytes([b[0], b[1]]) };
    let n32 = |b: &[u8]| u64::from(if big { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) });
    let mut dirs = vec![n32(&head[4..])];
    let mut next = 0;
    while let Some(&dir) = dirs.get(next).filter(|_| next < 8) {
        next += 1;
        let Some(count) = bytes_at(r, dir, dir + 2).map(|b| u64::from(n16(&b))) else { continue };
        for i in 0..count.min(512) {
            let at = dir + 2 + i * 12;
            let Some(e) = bytes_at(r, at, at + 12) else { break };
            let (tag, values, value) = (n16(&e), n32(&e[4..]), n32(&e[8..]));
            if wanted(tag) {
                return Some((if values > 4 { value } else { at + 8 }, values));
            }
            // the directories inside this one: one offset is here, more are in a list elsewhere
            if tag == 330 && values == 1 {
                dirs.push(value);
            } else if tag == 330 && let Some(list) = bytes_at(r, value, value + values.min(8) * 4) {
                dirs.extend(list.chunks_exact(4).map(n32));
            }
        }
    }
    None
}

// ---------------------------------------------------------------- MP4 / MOV

fn iso<R: Read + Seek>(r: &mut R, len: u64, found: &mut Found) -> Option<()> {
    let (mut pos, end) = find_iso_box(r, 0, len, b"moov")?;
    for _ in 0..256 {
        let Some((kind, payload, box_end)) = read_iso_box(r, pos, end) else { break };
        // (a track that cannot be read does not hide the ones after it)
        if &kind == b"trak" {
            let _ = iso_track(r, payload, box_end, found);
        }
        pos = box_end;
    }
    Some(())
}

fn iso_track<R: Read + Seek>(r: &mut R, start: u64, end: u64, found: &mut Found) -> Option<()> {
    let (mdia, mdia_end) = find_iso_box(r, start, end, b"mdia")?;
    let (hdlr, hdlr_end) = find_iso_box(r, mdia, mdia_end, b"hdlr")?;
    let handler = four(&bytes_at(r, hdlr, hdlr_end)?, 8)?;
    let (minf, minf_end) = find_iso_box(r, mdia, mdia_end, b"minf")?;
    let (stbl, stbl_end) = find_iso_box(r, minf, minf_end, b"stbl")?;
    let (stsd, stsd_end) = find_iso_box(r, stbl, stbl_end, b"stsd")?;
    // version and flags, the count of entries, then the first entry: its size and its four letters
    let entry = bytes_at(r, stsd + 8, stsd_end)?;
    let code = four(&entry, 4)?;
    match &handler {
        b"vide" => found.video(match &code {
            // these letters are DVCPRO HD, or HEVC with Dolby Vision
            b"dvh1" if find(&entry, b"hvcC").is_some() => "HEVC".into(),
            b"mp4v" => match object_type(&entry) {
                Some(0x60..=0x65) => "MPEG-2".into(),
                Some(0x6A) => "MPEG-1".into(),
                Some(0x6C) => "MJPEG".into(),
                _ => "MPEG-4".into(),
            },
            _ => video_name(code)?,
        }),
        b"soun" => {
            let codec = match &code {
                b"mp4a" => match object_type(&entry) {
                    Some(0x69 | 0x6B) => "MP3".into(),
                    Some(0xA5) => "AC-3".into(),
                    Some(0xA6) => "E-AC-3".into(),
                    Some(0xA9) => "DTS".into(),
                    Some(0xE1) => "QCELP".into(),
                    _ => "AAC".into(),
                },
                _ => sound_name(code)?,
            };
            found.sounds.push(Track { codec, channels: iso_channels(&entry), language: iso_language(r, mdia, mdia_end), forced: false });
        }
        // (a "text" track of any other kind is mostly the titles of chapters)
        b"sbtl" | b"subt" | b"clcp" | b"text" if &handler != b"text" || &code == b"tx3g" => {
            let codec = match &code {
                b"tx3g" | b"text" => "Timed Text".into(),
                b"wvtt" => "WebVTT".into(),
                b"stpp" => "TTML".into(),
                b"c608" => "CEA-608".into(),
                b"c708" => "CEA-708".into(),
                b"mp4s" => "VobSub".into(),
                _ => letters(code)?,
            };
            found.subtitles.push(Track { codec, language: iso_language(r, mdia, mdia_end), ..Default::default() });
        }
        _ => {}
    }
    Some(())
}

/// `elng` holds the whole code ("pt-BR"); `mdhd`, which every track has, three letters of five bits each.
fn iso_language<R: Read + Seek>(r: &mut R, mdia: u64, end: u64) -> Option<String> {
    if let Some((at, to)) = find_iso_box(r, mdia, end, b"elng") {
        return language(bytes_at(r, at, to)?.get(4..)?);
    }
    let (at, to) = find_iso_box(r, mdia, end, b"mdhd")?;
    let b = bytes_at(r, at, to)?;
    let at = if *b.first()? == 1 { 32 } else { 20 };
    let packed = u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?]);
    // (QuickTime's own numbers for languages are below 0x400)
    (packed >= 0x400).then(|| [10, 5, 0].map(|shift| (packed >> shift & 31) as u8 + 0x60)).and_then(|code| language(&code))
}

/// The sound entry's own count is 2 in many files of more or fewer channels: Dolby's box and AAC's settings know better.
fn iso_channels(entry: &[u8]) -> Option<u16> {
    // a phone's codecs for speech have one
    if matches!(entry.get(4..8)?, b"samr" | b"sawb") || object_type(entry) == Some(0xE1) {
        return Some(1);
    }
    // the second version of QuickTime's entry always says 3 there, and has the count further on
    if entry.get(16..18)? == [0, 2] {
        return u16::try_from(u32::from_be_bytes(four(entry, 48)?)).ok();
    }
    let dolby = |acmod: u8, lfe: u8| [2, 1, 2, 3, 3, 4, 4, 5][usize::from(acmod & 7)] + u16::from(lfe & 1);
    if let Some(b) = find(entry, b"dac3").and_then(|at| entry.get(at + 4..at + 7)) {
        return Some(dolby(b[1] >> 3, b[1] >> 2));
    }
    if let Some(b) = find(entry, b"dec3").and_then(|at| entry.get(at + 4..at + 9)) {
        return Some(dolby(b[3] >> 1, b[3]));
    }
    // AAC: five bits of kind, four of sample rate, four of channels (0, and the rare long forms, leave it to the entry)
    let aac = find(entry, b"esds").and_then(|at| {
        let b = entry.get(at + 8..)?;
        let tail = b.get(b.windows(2).position(|w| w[0] == 5 && matches!(w[1], 2..=64 | 0x80))?..)?;
        let b = &tail[1 + tail[1..].iter().take_while(|b| **b == 0x80).count() + 1..];
        let (kind, rate) = (b.first()? >> 3, (b[0] & 7) << 1 | b.get(1)? >> 7);
        (kind != 31 && rate != 15).then(|| [0, 1, 2, 3, 4, 5, 6, 8].get(usize::from(b[1] >> 3 & 15)).copied())?
    });
    aac.filter(|n| *n > 0).or_else(|| Some(u16::from_be_bytes([*entry.get(24)?, *entry.get(25)?]))).filter(|n| (1..=64).contains(n))
}

/// The object type of an `esds` box: the number that says what an `mp4a` or `mp4v` track really holds.
fn object_type(entry: &[u8]) -> Option<u8> {
    let mut p = find(entry, b"esds")? + 8;
    // a descriptor is a tag and a length of up to four bytes, each with its high bit set but the last
    let mut open = |tag: u8, skip: usize| {
        (*entry.get(p)? == tag).then_some(())?;
        p += 1;
        for _ in 0..4 {
            p += 1;
            if entry.get(p - 1)? & 0x80 == 0 {
                break;
            }
        }
        let at = p;
        p += skip;
        Some(at)
    };
    let es = open(3, 3)?;
    // (its optional fields are not written in files; a flag for one means this is not read)
    (entry.get(es + 2)? & 0xE0 == 0).then_some(())?;
    let config = open(4, 0)?;
    entry.get(config).copied()
}

// ---------------------------------------------------------------- Matroska / WebM

fn matroska<R: Read + Seek>(r: &mut R, len: u64, found: &mut Found) -> Option<()> {
    const SEGMENT: u32 = 0x1853_8067;
    const CLUSTER: u32 = 0x1F43_B675;
    const TRACKS: u32 = 0x1654_AE6B;
    let (_, _, mut pos) = ebml_elem_at(r, 0, len)?;
    // (the Segment of a recording cut off, or of a live one, has no length: everything after its start is in it)
    loop {
        r.seek(SeekFrom::Start(pos)).ok()?;
        let (id, id_len) = read_ebml_id(r)?;
        let (size, size_len) = read_ebml_size(r)?;
        pos = pos.checked_add(id_len + size_len)?;
        if id == SEGMENT {
            break;
        }
        pos = pos.checked_add(size?)?;
    }
    for _ in 0..64 {
        let (id, data, end) = ebml_elem_at(r, pos, len)?;
        match id {
            TRACKS => {
                let mut at = data;
                for _ in 0..256 {
                    let Some((id, data, track_end)) = ebml_elem_at(r, at, end) else { break };
                    if id == 0xAE {
                        let _ = matroska_track(r, data, track_end, found);
                    }
                    at = track_end;
                }
                return Some(());
            }
            CLUSTER => return None,
            _ => pos = end,
        }
    }
    None
}

fn matroska_track<R: Read + Seek>(r: &mut R, start: u64, end: u64, found: &mut Found) -> Option<()> {
    let (mut id, mut private, mut pos) = (String::new(), Vec::new(), start);
    // (what is not written has a value all the same: English, one channel)
    let (mut old_language, mut new_language, mut channels, mut forced) = (b"eng".to_vec(), None, 1, false);
    for _ in 0..128 {
        let Some((elem, data, elem_end)) = ebml_elem_at(r, pos, end) else { break };
        match elem {
            0x86 => id = String::from_utf8(bytes_at(r, data, elem_end)?).ok()?.trim_end_matches('\0').to_string(),
            0x63A2 => private = bytes_at(r, data, elem_end)?,
            0x22_B59C => old_language = bytes_at(r, data, elem_end)?,
            // the same as a modern tag ("pt-BR"), which counts before the other
            0x22_B59D => new_language = Some(bytes_at(r, data, elem_end)?),
            0x55AA => forced = bytes_at(r, data, elem_end)?.last() == Some(&1),
            // the sound's own settings, one of which is the count of channels
            0xE1 => {
                let mut at = data;
                while let Some((id, data, end)) = ebml_elem_at(r, at, elem_end) {
                    if id == 0x9F {
                        channels = u16::from(*bytes_at(r, data, end)?.last()?);
                    }
                    at = end;
                }
            }
            _ => {}
        }
        pos = elem_end;
    }
    let language = language(new_language.as_deref().unwrap_or(&old_language));
    if id.starts_with("V_") {
        found.video(match &*id {
            "V_MS/VFW/FOURCC" => video_name(four(&private, 16)?)?,
            "V_QUICKTIME" => video_name(four(&private, 4)?)?,
            "V_PRORES" => four(&private, 0).and_then(video_name).unwrap_or("ProRes".into()),
            "V_MPEG4/ISO/AVC" => "H.264".into(),
            "V_MPEGH/ISO/HEVC" => "HEVC".into(),
            "V_MPEGI/ISO/VVC" => "VVC".into(),
            "V_MJPEG" => "MJPEG".into(),
            "V_MPEG1" => "MPEG-1".into(),
            "V_MPEG2" => "MPEG-2".into(),
            "V_THEORA" => "Theora".into(),
            "V_DIRAC" => "Dirac".into(),
            "V_UNCOMPRESSED" => "Uncompressed".into(),
            _ if id.starts_with("V_MPEG4/ISO") => "MPEG-4".into(),
            _ if id.starts_with("V_MPEG4/MS") => "MS MPEG-4".into(),
            _ if id.starts_with("V_REAL") => "RealVideo".into(),
            // V_AV1, V_VP8, V_VP9, V_FFV1 and the like are their own names
            _ => id[2..].to_string().into(),
        });
    } else if id.starts_with("A_") {
        let codec = match &*id {
            "A_MS/ACM" => wave_name(le16(&private, 0)?)?,
            "A_MPEG/L3" => "MP3".into(),
            "A_MPEG/L2" => "MP2".into(),
            "A_OPUS" => "Opus".into(),
            "A_VORBIS" => "Vorbis".into(),
            "A_AC3" => "AC-3".into(),
            "A_EAC3" => "E-AC-3".into(),
            "A_TRUEHD" => "TrueHD".into(),
            _ if id.starts_with("A_AAC") => "AAC".into(),
            _ if id.starts_with("A_PCM") => "PCM".into(),
            _ if id.starts_with("A_DTS") => "DTS".into(),
            // A_FLAC, A_ALAC, A_TTA1 and the like
            _ => id[2..].to_string().into(),
        };
        found.sounds.push(Track { codec, channels: Some(channels), language, forced: false });
    } else if let Some(kind) = id.strip_prefix("S_") {
        let codec = match kind {
            "TEXT/UTF8" | "TEXT/ASCII" => "SRT".into(),
            "HDMV/PGS" => "PGS".into(),
            "VOBSUB" => "VobSub".into(),
            "TEXT/WEBVTT" => "WebVTT".into(),
            "DVBSUB" => "DVB".into(),
            // S_TEXT/ASS, S_SSA and the like
            _ => kind.rsplit('/').next()?.to_string().into(),
        };
        found.subtitles.push(Track { codec, language, forced, channels: None });
    }
    Some(())
}

// ---------------------------------------------------------------- AVI, WMV / WMA, FLV, Ogg

fn avi(b: &[u8], found: &mut Found) {
    let (mut pos, mut kind) = (12, *b"    ");
    let mut handler = [0; 4];
    while let (Some(id), Some(size)) = (four(b, pos), le32(b, pos + 4)) {
        let data = pos + 8;
        match &id {
            b"LIST" if four(b, data) == Some(*b"movi") => break,
            // the lists lie inside one another: into each
            b"LIST" => {
                pos = data + 4;
                continue;
            }
            b"strh" => {
                kind = four(b, data).unwrap_or_default();
                handler = four(b, data + 4).unwrap_or_default();
            }
            b"strf" if &kind == b"vids" => {
                // (some writers leave the picture format's letters empty and name the codec in the stream's header only)
                let code = four(b, data + 16).filter(|c| *c != [0; 4]).unwrap_or(handler);
                if let Some(n) = video_name(if &code == b"DIB " { [0; 4] } else { code }) {
                    found.video(n);
                }
            }
            b"strf" if &kind == b"auds" => {
                if let Some(codec) = le16(b, data).and_then(wave_name) {
                    found.sounds.push(Track { codec, channels: le16(b, data + 2), ..Default::default() });
                }
            }
            // a DV file of one stream holds picture and sound together
            b"strf" if &kind == b"iavs" => found.video("DV".into()),
            _ => {}
        }
        pos = data.saturating_add(size as usize).saturating_add(size as usize & 1);
    }
}

const ASF_HEADER: [u8; 16] = [0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C];
const ASF_STREAM: [u8; 16] = [0x91, 0x07, 0xDC, 0xB7, 0xB7, 0xA9, 0xCF, 0x11, 0x8E, 0xE6, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65];
const ASF_VIDEO: [u8; 16] = [0xC0, 0xEF, 0x19, 0xBC, 0x4D, 0x5B, 0xCF, 0x11, 0xA8, 0xFD, 0x00, 0x80, 0x5F, 0x5C, 0x44, 0x2B];
const ASF_SOUND: [u8; 16] = [0x40, 0x9E, 0x69, 0xF8, 0x4D, 0x5B, 0xCF, 0x11, 0xA8, 0xFD, 0x00, 0x80, 0x5F, 0x5C, 0x44, 0x2B];

fn asf<R: Read + Seek>(r: &mut R, len: u64, found: &mut Found) -> Option<()> {
    let size = |b: &[u8]| Some(u64::from_le_bytes(b.get(16..24)?.try_into().ok()?));
    let end = size(&bytes_at(r, 0, 24)?)?.min(len);
    let mut pos = 30;
    for _ in 0..256 {
        if pos + 24 > end {
            break;
        }
        let object = bytes_at(r, pos, end.min(pos + ENTRY_MAX))?;
        // the stream's kind and its error correction (16 bytes each), 22 bytes of times and lengths, then its format
        if object.starts_with(&ASF_STREAM) {
            let (kind, format) = (object.get(24..40)?, object.get(78..)?);
            if kind == ASF_VIDEO {
                // the picture's size and a length (11 bytes), then the format AVI has
                if let Some(n) = four(format, 27).and_then(video_name) {
                    found.video(n);
                }
            } else if kind == ASF_SOUND && let Some(codec) = le16(format, 0).and_then(wave_name) {
                found.sounds.push(Track { codec, channels: le16(format, 2), ..Default::default() });
            }
        }
        pos = pos.checked_add(size(&object)?.max(24))?;
    }
    Some(())
}

fn flv<R: Read + Seek>(r: &mut R, len: u64) -> Option<Name> {
    let mut pos = 13;
    for _ in 0..256 {
        let tag = bytes_at(r, pos, len.min(pos + 16))?;
        let size = u64::from(u32::from_be_bytes([0, *tag.get(1)?, *tag.get(2)?, *tag.get(3)?]));
        if tag[0] & 0x1F == 9 {
            let first = *tag.get(11)?;
            if first & 0x80 != 0 {
                return video_name(four(&tag, 12)?);
            }
            return Some(
                match first & 0x0F {
                    2 => "Sorenson Spark",
                    3 | 6 => "Screen Video",
                    4 | 5 => "VP6",
                    7 => "H.264",
                    12 => "HEVC",
                    13 => "AV1",
                    _ => return None,
                }
                .into(),
            );
        }
        pos += size + 15;
    }
    None
}

fn ogg(b: &[u8], found: &mut Found) {
    if find(b, b"\x80theora").is_some() {
        found.video("Theora".into());
    }
    for (mark, name) in [(&b"\x01vorbis"[..], "Vorbis"), (b"OpusHead", "Opus"), (b"\x7fFLAC", "FLAC"), (b"Speex   ", "Speex")] {
        if find(b, mark).is_some() {
            found.sound(name.into());
        }
    }
}

/// RealMedia describes each stream in front of the data: "VIDO" and the codec's version for the picture.
fn real_media(b: &[u8], found: &mut Found) -> Option<()> {
    let b = &b[..find(b, b"DATA").unwrap_or(b.len())];
    if let Some(at) = find(b, b"VIDORV") {
        found.video(match b.get(at + 6..at + 8)? {
            b"10" | b"13" => "RealVideo 1".into(),
            b"20" => "RealVideo G2".into(),
            b"30" => "RealVideo 8".into(),
            b"40" => "RealVideo 9/10".into(),
            _ => "RealVideo".into(),
        });
    }
    if find(b, b".ra\xfd").is_some() {
        let aac = find(b, b"raac").or(find(b, b"racp")).is_some();
        found.sound(if aac { "AAC" } else if find(b, b"cook").is_some() { "Cook" } else { "RealAudio" }.into());
    }
    Some(())
}

/// Nullsoft's streaming video: the first frame names the picture's codec and the sound's.
fn nsv(b: &[u8], found: &mut Found) -> Option<()> {
    let at = find(b, b"NSVs")? + 4;
    let known = |at| four(b, at).filter(|c| c != b"NONE");
    if let Some(n) = known(at).and_then(video_name) {
        found.video(n);
    }
    if let Some(n) = known(at + 4).and_then(letters) {
        found.sound(n);
    }
    Some(())
}

// ---------------------------------------------------------------- MPEG streams, DV, MXF

/// MPEG-2 follows its sequence header with an extension, MPEG-1 has none. (The header has room for two tables of 64 bytes.)
fn mpeg_video(b: &[u8]) -> Option<&'static str> {
    let at = find(b, &[0, 0, 1, 0xB3])? + 4;
    let header = &b[at..b.len().min(at + 256)];
    let next = find(header, &[0, 0, 1])?;
    Some(if header.get(next + 3) == Some(&0xB5) { "MPEG-2" } else { "MPEG-1" })
}

/// A stream without a box, or one that lost its start: told by the headers the codec repeats in it. MPEG-4 comes first, as it uses
/// MPEG-2's sequence code for something else; H.264 and HEVC cannot hold that code.
fn raw_stream(b: &[u8]) -> Option<&'static str> {
    if b.windows(8).any(|w| matches!(w, [0, 0, 1, 0..=0x1F, 0, 0, 1, 0x20..=0x2F])) {
        return Some("MPEG-4");
    }
    let then = |first: fn(&[u8]) -> bool, second: fn(&[u8]) -> bool| {
        let mut units = b.windows(5).filter(|w| w[..3] == [0, 0, 1]).map(|w| &w[3..]);
        units.any(first) && units.any(second)
    };
    mpeg_video(b)
        // the picture parameters follow the sequence parameters, whose second byte is one of the known profiles
        .or_else(|| then(|u| matches!(u, [0x27 | 0x47 | 0x67, 66 | 77 | 88 | 100 | 110 | 122 | 244]), |u| matches!(u[0], 0x28 | 0x48 | 0x68)).then_some("H.264"))
        .or_else(|| then(|u| u == [0x40, 1], |u| u == [0x42, 1]).then_some("HEVC"))
}

/// Two MPEG layer 2 sound frames of one kind in a row, the first of them near the start: one header alone is too few bits to go by.
fn is_mp2(b: &[u8]) -> bool {
    const RATES: [[usize; 14]; 2] =
        [[8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160], [32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384]];
    let twice = |at: usize| {
        let h = four(b, at).filter(|h| h[0] == 0xFF && h[1] & 0xF6 == 0xF4)?;
        let mpeg1 = usize::from(h[1] >> 3 & 1);
        let rate = RATES[mpeg1].get(usize::from(h[2] >> 4).checked_sub(1)?)?;
        let hertz = [22050, 24000, 16000].get(usize::from(h[2] >> 2 & 3))? << mpeg1;
        let next = four(b, at + 144_000 * rate / hertz + usize::from(h[2] >> 1 & 1))?;
        Some(next[..2] == h[..2] && next[2] & 0xFC == h[2] & 0xFC)
    };
    (0..2048).any(|at| twice(at) == Some(true))
}

/// DV has no box: a frame is blocks of 80 bytes, a header and then two of subcode. The header can be blank, as at a tape's start.
fn dv(b: &[u8]) -> Option<&'static str> {
    let at = b.windows(83).position(|w| w[..3] == [0x3F, 7, 0] && w[80..] == [0x3F, 7, 1])?;
    // the kind of signal, in the picture's source pack
    Some(match b.get(at + 371).map(|kind| kind & 0x1F) {
        Some(4) => "DVCPRO",
        Some(0x14 | 0x15 | 0x18) => "DVCPRO HD",
        _ => "DV",
    })
}

/// The program table of a transport stream (TS, and M2TS with 4 more bytes before each packet); `None` if it lists nothing known.
fn transport_stream(b: &[u8], found: &mut Found) -> Option<()> {
    // (a recording can begin in the middle of a packet)
    let (first, step) = [188, 192].into_iter().flat_map(|step| (0..step).map(move |first| (first, step)))
        .find(|(first, step)| (0..4).all(|i| b.get(first + i * step) == Some(&0x47)))?;
    let mut table = None;
    let mut section: Vec<u8> = Vec::new();
    for packet in b.get(first..)?.chunks(step).filter_map(|c| c.get(..188)) {
        if packet[0] != 0x47 {
            continue;
        }
        let pid = u16::from_be_bytes([packet[1] & 0x1F, packet[2]]);
        if packet[3] & 0x10 == 0 || (pid != 0 && Some(pid) != table) {
            continue;
        }
        let from = if packet[3] & 0x20 != 0 { 5 + packet[4] as usize } else { 4 };
        let Some(mut data) = packet.get(from..) else { continue };
        let begins = packet[1] & 0x40 != 0;
        if begins {
            let Some(rest) = data.first().and_then(|skip| data.get(1 + *skip as usize..)) else { continue };
            data = rest;
        }
        if pid == 0 {
            // the programs, 4 bytes each: number 0 is the network's own table
            if begins && table.is_none() {
                table = data.get(8..)?.chunks_exact(4).find(|p| p[..2] != [0, 0]).map(|p| u16::from_be_bytes([p[2] & 0x1F, p[3]]));
            }
            continue;
        }
        if begins {
            section.clear();
        } else if section.is_empty() {
            continue;
        }
        section.extend_from_slice(data);
        let len12 = |at: usize| Some((usize::from(section.get(at)? & 0x0F) << 8) | usize::from(*section.get(at + 1)?));
        let Some(end) = len12(1).map(|l| l + 3).filter(|end| section.len() >= *end) else { continue };
        let mut at = 12 + len12(10)?;
        while at + 5 <= end.saturating_sub(4) {
            let sound = match section[at] {
                0x03 | 0x04 => "MP2",
                0x0F | 0x11 => "AAC",
                0x81 => "AC-3",
                0x87 => "E-AC-3",
                _ => "",
            };
            if !sound.is_empty() {
                found.sound(sound.into());
            }
            let name = match section[at] {
                0x01 => "MPEG-1",
                0x02 => "MPEG-2",
                0x10 => "MPEG-4",
                0x1B => "H.264",
                0x21 => "JPEG 2000",
                0x24 => "HEVC",
                0x33 => "VVC",
                0xEA => "VC-1",
                _ => "",
            };
            if !name.is_empty() {
                found.video(name.into());
            }
            at += 5 + len12(at + 3)?;
        }
        return (found.video.is_some() || !found.sounds.is_empty()).then_some(());
    }
    None
}

/// The coding label of the picture's descriptor, or else the kind of essence the file says it wraps.
fn mxf(b: &[u8]) -> Option<Name> {
    // the property "picture essence coding" (32 01), 16 bytes long, and the start of every label
    if let Some(at) = find(b, &[0x32, 0x01, 0x00, 0x10, 0x06, 0x0E, 0x2B, 0x34])
        && let Some(label) = b.get(at + 4..at + 20)
    {
        // Sony's cameras (VENICE, BURANO) use labels of Sony's own. The last byte is the quality; a newer one is X-OCN all the same
        match label[8..15] {
            [0x0E, 0x06, 4, 1, 2, 6, 5] => return Some("X-OCN ST".into()),
            [0x0E, 0x06, 4, 1, 2, 6, 6] => return Some("X-OCN LT".into()),
            [0x0E, 0x06, 4, 1, 2, 6, 7] => return Some("X-OCN XT".into()),
            [0x0E, 0x06, 4, 1, 2, 6, _] => return Some("X-OCN".into()),
            [0x0E, 0x06, 4, 1, 2, 4, 2] => return Some("Sony RAW SQ".into()),
            [4, 1, 2, 1, 2, 1, 1] => return Some("ARRIRAW".into()),
            [4, 1, 2, 1, 2, 1, 2] => return Some("ARRIRAW HDE".into()),
            // Canon's XF-HEVC
            [0x0E, 0x15, 0, 4, 2, 0x10, 0] => return Some("HEVC".into()),
            _ => {}
        }
        let name = if label[8..11] != [4, 1, 2] { "" } else { match (label[11], label[12], label[13]) {
            (1, ..) => "Uncompressed",
            (2, 1, 0x31 | 0x32) => "H.264",
            (2, 1, 0x33..=0x3F) => "HEVC",
            (2, 1, 0x10..=0x1F) => "MPEG-1",
            (2, 1, 0x20..=0x2F) => "MPEG-4",
            (2, 1, _) => "MPEG-2",
            (2, 2, _) => "DV",
            (2, 3, 6) => match label[14] {
                1 => "ProRes 422 Proxy",
                2 => "ProRes 422 LT",
                3 => "ProRes 422",
                4 => "ProRes 422 HQ",
                5 => "ProRes 4444",
                6 => "ProRes 4444 XQ",
                _ => "ProRes",
            },
            (2, 3, _) => "JPEG 2000",
            (2, 0x71, 0x24..=0x28) => "DNxHR",
            (2, 0x71, _) => "DNxHD",
            _ => "",
        } };
        if !name.is_empty() {
            return Some(name.into());
        }
    }
    // Sony's own wrapping
    if find(b, &[0x0E, 0x06, 0x0D, 0x03, 0x02, 0x02]).is_some() {
        return Some("X-OCN".into());
    }
    const WRAPPED: [u8; 5] = [0x0D, 0x01, 0x03, 0x01, 0x02];
    b.windows(6).filter(|w| w[..5] == WRAPPED).find_map(|w| {
        Some(
            match w[5] {
                0x01 | 0x04 => "MPEG-2",
                0x02 => "DV",
                0x05 => "Uncompressed",
                0x0C => "JPEG 2000",
                0x10 => "H.264",
                0x11 => "DNxHD",
                0x1C => "ProRes",
                _ => return None,
            }
            .into(),
        )
    })
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::{ASF_HEADER, ASF_SOUND, ASF_STREAM, ASF_VIDEO, Format, IMAGE_ENDINGS, IMAGE_MARKS, MediaKind, Track, format_of, image_name, is_image_ext, media_kind, open_exr, raw_brand, raw_photo, texture_format, tiff_name};

    fn name(bytes: &[u8]) -> Option<String> {
        format_of(&mut Cursor::new(bytes), bytes.len() as u64, false).map(|f| f.name)
    }

    fn sound_file(bytes: &[u8]) -> Option<String> {
        format_of(&mut Cursor::new(bytes), bytes.len() as u64, true).map(|f| f.name)
    }

    fn iso_box(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        [&((8 + payload.len()) as u32).to_be_bytes()[..], kind, payload].concat()
    }

    fn track(handler: &[u8; 4], code: &[u8; 4], extra: &[u8]) -> Vec<u8> {
        let entry = iso_box(code, &[&[0u8; 28][..], extra].concat());
        let stsd = iso_box(b"stsd", &[&[0, 0, 0, 0, 0, 0, 0, 1][..], &entry].concat());
        let minf = iso_box(b"minf", &iso_box(b"stbl", &stsd));
        let hdlr = iso_box(b"hdlr", &[&[0u8; 8][..], handler, &[0; 12]].concat());
        iso_box(b"trak", &iso_box(b"mdia", &[hdlr, minf].concat()))
    }

    fn mp4(tracks: &[Vec<u8>]) -> Vec<u8> {
        [iso_box(b"ftyp", b"isom\0\0\0\0"), iso_box(b"mdat", &[0; 64]), iso_box(b"moov", &tracks.concat())].concat()
    }

    fn esds(object_type: u8) -> Vec<u8> {
        iso_box(b"esds", &[0, 0, 0, 0, 3, 0x80, 0x80, 0x80, 0x22, 0, 1, 0, 4, 0x80, 0x80, 0x80, 0x14, object_type, 0x15])
    }

    fn ebml(id: &[u8], payload: &[u8]) -> Vec<u8> {
        [id, &(0x1000_0000 | payload.len() as u32).to_be_bytes(), payload].concat()
    }

    fn mkv(codec: &str, private: &[u8]) -> Vec<u8> {
        let track = ebml(&[0xAE], &[ebml(&[0x86], codec.as_bytes()), ebml(&[0x63, 0xA2], private)].concat());
        // the Segment of a live recording has no length
        [ebml(&[0x1A, 0x45, 0xDF, 0xA3], &[0; 12]), vec![0x18, 0x53, 0x80, 0x67, 0xFF], ebml(&[0x16, 0x54, 0xAE, 0x6B], &track)].concat()
    }

    #[test]
    fn mp4_and_mov_files_name_the_codec_of_their_video_track() {
        for (code, want) in [
            (b"avc1", "H.264"), (b"hvc1", "HEVC"), (b"av01", "AV1"), (b"vp09", "VP9"), (b"apch", "ProRes 422 HQ"), (b"ap4h", "ProRes 4444"),
            (b"AVdh", "DNxHR"), (b"jpeg", "MJPEG"), (b"xdvc", "MPEG-2"), (b"dvh1", "DVCPRO HD"), (b"nr3d", "R3D NE"), (b"zzz9", "zzz9"),
        ] {
            let file = mp4(&[track(b"soun", b"mp4a", &esds(0x40)), track(b"vide", code, &[])]);
            assert_eq!(name(&file).as_deref(), Some(want));
        }
        assert_eq!(name(&mp4(&[track(b"vide", b"dvh1", &iso_box(b"hvcC", &[1]))])).as_deref(), Some("HEVC"), "Dolby Vision, not DVCPRO HD");
        assert_eq!(name(&mp4(&[track(b"vide", b"mp4v", &esds(0x61))])).as_deref(), Some("MPEG-2"));
        assert_eq!(name(&mp4(&[track(b"vide", b"encv", &[])])), None, "an encrypted track does not say what it is");
    }

    #[test]
    fn a_sound_file_names_its_sound_and_not_its_chapter_pictures() {
        assert_eq!(sound_file(&mp4(&[track(b"vide", b"jpeg", &[]), track(b"soun", b"alac", &[])])).as_deref(), Some("ALAC"));
        assert_eq!(sound_file(&mp4(&[track(b"soun", b"mp4a", &esds(0x40))])).as_deref(), Some("AAC"));
        assert_eq!(sound_file(&mp4(&[track(b"soun", b"mp4a", &esds(0x6B))])).as_deref(), Some("MP3"));
        // chapter pictures in front of the film do not become its format either
        assert_eq!(name(&mp4(&[track(b"vide", b"jpeg", &[]), track(b"vide", b"avc1", &[])])).as_deref(), Some("H.264"));
    }

    #[test]
    fn matroska_files_name_their_codec() {
        let vfw = [&[0u8; 16][..], b"XVID", &[0; 20]].concat();
        for (codec, private, want) in [
            ("V_MPEGH/ISO/HEVC", &[][..], "HEVC"), ("V_AV1", &[], "AV1"), ("V_PRORES", b"apcn", "ProRes 422"), ("V_MS/VFW/FOURCC", &vfw, "Xvid"),
            ("A_FLAC", &[], "FLAC"),
        ] {
            assert_eq!(name(&mkv(codec, private)).as_deref(), Some(want));
        }
    }

    #[test]
    fn a_video_lists_every_sound_and_subtitle_track_it_has() {
        let list = |bytes: &[u8]| {
            let f = format_of(&mut Cursor::new(bytes), bytes.len() as u64, false).unwrap();
            let say = |t: &Track| format!("{} {} {}{}", t.codec, t.channels.unwrap_or(0), t.language.as_deref().unwrap_or("-"), if t.forced { " forced" } else { "" });
            (f.name, f.sounds.iter().map(say).collect::<Vec<_>>(), f.subtitles.iter().map(say).collect::<Vec<_>>())
        };
        let kind = |codec: &str| ebml(&[0x86], codec.as_bytes());
        let language = |code: &str| ebml(&[0x22, 0xB5, 0x9C], code.as_bytes());
        let channels = |n: u8| ebml(&[0xE1], &ebml(&[0x9F], &[n]));
        let tracks = [
            kind("V_MPEGH/ISO/HEVC"),
            [kind("A_AC3"), channels(6)].concat(),
            [kind("A_AAC"), channels(2), language("ger"), ebml(&[0x22, 0xB5, 0x9D], b"de-AT")].concat(),
            [kind("A_OPUS"), language("und")].concat(),
            [kind("S_TEXT/UTF8"), language("fre")].concat(),
            [kind("S_HDMV/PGS"), language("spa"), ebml(&[0x55, 0xAA], &[1])].concat(),
            [kind("S_TEXT/ASS"), language("\0")].concat(),
        ]
        .map(|t| ebml(&[0xAE], &t))
        .concat();
        let film = [ebml(&[0x1A, 0x45, 0xDF, 0xA3], &[0; 12]), vec![0x18, 0x53, 0x80, 0x67, 0xFF], ebml(&[0x16, 0x54, 0xAE, 0x6B], &tracks)].concat();
        // (a track without a language is English, and without a count of channels has one: Matroska's own rule)
        let want = (vec!["AC-3 6 eng", "AAC 2 de-AT", "Opus 1 -"], vec!["SRT 0 fre", "PGS 0 spa forced", "ASS 0 -"]);
        let (name, sounds, subtitles) = list(&film);
        assert_eq!((&*name, sounds, subtitles), ("HEVC", want.0.iter().map(|s| s.to_string()).collect(), want.1.iter().map(|s| s.to_string()).collect()));

        // MP4: the language in the track's header, five bits a letter, and the channels in Dolby's own box or AAC's settings
        let spoken = |track: Vec<u8>, code: &[u8; 3]| {
            let packed = code.iter().fold(0u16, |n, c| n << 5 | u16::from(c - 0x60)).to_be_bytes();
            iso_box(b"trak", &iso_box(b"mdia", &[iso_box(b"mdhd", &[&[0u8; 20][..], &packed, &[0; 2]].concat()), track[16..].to_vec()].concat()))
        };
        let aac = iso_box(b"esds", &[0, 0, 0, 0, 3, 25, 0, 1, 0, 4, 17, 0x40, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5, 2, 0x11, 0xB0]);
        let film = mp4(&[
            track(b"vide", b"avc1", &[]),
            spoken(track(b"soun", b"ac-3", &iso_box(b"dac3", &[0x10, 0x3D, 0xC0])), b"eng"),
            spoken(track(b"soun", b"mp4a", &aac), b"und"),
            spoken(track(b"sbtl", b"tx3g", &[]), b"jpn"),
            track(b"text", b"text", &[]),
        ]);
        let (name, sounds, subtitles) = list(&film);
        assert_eq!((&*name, sounds, subtitles), ("H.264", vec!["AC-3 6 eng".to_string(), "AAC 6 -".into()], vec!["Timed Text 0 jpn".to_string()]));
        // the sound of a sound file is its name and not a track beside it
        let song = mp4(&[track(b"soun", b"alac", &[])]);
        assert_eq!(format_of(&mut Cursor::new(&song), song.len() as u64, true), Some(Format { name: "ALAC".into(), ..Default::default() }));
    }

    #[test]
    fn avi_and_wmv_files_name_their_codec() {
        let chunk = |id: &[u8; 4], data: &[u8]| [&id[..], &(data.len() as u32).to_le_bytes(), data].concat();
        let format = |code: &[u8; 4]| [&[0u8; 16][..], code, &[0; 20]].concat();
        let avi = |handler: &[u8; 4], code: &[u8; 4]| {
            let strl = [&b"strl"[..], &chunk(b"strh", &[&b"vids"[..], handler, &[0; 48]].concat()), &chunk(b"strf", &format(code))].concat();
            [&b"RIFF\0\0\0\0AVI "[..], &chunk(b"LIST", &[&b"hdrl"[..], &chunk(b"LIST", &strl)].concat())].concat()
        };
        assert_eq!(name(&avi(b"xvid", b"XVID")).as_deref(), Some("Xvid"));
        assert_eq!(name(&avi(b"mjpg", &[0; 4])).as_deref(), Some("MJPEG"));
        assert_eq!(name(&avi(b"DIB ", &[0; 4])).as_deref(), Some("Uncompressed"));

        let object = |id: &[u8; 16], data: &[u8]| [&id[..], &(24 + data.len() as u64).to_le_bytes(), data].concat();
        let stream = |kind: &[u8; 16], format: &[u8]| object(&ASF_STREAM, &[&kind[..], &[0; 38], format].concat());
        let asf = |streams: &[Vec<u8>]| object(&ASF_HEADER, &[&[0u8; 6][..], &streams.concat()].concat());
        let sound = stream(&ASF_SOUND, &[0x62, 0x01, 2, 0]);
        let video = stream(&ASF_VIDEO, &[&[0u8; 11][..], &format(b"WMV3")].concat());
        assert_eq!(name(&asf(&[sound.clone(), video])).as_deref(), Some("WMV 9"));
        assert_eq!(sound_file(&asf(&[sound])).as_deref(), Some("WMA Pro"));
    }

    #[test]
    fn mpeg_streams_name_their_codec() {
        let packet = |pid: u8, section: &[u8]| {
            let mut p = vec![0xFF; 188];
            p[..5].copy_from_slice(&[0x47, 0x40, pid, 0x10, 0]);
            p[5..5 + section.len()].copy_from_slice(section);
            p
        };
        // a program table (PAT) that points at PID 32, whose table (PMT) lists AAC sound and HEVC video
        let pat = packet(0, &[0, 0xB0, 13, 0, 1, 0xC1, 0, 0, 0, 1, 0xE0, 32, 0, 0, 0, 0]);
        let pmt = packet(32, &[2, 0xB0, 23, 0, 1, 0xC1, 0, 0, 0xE1, 0, 0xF0, 0, 0x0F, 0xE1, 1, 0xF0, 0, 0x24, 0xE1, 0, 0xF0, 0, 0, 0, 0, 0]);
        let other = packet(99, &[]);
        assert_eq!(name(&[pat.clone(), other.clone(), pmt.clone(), other.clone()].concat()).as_deref(), Some("HEVC"));
        // a recording that begins inside a packet, and one with a damaged packet in it
        let four = [other.clone(), other.clone(), other.clone(), other.clone()].concat();
        assert_eq!(name(&[&four[100..], &four, &pat, &pmt].concat()).as_deref(), Some("HEVC"));
        assert_eq!(name(&[&four[..], &[0; 188], &pat, &pmt].concat()).as_deref(), Some("HEVC"));

        assert_eq!(name(&[0, 0, 1, 0xB3, 20, 0, 240, 0x13, 1, 1, 1, 0, 0, 1, 0xB5, 0x14, 0, 0]).as_deref(), Some("MPEG-2"));
        assert_eq!(name(&[0, 0, 1, 0xB3, 20, 0, 240, 0x13, 1, 1, 1, 0, 0, 1, 0xB8, 0, 0, 0]).as_deref(), Some("MPEG-1"));
    }

    #[test]
    fn mxf_files_name_their_codec() {
        let mxf = |coding: [u8; 8]| [&[0x06, 0x0E, 0x2B, 0x34, 2, 5, 1, 1, 0x0D, 1, 2, 1, 1, 2, 4, 0, 0x32, 1, 0, 0x10, 0x06, 0x0E, 0x2B, 0x34, 4, 1, 1, 1][..], &coding, &[0; 32]].concat();
        for (coding, want) in [
            ([4, 1, 2, 2, 1, 0x31, 0x40, 1], "H.264"), ([4, 1, 2, 2, 3, 6, 4, 0], "ProRes 422 HQ"), ([4, 1, 2, 2, 0x71, 0x26, 0, 0], "DNxHR"),
            ([0x0E, 6, 4, 1, 2, 6, 5, 0], "X-OCN ST"), ([0x0E, 6, 4, 1, 2, 6, 6, 1], "X-OCN LT"), ([0x0E, 6, 4, 1, 2, 6, 7, 0], "X-OCN XT"),
            ([0x0E, 6, 4, 1, 2, 6, 9, 0], "X-OCN"), ([0x0E, 0x15, 0, 4, 2, 0x10, 0, 1], "HEVC"),
            ([4, 1, 2, 1, 2, 1, 1, 3], "ARRIRAW"), ([4, 1, 2, 1, 2, 1, 2, 2], "ARRIRAW HDE"), ([4, 1, 2, 1, 1, 1, 1, 0], "Uncompressed"),
        ] {
            assert_eq!(name(&mxf(coding)).as_deref(), Some(want));
        }
    }

    #[test]
    fn raw_and_cut_off_streams_name_their_codec() {
        let mpeg2 = [0, 0, 1, 0xB3, 20, 0, 240, 0x13, 1, 1, 1, 0, 0, 1, 0xB5, 0x14, 0, 0];
        let h264 = [0, 0, 0, 1, 0x67, 100, 0, 40, 0x80, 0, 0, 1, 0x68, 0xEE, 0x3C, 0x80];
        let hevc = [0, 0, 0, 1, 0x40, 1, 12, 1, 0x80, 0, 0, 1, 0x42, 1, 1, 0x80];
        let mpeg4 = [0, 0, 1, 0, 0, 0, 1, 0x20, 0, 0xC8, 0x88, 0x80, 0x0C, 0xD0, 0xB0, 0x42];
        for (stream, want) in [(&mpeg2[..], "MPEG-2"), (&h264, "H.264"), (&hevc, "HEVC"), (&mpeg4, "MPEG-4")] {
            assert_eq!(name(&[&[0x55; 40][..], stream].concat()).as_deref(), Some(want), "its start is gone");
            assert_eq!(name(&[&[0, 0, 1, 0xBA][..], &[0x55; 40], stream].concat()).as_deref(), Some(want), "in a program stream");
        }
        // (a slice of MPEG-2 can look like the first half of H.264)
        assert_eq!(name(&[&[0x55; 40][..], &h264[..9]].concat()), None);
    }

    #[test]
    fn old_and_rare_files_name_their_codec() {
        for (start, want) in [
            (&b".RMF\0\0\0\x12\0\x01MDPR\0\0VIDORV40\x02\x40DATA"[..], "RealVideo 9/10"), (b".RMF\0\0\0\x12\0\x01MDPR.ra\xfd\0\x05genrcookDATA", "Cook"),
            (b"NSVf\0\0\0\0\0\0\0\0NSVsVP61AAC ", "VP6"), (b"NSVsNONEMP3 \0\0\0\0", "MP3"), (b"\x84\x10\xff\xff\xff\xff\x1e\0\0\0\0\0\0\0\0\0", "RoQ"),
            (b"RIFF\0\0\0\0AMV LIST", "AMV"), (b"BBCD\0\0\0\0\x1c\0\0\0\0\0\0\0", "Dirac"),
            (b"\0\x81\x76\x0d\x0aVersion:Vivo/0.90", "Vivo"),
        ] {
            assert_eq!(name(start).as_deref(), Some(want));
        }
        assert_eq!(name(&mp4(&[track(b"vide", b"CRAW", &[])])).as_deref(), Some("Cinema RAW Light"));

        // layer 2 at 192 kbit/s and 48 kHz: 576 bytes a frame
        let frame = [&[0xFF, 0xFD, 0xA4, 0][..], &[0x55; 572]].concat();
        assert_eq!(name(&frame.repeat(2)).as_deref(), Some("MP2"));
        assert_eq!(name(&frame.repeat(3)[300..]).as_deref(), Some("MP2"), "it begins inside a frame");
        assert_eq!(name(&[&frame[..], &[0x55; 40]].concat()), None);

        for (kind, want) in [(0, "DV"), (4, "DVCPRO"), (0x14, "DVCPRO HD")] {
            let mut tape = vec![0; 700];
            tape[180..183].copy_from_slice(&[0x3F, 7, 0]);
            tape[260..263].copy_from_slice(&[0x3F, 7, 1]);
            tape[551] = kind;
            assert_eq!(name(&tape).as_deref(), Some(want));
        }
    }

    #[test]
    fn raw_photos_name_their_maker() {
        let photo = |ext: &str, bytes: &[u8]| raw_photo(&mut Cursor::new(bytes), bytes.len() as u64, ext, raw_brand(ext).unwrap());
        // one directory with one tag, whose text or number follows it
        let tiff = |mark: &[u8; 4], tag: u16, value: &[u8]| {
            [&mark[..], &8u32.to_le_bytes(), &1u16.to_le_bytes(), &tag.to_le_bytes(), &2u16.to_le_bytes(), &(value.len() as u32).to_le_bytes(), &26u32.to_le_bytes(), &[0; 4], value].concat()
        };
        let plain = tiff(b"II\x2a\0", 271, b"NIKON CORPORATION\0");
        for (ext, file, want) in [
            ("nef", plain.clone(), "Nikon RAW"), ("cr3", b"\0\0\0\x18ftypcrx \0\0\0\x01".to_vec(), "Canon RAW"), ("raf", b"FUJIFILMCCD-RAW ".to_vec(), "Fujifilm RAW"),
            ("rw2", tiff(b"II\x55\0", 271, b"Panasonic\0"), "Panasonic RAW"), ("dng", plain.clone(), "Digital Negative"),
            ("raw", tiff(b"II\x55\0", 271, b"LEICA CAMERA AG\0"), "Leica RAW"), ("orf", tiff(b"IIRO", 271, b"OLYMPUS CORPORATION\0"), "Olympus RAW"),
            ("orf", tiff(b"IIRO", 271, b"OM Digital Solutions\0"), "OM System RAW"), ("dng", tiff(b"II\x2a\0", 51044, &[0; 8]), "CinemaDNG"),
            ("tif", b"MM\0\x2a\0\0\0\x10\xba\xb0\xac\xbb".to_vec(), "Canon RAW"),
        ] {
            assert_eq!(photo(ext, &file).as_deref(), Some(want), "{ext}");
        }
        // the ending alone is not enough: an ordinary TIFF, another program's .raw and .cap, a text file
        for (ext, file) in [("tif", &plain[..]), ("raw", &[7; 64]), ("cap", b"\xd4\xc3\xb2\xa1\x02\0\x04\0\0\0\0\0"), ("ptx", &[3; 64]), ("nef", b"IIn this file, only text"), ("mdc", b"# rules for an editor")] {
            assert_eq!(photo(ext, file), None, "{ext}");
        }
        assert_eq!(raw_brand("jpg"), None);
    }

    #[test]
    fn pictures_are_named_by_what_is_in_them() {
        let heic = b"\0\0\0\x18ftypheic\0\0\0\0mif1heic";
        for (ext, file, want) in [
            ("jpg", &b"\xff\xd8\xff\xe0\0\x10JFIF"[..], Some("Joint Photographic Experts Group")),
            ("jpg", b"\x89PNG\r\n\x1a\n", Some("Portable Network Graphics")),
            ("tif", b"II\x2a\0\x08\0\0\0", Some("Tag Image File Format")),
            ("heic", heic, Some("High Efficiency Image Container")),
            ("heif", heic, Some("High Efficiency Image File Format")),
            ("avif", b"\0\0\0\x18ftypavif\0\0\0\0mif1avif", Some("AV1 Image File Format")),
            ("heic", b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom", None),
            ("svg", b"\xef\xbb\xbf<?xml version=\"1.0\"?>", Some("Scalable Vector Graphics")),
            // the same first bytes: a cursor, and an uncompressed Targa
            ("cur", b"\0\0\x02\0\x01\0", Some("Windows Cursor")),
            ("tga", b"\0\0\x02\0\0\0\0\0\0\0\0\0\x01\0\x01\0\x18\0", Some("Truevision TARGA")),
            ("iff", b"FOR4\0\0\0\x20CIMG", Some("Maya IFF")), ("ntf", b"NITF02.10", Some("National Imagery Transmission Format")), ("mrxs", b"\xff\xd8\xff\xe0", Some("MIRAX")),
            ("ase", b"\0\x02\0\0\xe0\xa5", Some("Aseprite")), ("ase", b"ASEF\0\x01\0\0", None), ("ntf", b"\x1a\0\0\x04", None), ("sketch", b"some text", None),
            // other files with a picture's ending: text, SID music, a disc image
            ("jpg", b"BM\x36\0\0\0\0\0\0\0\x36", Some("Windows Bitmap")), ("jpg", b"", None), ("jpg", b"BMW and other notes", None), ("svg", b"not a drawing", None), ("ecw", b"plain text", None),
            ("sid", b"PSID\0\x02", None), ("cdr", b"\0\0\0\0", None), ("ppm", b"Pixels", None),
        ] {
            assert_eq!(image_name(file, ext), want, "{ext}");
        }
    }

    #[test]
    fn a_tiff_says_when_it_is_a_map_or_a_slide() {
        let tiff = |tag: u16| [&b"II\x2a\0\x08\0\0\0\x01\0"[..], &tag.to_le_bytes(), &[3, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]].concat();
        for (ext, file, want) in [("tif", tiff(34735), Some("GeoTIFF")), ("tif", tiff(256), None), ("svs", tiff(256), Some("Aperio SVS")), ("svs", b"text".to_vec(), None)] {
            assert_eq!(tiff_name(&mut Cursor::new(&file), &file, ext), want, "{ext}");
        }
    }

    #[test]
    fn an_openexr_file_says_how_it_is_compressed() {
        let attribute = |name: &str, data: &[u8]| [name.as_bytes(), b"\0kind\0", &(data.len() as u32).to_le_bytes(), data].concat();
        let file = |compression: u8, kinds: &[u8]| {
            let mut channels: Vec<u8> = kinds.iter().flat_map(|&k| [&[b'R', 0, k][..], &[0; 15]].concat()).collect();
            channels.push(0);
            [&b"\x76\x2f\x31\x01\x02\0\0\0"[..], &attribute("artist", b"somebody"), &attribute("channels", &channels), &attribute("compression", &[compression]), &[0]].concat()
        };
        assert_eq!(open_exr(&file(8, &[1, 1, 1])).as_deref(), Some("OpenEXR (DWAA, half float)"));
        assert_eq!(open_exr(&file(3, &[2])).as_deref(), Some("OpenEXR (ZIP, 32-bit float)"));
        assert_eq!(open_exr(&file(0, &[1, 2])).as_deref(), Some("OpenEXR (uncompressed)"), "two kinds of numbers");
        assert_eq!(open_exr(&file(99, &[1])), None, "a compression from later on");
        let whole = file(4, &[1]);
        for cut in 0..whole.len() - 2 {
            assert_eq!(open_exr(&whole[..cut]), None, "cut off at {cut}");
        }
    }

    #[test]
    fn textures_say_how_their_pixels_are_packed() {
        // a header with these numbers at these places
        let file = |mark: &[u8], at: &[(usize, u32)]| {
            let mut b = vec![0; 160];
            b[..mark.len()].copy_from_slice(mark);
            for (at, n) in at {
                b[*at..at + 4].copy_from_slice(&n.to_le_bytes());
            }
            b
        };
        let code = |c: &[u8; 4]| u32::from_le_bytes(*c);
        let dx10 = |n| file(b"DDS ", &[(80, 4), (84, code(b"DX10")), (128, n)]);
        let ktx2 = |n| file(b"\xabKTX 20\xbb", &[(12, n)]);
        let ktx = |n| file(b"\xabKTX 11\xbb", &[(12, 0x0403_0201), (28, n)]);
        for (b, want) in [
            (file(b"DDS ", &[(80, 4), (84, code(b"DXT1"))]), Some("BC1 (DXT1)")), (file(b"DDS ", &[(80, 4), (84, code(b"ATI2"))]), Some("BC5")),
            (file(b"DDS ", &[(80, 0x41), (88, 32), (92, 0xFF_0000), (104, 0xFF00_0000)]), Some("Uncompressed BGRA8")),
            (file(b"DDS ", &[(80, 0x41), (88, 16), (92, 0xF00)]), Some("Uncompressed, 16-bit")),
            (dx10(72), Some("BC1 (DXT1, sRGB)")), (dx10(95), Some("BC6H")), (dx10(98), Some("BC7")), (dx10(99), Some("BC7 (sRGB)")), (dx10(9999), None),
            (ktx2(145), Some("BC7")), (ktx2(146), Some("BC7 (sRGB)")), (ktx2(141), Some("BC5")), (ktx2(142), Some("BC5")), (ktx2(157), Some("ASTC 4x4")), (ktx2(184), Some("ASTC 12x12 (sRGB)")),
            (file(b"\xabKTX 20\xbb", &[(48, 104), (116, 166 | 2 << 16)]), Some("Basis Universal (UASTC, sRGB)")),
            (file(b"\xabKTX 20\xbb", &[(48, u32::MAX)]), None),
            (ktx(0x8D64), Some("ETC1")), (ktx(0x93B7), Some("ASTC 8x8")), (ktx(0x9279), Some("ETC2 (sRGB)")), (ktx(1), None),
            (b"\x13\xab\xa1\x5c\x06\x06\x01".to_vec(), Some("ASTC 6x6")), (file(b"VTF\0", &[(52, 15)]), Some("BC3 (DXT5)")),
            (file(b"PVR\x03", &[(8, 15), (16, 1)]), Some("BC7 (sRGB)")), (b"DDS ".to_vec(), None),
        ] {
            assert_eq!(texture_format(&b).as_deref(), want, "{b:x?}");
        }
        assert_eq!(image_name(b"DDS ", "dds"), Some("DirectDraw Surface"), "for a number that is not known");
    }

    #[test]
    fn every_ending_belongs_to_one_of_the_four_kinds() {
        use MediaKind::{Audio, Image, RawImage, Video};
        for (ext, kind) in [("jpg", Image), ("tif", Image), ("dng", RawImage), ("cr3", RawImage), ("ari", Video), ("ogv", Video), ("mp2", Audio), ("m4b", Audio)] {
            assert_eq!(media_kind(ext), Some(kind), "{ext}");
        }
        assert_eq!(media_kind("txt"), None);
        assert!(IMAGE_MARKS.iter().flat_map(|m| m.0.split(' ')).chain(IMAGE_ENDINGS.iter().flat_map(|m| m.0.split(' '))).all(|e| e.is_empty() || is_image_ext(e)));
    }

    #[test]
    fn other_and_broken_files_have_no_format_line() {
        // the same endings, other files: TypeScript, a Go module, a web page behind a .gifv, a tracker module, noise
        assert_eq!(name("export const G: Goods = { GO: 'GG' };\n".repeat(500).as_bytes()), None);
        assert_eq!(name("G".repeat(4000).as_bytes()), None);
        assert_eq!(name(b"module example.com/app\n\ngo 1.24\n"), None);
        assert_eq!(name(b"<!DOCTYPE html><html><head></head></html>"), None);
        assert_eq!(name(&[&b"a song"[..], &[0; 1074], b"M.K.", &[7; 2000]].concat()), None);
        let mut seed = 1u32;
        let noise: Vec<u8> = std::iter::repeat_with(|| { seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (seed >> 24) as u8 }).take(200_000).collect();
        assert_eq!(name(&noise), None);
        assert_eq!(name(&[]), None);
        assert_eq!(name(&[0; 64]), None);
        assert_eq!(name(b"RIFF\x24\0\0\0WAVEfmt \x10\0\0\0"), None);
        assert_eq!(name(b"fLaC\0\0\0\x220123456789012345678901234567890123"), None);
        // cut off anywhere: no panic, and no other codec than the real one
        let files = [
            mp4(&[track(b"vide", b"mp4v", &esds(0x61))]), mkv("V_MS/VFW/FOURCC", &[&[0u8; 16][..], b"XVID"].concat()),
        ];
        for (file, real) in files.iter().zip(["MPEG-2", "Xvid"]) {
            for cut in 0..file.len() {
                assert!(name(&file[..cut]).is_none_or(|n| n == real), "cut at {cut}");
            }
        }
    }
}
