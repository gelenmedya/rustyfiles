//! Video conversion by the `ffmpeg` program, for the systems that use it: always on Linux (`rf_linux::ffmpeg_video`), and on Windows
//! when neither Windows nor our own decoder can read a video (`rf_win::convert_video`, issue 7133). No library is linked and no
//! dependency is added: `ffmpeg` and `ffprobe` are started as programs when the PC has them.
//!
//! WHICH ENCODER MAKES AN MP4, IN ORDER ([`encoders`]). The graphics card first, the processor last:
//!
//! Windows:
//!
//! | Order | Hardware                                | H.264        | HEVC         | AV1         |
//! |-------|-----------------------------------------|--------------|--------------|-------------|
//! | 1     | NVIDIA (NVENC)                          | `h264_nvenc` | `hevc_nvenc` | `av1_nvenc` |
//! | 2     | AMD, a card or in the processor (AMF)   | `h264_amf`   | `hevc_amf`   | `av1_amf`   |
//! | 3     | Intel, a card or in the processor (QSV) | `h264_qsv`   | `hevc_qsv`   | `av1_qsv`   |
//! | 4     | any other, by Windows (Snapdragon)      | `h264_mf`    | `hevc_mf`    | `av1_mf`    |
//! | 5     | the processor                           | `libx264`    | `libx265`    | `libsvtav1` |
//!
//! Linux (the menu offers H.264 only for now; the other two columns are ready for when it offers more):
//!
//! | Order | Hardware                                | H.264        | HEVC         | AV1         |
//! |-------|-----------------------------------------|--------------|--------------|-------------|
//! | 1     | NVIDIA (NVENC)                          | `h264_nvenc` | `hevc_nvenc` | `av1_nvenc` |
//! | 2     | AMD and Intel (VAAPI), card after card  | `h264_vaapi` | `hevc_vaapi` | `av1_vaapi` |
//! | 3     | Intel (QSV)                             | `h264_qsv`   | `hevc_qsv`   | `av1_qsv`   |
//! | 4     | the processor                           | `libx264`    | `libx265`    | `libsvtav1` |
//!
//! macOS: nothing here is used, the Mac app has no video conversion.
//!
//! The other targets (GIF, PNG, JPEG, M4A, MP3, WAV) have one encoder each and no order.
//!
//! Being listed by ffmpeg says nothing about the PC (a build lists NVIDIA's and AMD's side by side), so each is simply tried: one that
//! is not there ends in about a tenth of a second with nothing written, and the next one is begun. One that had begun and then failed
//! is followed by the processor at once.
//!
//! The new file is made (empty) by the caller; ffmpeg overwrites that one file (`-y`) and nothing else.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};

use crate::video::{AV1_SHARE, HEVC_SHARE, VideoJob, VideoOptions, VideoQuality, VideoTarget, fit_short_side, gif_fps, mp3_kbps, video_bitrate_share};

/// The stop of a conversion the caller asked for.
#[derive(Debug)]
pub struct Stopped;

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the conversion was stopped")
    }
}

impl std::error::Error for Stopped {}

/// The two programs, as names to be found on the `PATH` or as full paths.
#[derive(Clone, Debug)]
pub struct Tools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

/// What `ffprobe` says about a video; each part may be missing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Probe {
    /// Seconds.
    pub duration: Option<f64>,
    pub size: Option<(u32, u32)>,
    pub fps: Option<f64>,
}

/// One way to make the picture of an MP4.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Encoder {
    /// A graphics card's encoder that takes ordinary pictures.
    Card(&'static str),
    /// Linux's VAAPI (AMD's and Intel's cards) on one graphics card: the pictures are handed to the card first.
    Vaapi(&'static str, PathBuf),
    /// The processor.
    Software(&'static str),
}

/// The encoders to try for `target`, in the order of the tables at the top of this file. `cards` are the graphics cards of a Linux PC (`/dev/dri/renderD*`); `None` is Windows.
/// NVIDIA and AMD come before Intel: in a PC with two cards the Intel one is nearly always the small one inside the processor.
/// An AMD card inside a processor is asked for by the same name as one that is a card of its own.
pub fn encoders(target: VideoTarget, cards: Option<&[PathBuf]>) -> Vec<Encoder> {
    use Encoder::*;
    let (nvidia, amd, intel, windows, vaapi, software) = match target {
        VideoTarget::Mp4H264 => ("h264_nvenc", "h264_amf", "h264_qsv", "h264_mf", "h264_vaapi", "libx264"),
        VideoTarget::Mp4Hevc => ("hevc_nvenc", "hevc_amf", "hevc_qsv", "hevc_mf", "hevc_vaapi", "libx265"),
        VideoTarget::Mp4Av1 => ("av1_nvenc", "av1_amf", "av1_qsv", "av1_mf", "av1_vaapi", "libsvtav1"),
        _ => return Vec::new(),
    };
    let mut all = vec![Card(nvidia)];
    match cards {
        // (the last one is Windows' own door to the card: a Snapdragon's has no other)
        None => all.extend([Card(amd), Card(intel), Card(windows)]),
        Some(cards) => {
            all.extend(cards.iter().map(|c| Vaapi(vaapi, c.clone())));
            all.push(Card(intel));
        }
    }
    all.push(Software(software));
    all
}

/// CRF of the software encoders: lower is better. The scales differ (x265's 28 looks about like x264's 23).
fn crf(encoder: &str, quality: VideoQuality) -> &'static str {
    let [low, medium, high] = match encoder {
        "libx265" => ["33", "28", "23"],
        "libsvtav1" => ["42", "35", "27"],
        _ => ["28", "23", "18"],
    };
    match quality {
        VideoQuality::Low => low,
        VideoQuality::Medium => medium,
        VideoQuality::High => high,
    }
}

/// kbit/s of the AAC sound.
fn aac_kbps(quality: VideoQuality) -> u32 {
    match quality {
        VideoQuality::Low => 96,
        VideoQuality::Medium => 128,
        VideoQuality::High => 192,
    }
}

/// ffmpeg's `-q:v` (2 best to 31 worst) of a JPEG frame of the quality's percent.
fn jpeg_q(quality: VideoQuality) -> u32 {
    (31.0 - quality.jpeg_quality() as f64 / 100.0 * 29.0).round().clamp(2.0, 31.0) as u32
}

/// The filter that makes the picture at most `short_side` pixels on its shortest side (never bigger) and both sides even.
fn mp4_filter(short_side: Option<u32>) -> String {
    let even = "scale=w=trunc(iw/2)*2:h=trunc(ih/2)*2";
    match short_side {
        Some(n) if n >= 2 => format!("scale=w='if(gt(iw,ih),-2,min(iw,{n}))':h='if(gt(iw,ih),min(ih,{n}),-2)',{even}"),
        _ => even.to_string(),
    }
}

/// Makes the pixels square: a DVD's or a TV recording's picture is stored narrower than it is shown, which a GIF cannot say and most
/// programs do not read from a PNG or a JPEG.
const SQUARE: &str = "scale=w='if(eq(sar,1),iw,trunc(iw*sar+0.5))':h=ih,setsar=1";

/// The filter of a GIF: `fps` pictures a second, at most `side` pixels on the longest side, one palette made from the whole video.
fn gif_filter(fps: f64, side: u32) -> String {
    format!(
        "fps={fps:.3},{SQUARE},scale=w='if(gt(iw,ih),min(iw,{side}),-1)':h='if(gt(iw,ih),-1,min(ih,{side}))':flags=lanczos,split[a][b];[a]palettegen[p];[b][p]paletteuse"
    )
}

/// The second a still picture is taken at: the asked one, or just before the end when that is past it.
fn frame_time(options: &VideoOptions, duration: Option<f64>) -> f64 {
    let at = options.at_secs.max(0.0);
    match duration {
        Some(d) if d > 0.0 && at >= d => (d - 0.1).max(0.0),
        _ => at,
    }
}

/// The bits a second a graphics card's encoder is given: what the Windows converter gives its own. (Each card's encoder has a quality
/// scale of its own, or none; the bitrate is the one thing all of them understand alike.) A video that says no size counts as 1080p.
fn card_bitrate(job: &VideoJob, probe: &Probe) -> u32 {
    let (w, h) = probe.size.unwrap_or((1920, 1080));
    let (w, h) = fit_short_side(w, h, job.options.short_side);
    let share = match job.target {
        VideoTarget::Mp4Hevc => HEVC_SHARE,
        VideoTarget::Mp4Av1 => AV1_SHARE,
        _ => 1.0,
    };
    video_bitrate_share(w, h, probe.fps.unwrap_or(30.0), job.options.quality, share)
}

/// The command line of ffmpeg (without the program's name) for the job. `encoder` makes the picture of an MP4; the other targets need
/// none.
pub fn args(job: &VideoJob, probe: &Probe, encoder: Option<&Encoder>) -> Result<Vec<OsString>> {
    let o = &job.options;
    let mut a: Vec<OsString> = Vec::new();
    let mut put = |items: &[&str]| a.extend(items.iter().map(OsString::from));
    put(&["-nostdin", "-hide_banner", "-loglevel", "error", "-nostats", "-progress", "pipe:1", "-y"]);
    let seek = (job.target.is_frame()).then(|| format!("{:.3}", frame_time(o, probe.duration)));
    if let Some(at) = &seek {
        put(&["-ss", at]);
    }
    match encoder {
        // The card reads the video too, when it can (ffmpeg goes on with the processor when not): measured on a GTX 1650 Ti, a 720p
        // HEVC video takes half the time. Not beside a software encoder: that is the last try, with nothing left that can fail.
        Some(Encoder::Card(_) | Encoder::Vaapi(..)) => put(&["-hwaccel", "auto"]),
        Some(Encoder::Software(_)) | None => {}
    }
    a.push("-i".into());
    a.push(job.source.clone().into_os_string());
    if let Some(Encoder::Vaapi(_, card)) = encoder {
        a.push("-vaapi_device".into());
        a.push(card.clone().into_os_string());
    }
    let mut put = |items: &[&str]| a.extend(items.iter().map(OsString::from));
    match job.target {
        VideoTarget::Mp4H264 | VideoTarget::Mp4Hevc | VideoTarget::Mp4Av1 => {
            let Some(encoder) = encoder else { bail!("no encoder for {}", job.target.label()) };
            let filter = mp4_filter(o.short_side);
            let bits = card_bitrate(job, probe).to_string();
            put(&["-map", "0:v:0", "-map", "0:a:0?", "-sn", "-dn"]);
            match encoder {
                Encoder::Card(name) => {
                    put(&["-vf", &filter, "-pix_fmt", "nv12", "-c:v", name, "-b:v", &bits]);
                    // (without it Windows' door gives its software encoder, and ours is the better one)
                    if name.ends_with("_mf") {
                        put(&["-hw_encoding", "1"]);
                    }
                }
                Encoder::Vaapi(name, _) => put(&["-vf", &format!("{filter},format=nv12,hwupload"), "-c:v", name, "-b:v", &bits]),
                Encoder::Software(name) => {
                    let preset = match *name {
                        "libsvtav1" => "8",
                        _ => "veryfast",
                    };
                    put(&["-vf", &filter, "-c:v", name, "-preset", preset, "-crf", crf(name, o.quality), "-pix_fmt", "yuv420p"]);
                }
            }
            // (the name Apple's players know HEVC in an MP4 by; ffmpeg writes the other one)
            if job.target == VideoTarget::Mp4Hevc {
                put(&["-tag:v", "hvc1"]);
            }
            let audio = format!("{}k", aac_kbps(o.quality));
            put(&["-c:a", "aac", "-b:a", &audio, "-movflags", "+faststart", "-f", "mp4"]);
        }
        VideoTarget::M4a => {
            let audio = format!("{}k", aac_kbps(o.quality));
            put(&["-vn", "-sn", "-dn", "-c:a", "aac", "-b:a", &audio, "-f", "ipod"]);
        }
        VideoTarget::Mp3 => {
            let audio = format!("{}k", mp3_kbps(o.quality));
            put(&["-vn", "-sn", "-dn", "-c:a", "libmp3lame", "-b:a", &audio, "-f", "mp3"]);
        }
        VideoTarget::Wav => put(&["-vn", "-sn", "-dn", "-c:a", "pcm_s16le", "-f", "wav"]),
        VideoTarget::Gif => {
            let fps = gif_fps(o.fps, probe.duration.unwrap_or(0.0));
            let filter = gif_filter(fps, o.gif_side);
            put(&["-an", "-sn", "-dn", "-vf", &filter, "-loop", "0", "-f", "gif"]);
        }
        VideoTarget::FramePng => put(&["-an", "-sn", "-dn", "-vf", SQUARE, "-frames:v", "1", "-update", "1", "-c:v", "png", "-f", "image2"]),
        VideoTarget::FrameJpeg => {
            let q = jpeg_q(o.quality).to_string();
            put(&["-an", "-sn", "-dn", "-vf", SQUARE, "-frames:v", "1", "-update", "1", "-c:v", "mjpeg", "-q:v", &q, "-f", "image2"]);
        }
    }
    a.push(job.dest.clone().into_os_string());
    Ok(a)
}

/// The seconds of a `-progress` line (`out_time_us=1500000`), if it is one. `N/A` (nothing written yet) is none.
fn parse_progress(line: &str) -> Option<f64> {
    let us: i64 = line.strip_prefix("out_time_us=")?.trim().parse().ok()?;
    (us >= 0).then_some(us as f64 / 1e6)
}

/// Whether the line ends one of ffmpeg's blocks of `-progress` lines (`progress=continue`, or `progress=end` at the very end).
fn is_block_end(line: &str) -> bool {
    line.starts_with("progress=")
}

/// Reads `ffprobe`'s `name=value` lines.
fn parse_probe(text: &str) -> Probe {
    let mut p = Probe::default();
    let (mut w, mut h) = (0u32, 0u32);
    for (name, value) in text.lines().filter_map(|l| l.trim().split_once('=')) {
        match name {
            "width" => w = value.parse().unwrap_or(0),
            "height" => h = value.parse().unwrap_or(0),
            "avg_frame_rate" => {
                p.fps = value.split_once('/').and_then(|(n, d)| Some(n.parse::<f64>().ok()? / d.parse::<f64>().ok()?)).filter(|f| f.is_finite() && *f > 0.0);
            }
            "duration" => p.duration = value.parse::<f64>().ok().filter(|d| d.is_finite() && *d > 0.0),
            _ => {}
        }
    }
    p.size = (w > 0 && h > 0).then_some((w, h));
    p
}

/// What `ffprobe` says about the video; nothing when it is not there or cannot tell.
fn probe(tools: &Tools, source: &Path, prepare: &dyn Fn(&mut Command)) -> Probe {
    let mut cmd = Command::new(&tools.ffprobe);
    cmd.args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height,avg_frame_rate:format=duration", "-of", "default=noprint_wrappers=1"])
        .arg(source)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    prepare(&mut cmd);
    cmd.output().map(|out| parse_probe(&String::from_utf8_lossy(&out.stdout))).unwrap_or_default()
}

/// Converts the job's video into the job's (already made, empty) new file. `encoders` are tried in turn (see [`encoders`]);
/// `prepare` sets what the system wants of a program that is started; `progress` is told how far the work is (0 to 1), and `false`
/// from it stops the work ([`Stopped`]).
pub fn run(job: &VideoJob, tools: &Tools, encoders: &[Encoder], prepare: &dyn Fn(&mut Command), progress: &mut dyn FnMut(f64) -> bool) -> Result<()> {
    ensure!(job.source != job.dest, "a video cannot be converted onto itself");
    let probe = probe(tools, &job.source, prepare);
    if !job.target.is_frame() {
        return run_encoders(job, tools, &probe, encoders, prepare, progress);
    }
    let mut job = job.clone();
    // A container's length can be longer than its pictures' (a longer sound), and a seek past the last picture writes nothing: for
    // a still picture the time is halved and tried again, down to the first picture.
    let mut tries = 0;
    loop {
        match run_once(&job, tools, &probe, None, prepare, progress) {
            Err(e) if tries < 8 && e.downcast_ref::<Stopped>().is_none() => {
                tries += 1;
                let at = frame_time(&job.options, probe.duration);
                job.options.at_secs = if at < 0.05 { 0.0 } else { at / 2.0 };
                if tries > 1 && at == 0.0 {
                    return Err(e);
                }
            }
            other => return other,
        }
    }
}

fn run_encoders(job: &VideoJob, tools: &Tools, probe: &Probe, encoders: &[Encoder], prepare: &dyn Fn(&mut Command), progress: &mut dyn FnMut(f64) -> bool) -> Result<()> {
    if !matches!(job.target, VideoTarget::Mp4H264 | VideoTarget::Mp4Hevc | VideoTarget::Mp4Av1) {
        return run_once(job, tools, probe, None, prepare, progress);
    }
    // (a card that gives up in the middle starts the next encoder from the beginning: the bar waits instead of going back)
    let mut most = 0.0f64;
    let mut last = None;
    let mut only_software = false;
    for encoder in encoders {
        if only_software && !matches!(encoder, Encoder::Software(_)) {
            continue;
        }
        let result = run_once(job, tools, probe, Some(encoder), prepare, &mut |done| {
            most = most.max(done);
            progress(most)
        });
        match result {
            Err(e) if e.downcast_ref::<Stopped>().is_none() => {
                // (it had begun, so the card is there and something in this video is too much for it: no other card is asked. The
                // file tells, not the progress: the sound is ahead of the picture, and has moved it before a missing card is noticed.)
                only_software |= std::fs::metadata(&job.dest).is_ok_and(|m| m.len() > 0);
                last = Some(e);
            }
            other => return other,
        }
    }
    // (the software one's words: that a card is not there is no reason)
    Err(last.unwrap_or_else(|| anyhow::anyhow!("no encoder for {}", job.target.label())))
}

/// Why ffmpeg failed: its last words, but for the ones that only say that there is no file.
fn reason(text: &str) -> &str {
    text.lines().rev().map(str::trim).find(|l| !l.is_empty() && !l.contains("Nothing was written into output file")).unwrap_or("ffmpeg stopped without saying why")
}

/// One run of ffmpeg.
pub fn run_once(job: &VideoJob, tools: &Tools, probe: &Probe, encoder: Option<&Encoder>, prepare: &dyn Fn(&mut Command), progress: &mut dyn FnMut(f64) -> bool) -> Result<()> {
    let mut cmd = Command::new(&tools.ffmpeg);
    cmd.args(args(job, probe, encoder)?).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    prepare(&mut cmd);
    let mut child = cmd.spawn().context("ffmpeg could not be started")?;
    let stdout = child.stdout.take().context("no pipe to ffmpeg")?;
    let mut stderr = child.stderr.take().context("no pipe to ffmpeg")?;
    // (read to its end all the time: a full pipe would stop ffmpeg)
    let errors = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = (&mut stderr).take(64 * 1024).read_to_end(&mut text);
        let _ = std::io::copy(&mut stderr, &mut std::io::sink());
        String::from_utf8_lossy(&text).into_owned()
    });
    let mut stopped = false;
    // How far the work is, as far as ffmpeg has said (never back). ffmpeg ends a block of lines with `progress=continue` about twice
    // a second for as long as it works, also when it has no time to tell yet (a GIF's palette is made from the whole video before
    // the first picture comes out) or the video has no length. Each block is passed on as a sign of life: the file manager ends a
    // helper that says nothing for a few minutes, and a long conversion must not be taken for a hung one.
    let mut done = 0.0f64;
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        if let (Some(secs), Some(total)) = (parse_progress(&line), probe.duration) {
            done = done.max((secs / total).clamp(0.0, 1.0));
        }
        if is_block_end(&line) && !progress(done) {
            stopped = true;
            break;
        }
    }
    if stopped {
        let _ = child.kill();
        let _ = child.wait();
        let _ = errors.join();
        return Err(Stopped.into());
    }
    let status = child.wait()?;
    let text = errors.join().unwrap_or_default();
    if !status.success() {
        bail!("{}", reason(&text));
    }
    ensure!(std::fs::metadata(&job.dest).is_ok_and(|m| m.len() > 0), "ffmpeg made an empty file");
    if !progress(1.0) {
        return Err(Stopped.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(target: VideoTarget, options: VideoOptions) -> VideoJob {
        VideoJob { source: PathBuf::from("/tmp/in.mkv"), dest: PathBuf::from("/tmp/out.x"), target, options }
    }

    fn line(target: VideoTarget, options: VideoOptions, duration: Option<f64>, encoder: Option<Encoder>) -> Vec<String> {
        let probe = Probe { duration, size: Some((1920, 1080)), fps: Some(30.0) };
        args(&job(target, options), &probe, encoder.as_ref()).unwrap().iter().map(|a| a.to_string_lossy().into_owned()).collect()
    }

    fn has(args: &[String], pair: [&str; 2]) -> bool {
        args.windows(2).any(|w| w[0] == pair[0] && w[1] == pair[1])
    }

    #[test]
    fn the_command_line_of_each_target() {
        let plain = VideoOptions::default();
        let o = VideoOptions { short_side: Some(720), quality: VideoQuality::High, ..plain };
        let mp4 = line(VideoTarget::Mp4H264, o, Some(10.0), Some(Encoder::Software("libx264")));
        assert!(has(&mp4, ["-c:v", "libx264"]) && has(&mp4, ["-crf", "18"]) && has(&mp4, ["-b:a", "192k"]));
        assert!(mp4.iter().any(|a| a.contains("min(ih,720)")), "the short side is limited");
        assert_eq!(mp4.last().unwrap(), "/tmp/out.x", "the new file comes last");
        assert!(mp4.contains(&"-y".to_string()) && has(&mp4, ["-i", "/tmp/in.mkv"]));

        let m4a = line(VideoTarget::M4a, plain, None, None);
        assert!(m4a.contains(&"-vn".to_string()) && has(&m4a, ["-f", "ipod"]) && has(&m4a, ["-b:a", "128k"]));
        assert!(has(&line(VideoTarget::Wav, plain, None, None), ["-c:a", "pcm_s16le"]));
        let gif = line(VideoTarget::Gif, plain, Some(10.0), None);
        assert!(gif.iter().any(|a| a.starts_with("fps=10.000,") && a.contains("palettegen")) && has(&gif, ["-loop", "0"]));
    }

    #[test]
    fn the_graphics_card_is_asked_first_and_the_processor_last() {
        let names = |v: Vec<Encoder>| -> Vec<&'static str> {
            v.into_iter().map(|e| match e { Encoder::Card(n) | Encoder::Vaapi(n, _) | Encoder::Software(n) => n }).collect()
        };
        assert_eq!(names(encoders(VideoTarget::Mp4Hevc, None)), ["hevc_nvenc", "hevc_amf", "hevc_qsv", "hevc_mf", "libx265"]);
        let cards = [PathBuf::from("/dev/dri/renderD128"), PathBuf::from("/dev/dri/renderD129")];
        assert_eq!(names(encoders(VideoTarget::Mp4H264, Some(&cards))), ["h264_nvenc", "h264_vaapi", "h264_vaapi", "h264_qsv", "libx264"]);
        assert_eq!(names(encoders(VideoTarget::Mp4H264, Some(&[]))), ["h264_nvenc", "h264_qsv", "libx264"]);
        assert!(encoders(VideoTarget::Gif, None).is_empty());
    }

    #[test]
    fn a_card_gets_a_bitrate_and_the_pictures_it_takes() {
        let plain = VideoOptions::default();
        let nv = line(VideoTarget::Mp4Hevc, plain, None, Some(Encoder::Card("hevc_nvenc")));
        let bits = video_bitrate_share(1920, 1080, 30.0, VideoQuality::Medium, HEVC_SHARE).to_string();
        assert!(has(&nv, ["-b:v", &bits]) && has(&nv, ["-pix_fmt", "nv12"]) && has(&nv, ["-tag:v", "hvc1"]));
        let hw = nv.iter().position(|a| a == "-hwaccel").unwrap();
        assert!(hw < nv.iter().position(|a| a == "-i").unwrap(), "an option of the input");
        assert!(has(&line(VideoTarget::Mp4H264, plain, None, Some(Encoder::Card("h264_mf"))), ["-hw_encoding", "1"]));
        let va = line(VideoTarget::Mp4H264, plain, None, Some(Encoder::Vaapi("h264_vaapi", "/dev/dri/renderD129".into())));
        assert!(has(&va, ["-vaapi_device", "/dev/dri/renderD129"]) && va.iter().any(|a| a.ends_with("format=nv12,hwupload")));
        assert!(!line(VideoTarget::Mp4H264, plain, None, Some(Encoder::Software("libx264"))).contains(&"-hwaccel".to_string()));
    }

    #[test]
    fn a_long_video_gets_a_gif_with_fewer_pictures_a_second() {
        let gif = line(VideoTarget::Gif, VideoOptions { fps: 20, ..VideoOptions::default() }, Some(300.0), None);
        assert!(gif.iter().any(|a| a.starts_with("fps=2.000,")), "600 pictures at most: {gif:?}");
    }

    #[test]
    fn a_still_picture_is_taken_where_asked_and_never_past_the_end() {
        let at = |secs: f64, d: Option<f64>| frame_time(&VideoOptions { at_secs: secs, ..VideoOptions::default() }, d);
        assert_eq!(at(3.0, Some(10.0)), 3.0);
        assert!((at(99.0, Some(10.0)) - 9.9).abs() < 1e-9);
        assert_eq!(at(99.0, None), 99.0);
        assert_eq!(at(5.0, Some(0.05)), 0.0);
        let png = line(VideoTarget::FramePng, VideoOptions { at_secs: 2.5, ..VideoOptions::default() }, Some(10.0), None);
        assert!(has(&png, ["-ss", "2.500"]) && has(&png, ["-frames:v", "1"]));
        let ss = png.iter().position(|a| a == "-ss").unwrap();
        let i = png.iter().position(|a| a == "-i").unwrap();
        assert!(ss < i, "the seek comes before the input, which makes it fast");
        assert!(jpeg_q(VideoQuality::High) < jpeg_q(VideoQuality::Low));
    }

    #[test]
    fn the_progress_lines_of_ffmpeg() {
        assert_eq!(parse_progress("out_time_us=1500000"), Some(1.5));
        assert_eq!(parse_progress("out_time_us=N/A"), None);
        assert_eq!(parse_progress("out_time_us=-9223372036854775807"), None);
        assert_eq!(parse_progress("out_time=00:00:01.500000"), None);
        assert_eq!(parse_progress("progress=end"), None);
        assert!(is_block_end("progress=continue") && is_block_end("progress=end"));
        assert!(!is_block_end("out_time_us=1") && !is_block_end("frame=3"));
    }

    #[test]
    fn the_reason_of_a_failure_is_the_one_that_says_something() {
        let text = "[AMF @ 0] DLL amfrt64.dll failed to open\r\n[out#0/mp4 @ 0] Nothing was written into output file, because at least one of its streams received no packets.\r\n\r\n";
        assert_eq!(reason(text), "[AMF @ 0] DLL amfrt64.dll failed to open");
        assert_eq!(reason(""), "ffmpeg stopped without saying why");
    }

    #[test]
    fn what_ffprobe_says() {
        let p = parse_probe("width=1280\r\nheight=720\r\navg_frame_rate=30000/1001\r\nduration=9.535000\r\n");
        assert_eq!((p.size, p.duration), (Some((1280, 720)), Some(9.535)));
        assert!((p.fps.unwrap() - 29.97).abs() < 0.01);
        assert_eq!(parse_probe("avg_frame_rate=0/0\nduration=N/A"), Probe::default());
    }
}
