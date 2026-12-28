//! Video conversion on Linux, done by the `ffmpeg` program (the Windows build uses Media Foundation, see `rf_win::convert_video`).
//!
//! It takes the same [`VideoJob`] the Windows work takes (so the file manager's side, the menu, the options dialog and the helper
//! process's protocol stay as they are) and gives the same two things back: how far the work is, and a note or an error. No library
//! is linked and no dependency is added: `ffmpeg` and `ffprobe` are started as programs, and a PC without them gets a plain
//! "install ffmpeg" error instead of a button that does nothing. The command lines are `rf_convert::ffmpeg_video`'s, which the
//! Windows build falls back to as well.
//!
//! WHICH ENCODER MAKES AN MP4, IN ORDER (the names are in `rf_convert::ffmpeg_video`):
//!
//! 1. NVIDIA (NVENC)
//! 2. AMD and Intel (VAAPI), each graphics card of `/dev/dri` in turn
//! 3. Intel (Quick Sync)
//! 4. the processor (x264)
//!
//! The new file is made (empty) by the caller; ffmpeg overwrites that one file (`-y`) and nothing else. The ffmpeg process asks the
//! kernel to be killed when its parent ends (`PR_SET_PDEATHSIG`): the file manager ends the helper process to cancel, and the
//! encoder must not go on writing after that.

use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Result, ensure};
use rf_convert::ffmpeg_video::{self, Tools};
use rf_convert::{VideoJob, VideoTarget};

pub use rf_convert::ffmpeg_video::Stopped;

/// What the work tells its caller (the same as the Windows work's).
pub trait Reporter {
    /// How far the work is (0 to 1). `false` asks the work to stop.
    fn progress(&mut self, done: f64) -> bool;
    /// Something that did not stop the work but the user should know.
    fn note(&mut self, _what: &str) {}
}

/// What a PC without ffmpeg is told.
const NO_FFMPEG: &str = "ffmpeg is not installed. Install it (for example `sudo pacman -S ffmpeg` or `sudo apt install ffmpeg`) and try again";

/// Whether the programs the conversion needs are there.
pub fn available() -> bool {
    crate::on_path("ffmpeg")
}

fn tools() -> Tools {
    Tools { ffmpeg: "ffmpeg".into(), ffprobe: "ffprobe".into() }
}

/// The PC's graphics cards as the kernel names them for work without a screen, in order.
fn cards() -> Vec<PathBuf> {
    let mut cards: Vec<PathBuf> = std::fs::read_dir("/dev/dri")
        .map(|d| d.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("renderD")).map(|e| e.path()).collect())
        .unwrap_or_default();
    cards.sort();
    cards
}

fn prepare(cmd: &mut Command) {
    // SAFETY: only async-signal-safe calls (prctl, nice) run between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            // ends with the process that started it (a cancel ends the helper with a kill), and gives way to the rest
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            libc::nice(5);
            Ok(())
        });
    }
}

/// Converts the job's video into the job's (already made, empty) new file.
pub fn run(job: &VideoJob, rep: &mut dyn Reporter) -> Result<()> {
    ensure!(available(), "{NO_FFMPEG}");
    ensure!(!matches!(job.target, VideoTarget::Mp4Hevc | VideoTarget::Mp4Av1), "{} is not offered on Linux yet", job.target.label());
    ffmpeg_video::run(job, &tools(), &ffmpeg_video::encoders(job.target, Some(&cards())), &prepare, &mut |done| rep.progress(done))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rf_convert::VideoOptions;
    use std::path::Path;

    // ---- with the real ffmpeg (skipped on a PC that has none) ----

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("rf-ffmpeg-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn have_tools() -> bool {
        available() && crate::on_path("ffprobe")
    }

    fn has_encoder(name: &str) -> bool {
        Command::new("ffmpeg").args(["-hide_banner", "-encoders"]).output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(name))
    }

    /// A 2 second 320x240 test video with a sound.
    fn sample(dir: &Path) -> PathBuf {
        let path = dir.join("sample.mkv");
        let ok = Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc=size=320x240:rate=10:duration=2", "-f", "lavfi", "-i", "sine=duration=2"])
            .args(["-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest", "-y"])
            .arg(&path)
            .status()
            .is_ok_and(|s| s.success());
        assert!(ok, "the sample video could not be made");
        path
    }

    struct Watch {
        seen: Vec<f64>,
        stop_at: Option<f64>,
    }

    impl Reporter for Watch {
        fn progress(&mut self, done: f64) -> bool {
            self.seen.push(done);
            self.stop_at.is_none_or(|s| done < s)
        }
    }

    fn convert(dir: &Path, source: &Path, target: VideoTarget, options: VideoOptions) -> (Result<()>, PathBuf, Watch) {
        let dest = rf_convert::video::reserve_new(dir, &rf_convert::target_name(source, target.ext())).unwrap();
        let mut watch = Watch { seen: Vec::new(), stop_at: None };
        let r = run(&VideoJob { source: source.to_path_buf(), dest: dest.clone(), target, options }, &mut watch);
        (r, dest, watch)
    }

    fn probe(file: &Path, entries: &str) -> String {
        let out = Command::new("ffprobe").args(["-v", "error", "-show_entries", entries, "-of", "default=noprint_wrappers=1:nokey=1"]).arg(file).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().replace('\n', " ")
    }

    #[test]
    fn a_video_becomes_an_mp4_of_the_size_asked() {
        if !have_tools() {
            return;
        }
        let s = Scratch::new("mp4");
        let src = sample(&s.0);
        let (r, dest, watch) = convert(&s.0, &src, VideoTarget::Mp4H264, VideoOptions { short_side: Some(120), ..VideoOptions::default() });
        r.unwrap();
        assert_eq!(probe(&dest, "stream=codec_name,width,height"), "h264 160 120 aac");
        assert_eq!(watch.seen.last(), Some(&1.0));
        assert!(watch.seen.windows(2).all(|w| w[0] <= w[1]), "the progress only grows: {:?}", watch.seen);
        // a smaller limit than the video's own side leaves it as it is
        let (r, dest, _) = convert(&s.0, &src, VideoTarget::Mp4H264, VideoOptions { short_side: Some(1080), ..VideoOptions::default() });
        r.unwrap();
        assert!(probe(&dest, "stream=width,height").starts_with("320 240"));
    }

    #[test]
    fn the_sound_alone_and_the_animation_and_the_pictures() {
        if !have_tools() {
            return;
        }
        let s = Scratch::new("others");
        let src = sample(&s.0);
        let (r, wav, _) = convert(&s.0, &src, VideoTarget::Wav, VideoOptions::default());
        r.unwrap();
        assert_eq!(probe(&wav, "stream=codec_name"), "pcm_s16le");
        let (r, m4a, _) = convert(&s.0, &src, VideoTarget::M4a, VideoOptions::default());
        r.unwrap();
        assert_eq!(probe(&m4a, "stream=codec_name"), "aac");
        if has_encoder("libmp3lame") {
            let (r, mp3, _) = convert(&s.0, &src, VideoTarget::Mp3, VideoOptions::default());
            r.unwrap();
            assert_eq!(probe(&mp3, "stream=codec_name"), "mp3");
        }
        let (r, gif, _) = convert(&s.0, &src, VideoTarget::Gif, VideoOptions { gif_side: 160, fps: 5, ..VideoOptions::default() });
        r.unwrap();
        assert_eq!(probe(&gif, "stream=codec_name,width,height"), "gif 160 120");
        let (r, png, _) = convert(&s.0, &src, VideoTarget::FramePng, VideoOptions { at_secs: 1.0, ..VideoOptions::default() });
        r.unwrap();
        assert_eq!(probe(&png, "stream=codec_name,width,height"), "png 320 240");
        // a time past the end gives the last picture
        let (r, jpg, _) = convert(&s.0, &src, VideoTarget::FrameJpeg, VideoOptions { at_secs: 60.0, ..VideoOptions::default() });
        r.unwrap();
        assert_eq!(probe(&jpg, "stream=codec_name,width,height"), "mjpeg 320 240");
    }

    /// A DVD's widescreen video is stored as 720x576 and shown 1024 wide: its GIF and its pictures came out squeezed.
    #[test]
    fn a_widescreen_dvd_gives_pictures_of_the_shape_it_is_shown_in() {
        if !have_tools() {
            return;
        }
        let s = Scratch::new("dvd");
        let src = s.0.join("dvd.mpg");
        let ok = Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc=size=720x576:rate=25:duration=1", "-vf", "setsar=64/45", "-c:v", "mpeg2video", "-y"])
            .arg(&src)
            .status()
            .is_ok_and(|s| s.success());
        assert!(ok);
        for (target, size) in [(VideoTarget::FramePng, "1024 576"), (VideoTarget::FrameJpeg, "1024 576"), (VideoTarget::Gif, "512 288")] {
            let (r, made, _) = convert(&s.0, &src, target, VideoOptions { gif_side: 512, ..VideoOptions::default() });
            r.unwrap();
            assert_eq!(probe(&made, "stream=width,height"), size, "{}", made.display());
        }
    }

    #[test]
    fn a_picture_past_the_last_one_gives_the_last_one_even_when_the_sound_is_longer() {
        if !have_tools() {
            return;
        }
        let s = Scratch::new("longsound");
        let src = s.0.join("long.mkv");
        let ok = Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc=size=320x240:rate=10:duration=2", "-f", "lavfi", "-i", "sine=duration=6"])
            .args(["-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-y"])
            .arg(&src)
            .status()
            .is_ok_and(|s| s.success());
        assert!(ok);
        let (r, jpg, _) = convert(&s.0, &src, VideoTarget::FrameJpeg, VideoOptions { at_secs: 5.0, ..VideoOptions::default() });
        r.unwrap();
        assert_eq!(probe(&jpg, "stream=codec_name,width,height"), "mjpeg 320 240");
    }

    /// A video whose length is not known still tells that it lives, and a GIF (whose palette needs the whole video first) too.
    #[test]
    fn the_work_tells_that_it_lives_also_when_it_cannot_tell_how_far_it_is() {
        if !have_tools() {
            return;
        }
        let s = Scratch::new("alive");
        let src = sample(&s.0);
        let dest = rf_convert::video::reserve_new(&s.0, "alive.gif").unwrap();
        let job = VideoJob { source: src, dest, target: VideoTarget::Gif, options: VideoOptions::default() };
        let mut watch = Watch { seen: Vec::new(), stop_at: None };
        // (the length is said to be unknown)
        ffmpeg_video::run_once(&job, &tools(), &ffmpeg_video::Probe::default(), None, &prepare, &mut |done| watch.progress(done)).unwrap();
        assert!(watch.seen.len() >= 2, "a sign of life besides the end: {:?}", watch.seen);
        assert!(watch.seen.windows(2).all(|w| w[0] <= w[1]));
    }

    #[test]
    fn a_stop_ends_the_work_and_a_broken_file_says_so() {
        if !have_tools() {
            return;
        }
        let s = Scratch::new("stop");
        let src = sample(&s.0);
        let dest = rf_convert::video::reserve_new(&s.0, "stopped.mp4").unwrap();
        let mut watch = Watch { seen: Vec::new(), stop_at: Some(0.0) };
        let err = run(&VideoJob { source: src.clone(), dest, target: VideoTarget::Mp4H264, options: VideoOptions::default() }, &mut watch).unwrap_err();
        assert!(err.downcast_ref::<Stopped>().is_some(), "{err:#}");

        let bad = s.0.join("bad.mkv");
        std::fs::write(&bad, b"this is not a video").unwrap();
        let (r, _, _) = convert(&s.0, &bad, VideoTarget::Mp4H264, VideoOptions::default());
        let why = format!("{:#}", r.unwrap_err());
        assert!(!why.is_empty() && !why.contains("Stopped"), "{why}");
    }
}
