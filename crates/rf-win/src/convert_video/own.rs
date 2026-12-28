//! Videos Windows cannot decode, read by our own decoder (`rustdecoder`, DirectLook's): HEVC on a PC without the Store's HEVC Video
//! Extensions first of all (issue 7133). The graphics card's video engine decodes, turns, resizes and changes the colours (HDR becomes
//! ordinary brightness, as in DirectLook); the pictures then go to the same Windows encoder as always, and the sound is Windows' too.

use rustdecoder::present::{Colorimetry, Converter, Params, Source, Target, rotated_size};
use rustdecoder::{Frame, VideoDecoder};

use super::*;

/// The pictures of a video, upright and at the size asked for.
pub(super) struct Pictures {
    dec: VideoDecoder,
    conv: Converter,
    params: Params,
    /// What the card draws into: the wanted size doubled `halvings` times.
    target: Target,
    halvings: u32,
    size: (u32, u32),
    duration: u64,
    /// The first picture was looked at (see [`is_empty`]).
    looked: bool,
}

impl Pictures {
    /// `size` decides the pictures' size from the shown size of the video, as in [`open_frames`].
    pub(super) fn open(source: &Path, size: impl Fn(u32, u32) -> (u32, u32)) -> Result<Self> {
        let dec = VideoDecoder::open(source)?;
        let info = dec.info().clone();
        let params = Params { colour: Colorimetry::from_vui(&info.vui, info.width, info.height), rotation: info.rotation, flip: false };
        let (sw, sh) = rotated_size(info.display.0, info.display.1, info.rotation);
        let (w, h) = size(sw, sh);
        ensure!(w > 0 && h > 0, "the video has no size");
        // (the card looks at four points for a pixel: a picture made much smaller at once would skip most of the video's. It is drawn
        // at no less than half the video's size and halved from there.)
        let mut halvings = 0;
        while halvings < 6 && (w << halvings) * 2 < sw {
            halvings += 1;
        }
        let conv = Converter::new(&dec.gpu().device, &dec.gpu().context)?;
        let target = conv.create_target(w << halvings, h << halvings)?;
        let mut pictures = Self { dec, conv, params, target, halvings, size: (w, h), duration: 0, looked: false };
        let last = pictures.dec.track().samples.iter().map(|s| s.pts).max().unwrap_or(0);
        pictures.duration = pictures.time(last).max(0) as u64;
        Ok(pictures)
    }

    /// A time of the track in 100 ns units.
    fn time(&self, pts: i64) -> i64 {
        (pts as i128 * 10_000_000 / self.dec.track().timescale.max(1) as i128) as i64
    }

    /// The pictures' rate, from the times of the first ones (the whole track's mean is off for a recording with gaps).
    fn rate(&self) -> (u32, u32) {
        let times: Vec<i64> = self.dec.track().samples.iter().take(64).map(|s| self.time(s.pts)).collect();
        let fps = video::rate_from_times(&times).unwrap_or_else(|| self.dec.track().frame_rate());
        if fps > 0.0 { video::nice_rate(fps) } else { (30, 1) }
    }
}

impl Film for Pictures {
    type Shot = Frame;

    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn duration(&self) -> u64 {
        self.duration
    }

    fn seek(&mut self, to: i64) -> Result<()> {
        // (the last picture before the time that needs no other)
        let samples = &self.dec.track().samples;
        let key = samples.iter().enumerate().filter(|(_, s)| s.key && self.time(s.pts) <= to).max_by_key(|(_, s)| s.pts).map_or(0, |(i, _)| i);
        self.dec.seek_to_sample(key);
        Ok(())
    }

    /// (A picture is good until the next one is asked for: the decoder uses its place again.)
    fn next(&mut self) -> Result<Option<(i64, Frame)>> {
        while let Some(f) = self.dec.next_frame()? {
            let ts = self.time(f.pts);
            // (what lies before the start is there for the decoder only)
            if ts >= 0 {
                return Ok(Some((ts, f)));
            }
        }
        Ok(None)
    }

    fn rgba(&mut self, frame: &Frame) -> Result<(u32, u32, Vec<u8>)> {
        self.conv.convert(&Source::from_frame(frame), &self.params, &self.target)?;
        let mut rgba = self.conv.read_rgba(&self.target)?;
        for i in (0..self.halvings).rev() {
            rgba = halved(&rgba, (self.size.0 << i) as usize);
        }
        // (a video's picture is solid)
        for px in rgba.chunks_exact_mut(4) {
            px[3] = 255;
        }
        if !self.looked {
            ensure!(!is_empty(&rgba), "the graphics card gave an empty picture");
            self.looked = true;
        }
        Ok((self.size.0, self.size.1, rgba))
    }
}

/// An RGBA picture made half as wide and high, `w` pixels wide after it: every pixel the mean of four.
fn halved(rgba: &[u8], w: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgba.len() / 4);
    for rows in rgba.chunks_exact(w * 16) {
        let (top, bottom) = rows.split_at(w * 8);
        for (a, b) in top.chunks_exact(8).zip(bottom.chunks_exact(8)) {
            for k in 0..4 {
                out.push(((a[k] as u32 + a[k + 4] as u32 + b[k] as u32 + b[k + 4] as u32 + 2) / 4) as u8);
            }
        }
    }
    out
}

/// Whether a picture is the one flat green of a place the graphics card never decoded into (issue 4224: some drivers say all is well
/// and give nothing). All zeroes are this green: no red, no blue, and 77 or 135 of it by the two ways to read them.
fn is_empty(rgba: &[u8]) -> bool {
    let Some(first) = rgba.first_chunk::<4>() else { return true };
    let [r, g, b, _] = *first;
    r == 0 && b == 0 && (70..=140).contains(&g) && rgba.chunks_exact(4).all(|p| p == first)
}

/// The video's sound as Windows reads it, fed to the writer beside the pictures.
struct Sound {
    reader: IMFSourceReader,
    idx: u32,
    pcm: Pcm,
    ended: bool,
}

impl Sound {
    /// `None`: the video has none.
    fn open(source: &Path) -> Result<Option<Self>> {
        let movie = rustdecoder::container::read(&mut std::fs::File::open(source)?)?;
        if movie.audio().is_none() {
            return Ok(None);
        }
        let (reader, streams) = super::open(source)?;
        let idx = streams.audio.ok_or_else(|| anyhow!("Windows does not find the sound of this video"))?;
        select_only(&reader, &[idx])?;
        let pcm = setup_audio(&reader, idx, 2)?;
        Ok(Some(Self { reader, idx, pcm, ended: false }))
    }

    /// Writes the sound up to the time `until`.
    fn write(&mut self, writer: &IMFSinkWriter, sink: u32, until: i64) -> Result<()> {
        while !self.ended {
            let (mut flags, mut ts) = (0u32, 0i64);
            let mut sample: Option<IMFSample> = None;
            unsafe { self.reader.ReadSample(self.idx, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))? };
            ensure!(flags & FLAG_ERROR == 0, "Windows could not read the sound to its end");
            if let Some(s) = sample {
                unsafe { writer.WriteSample(sink, &s).context("Windows' encoder refused a piece of sound")? };
            }
            if flags & FLAG_END_OF_STREAM != 0 {
                self.ended = true;
                unsafe { writer.NotifyEndOfSegment(sink)? };
            } else if ts >= until {
                break;
            }
        }
        Ok(())
    }
}

/// A packed NV12 picture as a sample for the writer.
fn sample(nv12: &[u8], ts: i64, duration: i64) -> Result<IMFSample> {
    unsafe {
        let buffer = MFCreateMemoryBuffer(nv12.len() as u32)?;
        let mut to = std::ptr::null_mut::<u8>();
        buffer.Lock(&mut to, None, None)?;
        std::ptr::copy_nonoverlapping(nv12.as_ptr(), to, nv12.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(nv12.len() as u32)?;
        let made = MFCreateSample()?;
        made.AddBuffer(&buffer)?;
        made.SetSampleTime(ts)?;
        made.SetSampleDuration(duration)?;
        Ok(made)
    }
}

/// The video into an MP4. `ffmpeg`: whether the PC has it, which then takes along a sound Windows cannot read.
pub(super) fn transcode(job: &VideoJob, ffmpeg: bool, rep: &mut dyn Reporter) -> Result<()> {
    startup();
    let mut pictures = Pictures::open(&job.source, |w, h| video::fit_short_side(w, h, job.options.short_side))?;
    let mut sound = match Sound::open(&job.source) {
        Ok(s) => s,
        Err(e) if ffmpeg => return Err(e),
        Err(e) => {
            rep.note(&format!("the video is made without its sound: {e:#}"));
            None
        }
    };
    let (w, h) = pictures.size;
    let (fps_num, fps_den) = pictures.rate();
    let info = VideoInfo { width: w, height: h, fps_num, fps_den, rotation: 0, par: (1, 1) };
    let picture_time = 10_000_000 * fps_den as i64 / fps_num.max(1) as i64;

    // (the first picture before the encoder is asked for anything: a card that cannot decode the video says so here)
    let mut next = pictures.next()?;
    ensure!(next.is_some(), "the video has no pictures");
    let (writer, sink_v, sink_a) = mp4_writer(job, w, h, &info, sound.as_ref().map(|s| s.pcm), true)?;
    check(rep, 0.0)?;
    while let Some((ts, frame)) = next {
        let (_, _, rgba) = pictures.rgba(&frame)?;
        let nv12 = video::rgba_to_nv12(&rgba, w as usize, h as usize).ok_or_else(|| anyhow!("a picture of an unexpected size"))?;
        unsafe { writer.WriteSample(sink_v, &sample(&nv12, ts, picture_time)?).context("Windows' encoder refused a picture")? };
        if let (Some(s), Some(sink)) = (&mut sound, sink_a) {
            s.write(&writer, sink, ts)?;
        }
        check(rep, if pictures.duration > 0 { ts as f64 / pictures.duration as f64 * 0.98 } else { 0.0 })?;
        next = pictures.next()?;
    }
    unsafe { writer.NotifyEndOfSegment(sink_v)? };
    if let (Some(s), Some(sink)) = (&mut sound, sink_a) {
        s.write(&writer, sink, i64::MAX)?;
    }
    finish(&writer, rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_halved_to_the_mean_of_its_pixels() {
        // 4 x 2 pixels: the left four are 0, 10, 20, 30 and the right four 100
        let px = |v: u8| [v, v, v, 255];
        let rgba: Vec<u8> = [px(0), px(10), px(100), px(100), px(20), px(30), px(100), px(100)].concat();
        assert_eq!(halved(&rgba, 2), [px(15), px(100)].concat());
    }

    #[test]
    fn only_one_flat_green_is_an_empty_picture() {
        assert!(is_empty(&[0, 135, 0, 255].repeat(8)));
        assert!(!is_empty(&[0, 0, 0, 255].repeat(8)), "a film may start black");
        let mut meadow = [0, 135, 0, 255].repeat(8);
        meadow[4] = 20;
        assert!(!is_empty(&meadow));
    }
}
