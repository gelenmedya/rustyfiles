use super::*;
use std::hash::{Hash, Hasher};
use std::os::windows::fs::MetadataExt;
use std::os::windows::ffi::OsStrExt;

mod mediainfo;

pub(super) const CODEC: &str = "RustyFiles.VideoCodec";
pub(super) const CARD: &str = "RustyFiles.VideoCard";

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct Video {
    codec: String,
    width: u64,
    height: u64,
    millis: u64,
    fps: u32,
    bitrate: u64,
    #[serde(default)]
    damaged: bool,
    #[serde(default)]
    retry_after: u64,
}

fn fourcc(value: u32) -> String {
    let bytes = value.to_le_bytes();
    if bytes.iter().all(u8::is_ascii_graphic) {
        return codec(std::str::from_utf8(&bytes).unwrap_or_default());
    }
    String::new()
}

fn codec(raw: &str) -> String {
    let raw = raw.trim();
    // Windows often returns a media subtype GUID with the FourCC in its first field.
    if let Some(id) = raw.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
        return id.split_once('-').filter(|(_, suffix)| suffix.eq_ignore_ascii_case("0000-0010-8000-00AA00389B71"))
            .and_then(|(code, _)| u32::from_str_radix(code, 16).ok()).map(fourcc).unwrap_or_default();
    }
    match raw.to_ascii_lowercase().as_str() {
        "avc" | "h264" | "avc1" | "h.264" | "x264" | "v_mpeg4/iso/avc" => "H.264",
        "hevc" | "hvc1" | "hev1" | "h265" | "h.265" | "x265" | "v_mpegh/iso/hevc" => "HEVC",
        "av01" | "av1" | "v_av1" => "AV1",
        "wmv3" | "windows media video 9" => "WMV3",
        "vp09" | "vp9" | "v_vp9" => "VP9",
        "" | "unknown" | "n/a" | "uncompressed" | "wmv" | "mp4" | "mkv" => "",
        _ if raw.starts_with('{') || raw.len() > 60 || raw.chars().all(|c| c.is_ascii_digit()) => "",
        _ => raw,
    }.to_owned()
}

fn video_file(path: &Path) -> bool {
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or_default();
    matches!(ext.to_ascii_lowercase().as_str(), "wmv" | "asf" | "mp4" | "m4v" | "mov" | "avi" | "mkv" |
        "webm" | "mpg" | "mpeg" | "ts" | "m2ts" | "mts" | "vob" | "flv" | "3gp" | "3g2" | "ogv" | "mxf")
}

impl Video {
    fn card(&self) -> String {
        let mut parts = Vec::new();
        if !self.codec.is_empty() { parts.push(self.codec.clone()); }
        if self.width > 0 && self.height > 0 { parts.push(format!("{}×{}", self.width, self.height)); }
        if self.millis > 0 {
            let time = duration_text(self.millis.saturating_mul(10000));
            parts.push(time.strip_prefix("00:").unwrap_or(&time).to_owned());
        }
        if self.fps > 0 { parts.push(format!("{} fps", frame_rate_text(self.fps))); }
        if self.bitrate > 0 { parts.push(format!("{} kbit/s", self.bitrate / 1000)); }
        parts.join(" · ")
    }

    fn from_windows(source: &SystemSource, path: &Path) -> Result<Self, ReadFail> {
        let names = ["System.Video.Compression", FRAME_WIDTH, FRAME_HEIGHT, DURATION, FRAME_RATE, TOTAL_BITRATE, "System.Video.FourCC"].map(Arc::<str>::from);
        let cells = source.read(path, &names)?;
        let number = |i: usize| match &cells[i].value {
            PropValue::Int(n) => (*n).max(0) as u64,
            _ => 0,
        };
        let code = fourcc(number(6) as u32);
        Ok(Self {
            codec: if code.is_empty() { codec(&cells[0].text) } else { code },
            width: number(1), height: number(2),
            millis: number(3) / 10000, fps: number(4) as u32, bitrate: number(5),
            ..Self::default()
        })
    }
}

fn cache_path(path: &Path) -> PathBuf {
    // A drive letter can point at a different server on the next visit.
    if crate::drives::is_network_path(path)
        && let Some(std::path::Component::Prefix(prefix)) = path.components().next()
        && let std::path::Prefix::Disk(letter) = prefix.kind()
        && let Some((_, share)) = crate::drives::mapped_drives().into_iter()
            .find(|(drive, _)| drive.eq_ignore_ascii_case(&(letter as char))) {
        return PathBuf::from(share).join(path.components().skip(2).collect::<PathBuf>());
    }
    path.to_owned()
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs()
}

impl Video {
    fn reusable(&self, time: u64) -> bool {
        !self.codec.is_empty() || self.damaged || self.retry_after > time
    }
}

// A movie can have its index after the media data. Skip whole boxes without reading the payload.
// Only recognise standalone MP4 layouts. Fragments and unfamiliar boxes are inconclusive.
fn missing_index(mut file: impl std::io::Read + std::io::Seek, size: u64) -> bool {
    let mut pos = 0;
    for _ in 0..64 {
        let mut header = [0; 8];
        if size - pos < 8 || file.seek(std::io::SeekFrom::Start(pos)).is_err()
            || file.read_exact(&mut header).is_err() { return false; }
        let kind = &header[4..];
        if pos == 0 {
            if kind != b"ftyp" { return false; }
        } else if header == [0; 8] {
            let mut padding = [0; 64];
            return file.read_exact(&mut padding).is_ok() && padding == [0; 64];
        } else if !matches!(kind, b"free" | b"mdat") {
            return false;
        }
        let mut len = u32::from_be_bytes(header[..4].try_into().unwrap()) as u64;
        if len == 1 {
            let mut wide = [0; 8];
            if file.read_exact(&mut wide).is_err() { return false; }
            len = u64::from_be_bytes(wide);
            if len < 16 { return false; }
        } else if len == 0 {
            len = size - pos;
        }
        if len < 8 || len > size - pos || (pos == 0 && len < 16) { return false; }
        pos += len;
        if pos == size { return kind == b"mdat"; }
    }
    false
}

fn probe(mut windows: impl FnMut() -> Result<Video, ReadFail>,
         fallback: impl FnOnce(&mut Video) -> bool, time: u64) -> Result<Video, ReadFail> {
    let first = windows();
    let result = if matches!(first, Err(ReadFail::Timeout)) { windows() } else { first };
    let (mut v, failure) = match result {
        Ok(v) => (v, None),
        Err(ReadFail::OnlineOnly) => return Err(ReadFail::OnlineOnly),
        Err(e) => (Video::default(), Some(e)),
    };
    if v.codec.is_empty() {
        let opened = fallback(&mut v);
        if v.codec.is_empty() && !v.damaged {
            if matches!(failure, Some(ReadFail::Timeout)) { return Err(ReadFail::Timeout); }
            // A successful read can still lack a codec. Try again tomorrow in case the readers change.
            if opened && failure.is_none() { v.retry_after = time + 86400; }
        }
    }
    Ok(v)
}

fn cache_key(path: &Path, size: u64, modified: u64) -> u64 {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    (path, size, modified).hash(&mut hash);
    hash.finish()
}

fn lookup(source: &SystemSource, path: &Path) -> Result<Video, ReadFail> {
    if !video_file(path) { return Ok(Video::default()); }
    let md = std::fs::symlink_metadata(path).map_err(|_| ReadFail::Unavailable)?;
    precheck(md.file_attributes())?;
    if !md.is_file() { return Ok(Video::default()); }
    let key = cache_key(&cache_path(path), md.len(), md.last_write_time());
    let dir = std::env::var_os("RUSTYFILES_CONFIG_DIR").filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(crate::portable::data_dir)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("RustyFiles")))
        .map(|p| p.join("video-v1"));
    let file = dir.as_ref().map(|d| d.join(format!("{key:016x}.json")));
    if let Some(bytes) = file.as_ref().and_then(|p| std::fs::read(p).ok())
        && let Ok(v) = serde_json::from_slice::<Video>(&bytes)
        && v.reusable(now()) {
        return Ok(v);
    }
    let v = if md.len() == 0 {
        Video { damaged: true, ..Video::default() }
    } else {
        probe(|| Video::from_windows(source, path), |v| {
            let opened = mediainfo::fill(path, v);
            if v.codec.is_empty() && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
                && let Ok(file) = std::fs::File::open(path) {
                v.damaged = missing_index(file, md.len());
            }
            opened
        }, now())?
    };
    if v.reusable(now()) && let (Some(dir), Some(file)) = (dir, file)
        && let Ok(bytes) = serde_json::to_vec(&v) {
        let _ = std::fs::create_dir_all(dir);
        let temp = file.with_extension(format!("{}.{:?}.tmp", std::process::id(), std::thread::current().id()));
        if std::fs::write(&temp, bytes).is_ok() && std::fs::rename(&temp, file).is_err() {
            let _ = std::fs::remove_file(temp);
        }
    }
    Ok(v)
}

pub(super) fn read(source: &SystemSource, path: &Path, names: &[Arc<str>]) -> Result<Vec<PropCell>, ReadFail> {
    let other: Vec<_> = names.iter().filter(|n| !matches!(&***n, CODEC | CARD)).cloned().collect();
    let mut cells = if other.is_empty() {
        Vec::new()
    } else {
        match source.read(path, &other) {
            Ok(cells) => cells,
            Err(ReadFail::Unavailable | ReadFail::Timeout) if video_file(path) => vec![PropCell::empty(); other.len()],
            Err(e) => return Err(e),
        }
    }.into_iter();
    let v = match lookup(source, path) {
        Ok(v) => v,
        Err(_) if !other.is_empty() => Video::default(),
        Err(e) => return Err(e),
    };
    let card = v.card();
    Ok(names.iter().map(|name| {
        if v.damaged && matches!(&**name, CODEC | CARD) {
            let mut cell = PropCell::empty();
            cell.text = rf_core::propcols::VIDEO_WARNING.into();
            return cell;
        }
        let text = match &**name {
            CODEC => &v.codec,
            CARD => &card,
            _ => return cells.next().unwrap_or_else(PropCell::empty),
        };
        PropCell::new(text, PropValue::text(text))
    }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_timeout_still_gives_mediainfo_a_turn() {
        let mut calls = 0;
        let v = probe(|| {
            calls += 1;
            Err(ReadFail::Timeout)
        }, |v| {
            v.codec = "HEVC".into();
            true
        }, 10).unwrap();
        assert_eq!(calls, 2);
        assert_eq!(v.codec, "HEVC");
        assert!(!v.damaged);
        assert!(matches!(probe(|| Err(ReadFail::Timeout), |_| true, 10), Err(ReadFail::Timeout)));
    }

    #[test]
    fn a_successful_retry_skips_mediainfo() {
        let mut answers = [Err(ReadFail::Timeout), Ok(Video { codec: "AV1".into(), ..Video::default() })].into_iter();
        let v = probe(|| answers.next().unwrap(), |_| panic!("Windows found the codec"), 10).unwrap();
        assert_eq!(v.codec, "AV1");
    }

    #[test]
    fn changing_the_size_or_write_time_discards_the_saved_answer() {
        let path = Path::new("movie.mp4");
        let key = cache_key(path, 10, 20);
        assert_ne!(key, cache_key(path, 11, 20));
        assert_ne!(key, cache_key(path, 10, 21));
    }

    #[test]
    fn an_unknown_codec_expires_and_a_failed_read_is_not_saved() {
        let v = probe(|| Ok(Video::default()), |_| true, 10).unwrap();
        let saved: Video = serde_json::from_slice(&serde_json::to_vec(&v).unwrap()).unwrap();
        assert!(saved.reusable(11));
        assert!(!saved.damaged);
        assert!(!saved.reusable(86410));
        assert!(!probe(|| Ok(Video::default()), |_| false, 10).unwrap().reusable(11));
        assert!(!probe(|| Err(ReadFail::Unavailable), |_| true, 10).unwrap().reusable(11));
        assert!(matches!(probe(|| Err(ReadFail::OnlineOnly), |_| panic!("Do not recall a cloud file"), 10),
            Err(ReadFail::OnlineOnly)));
    }

    #[test]
    fn an_index_after_the_movie_data_is_valid() {
        let check = |tail: &[u8]| {
            let bytes = [b"\0\0\0\x10ftypisom0000".as_slice(), tail].concat();
            missing_index(std::io::Cursor::new(&bytes), bytes.len() as u64)
        };
        assert!(check(b"\0\0\0\x08free\0\0\0\x0cmdatdata"));
        assert!(check(b"\0\0\0\0mdatdata"));
        assert!(check(&[0; 128]));
        assert!(!check(b"\0\0\0\x0cmdatdata\0\0\0\x08moov"));
        assert!(!check(b"\0\0\0\x08moof\0\0\0\0mdatdata"));
        assert!(!check(b"\0\0\0\x01mdat\0\0\0\0\0\0\0\x10\0\0\0\x08moov"));
        assert!(!check(&[0; 8]));
        assert!(!check(b"\0\0\0\x01mdat\xff\xff\xff\xff\xff\xff\xff\xff"));
    }

    #[test]
    fn both_sources_sort_the_same_codec_together() {
        assert_eq!(codec("avc1"), codec("AVC"));
        assert_eq!(codec("hvc1"), codec("H.265"));
        assert_eq!(codec("wmv3"), "WMV3");
        assert_eq!(codec("{34363248-0000-0010-8000-00AA00389B71}"), "H.264");
        assert_eq!(fourcc(1129727304), "HEVC");
        assert_eq!(fourcc(u32::from_le_bytes(*b"WMV3")), "WMV3");
        assert_eq!(codec("WMV"), "");
        assert!(!video_file(Path::new("cover.jpg")));
        assert!(video_file(Path::new("movie.WMV")));
    }

    #[test]
    fn a_narrow_card_shows_the_codec_first() {
        let v = Video { codec: "WMV3".into(), width: 428, height: 240, millis: 1364000, fps: 25000, bitrate: 368000, ..Video::default() };
        assert_eq!(v.card(), "WMV3 · 428×240 · 22:44 · 25 fps · 368 kbit/s");
        assert_eq!(Video::default().card(), "");
    }
}
