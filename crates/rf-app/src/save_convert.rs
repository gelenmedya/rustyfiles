//! "Convert to …" file types in a Save dialog: a file saved from an app in one format, written in another.
//!
//! A browser's "Save image as" offers the picture's own type only ("WEBP File", "All Files"), and the app writes the bytes it has, so
//! choosing a .jpg name still gave a WebP file inside; "Save page as" gives HTML only, a video or a song its own format. The Save
//! dialog now lists, under the app's own types, what the right-click menu's Convert offers for a file of the app's type: other
//! pictures (and a PDF) for a picture, Markdown, text, PDF and DOCX for a page, other audio formats for a song, and so on. Nothing
//! that makes no sense: a text file never becomes a JPEG. Choosing one, the app is handed the name chosen ("photo.jpg") and writes
//! its own format there; a windowless rustyfiles waits for it to finish, then puts the chosen format under that same name, with the
//! converter of `rustyfiles convert` (`convert_cli`). The app keeps a name that exists: a browser's download list opens the
//! converted file, not one that was removed. A process of its own: a rustyfiles started only for the dialog quits with the dialog's
//! window, and the app writes after it.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Context;
use rustyfiles_dialog::proto::{Filter, Mode, Request, first_ext};

use crate::t;

/// `rustyfiles --convert-saved <file wanted> <extension of what the app writes> <the converter's word for the target> <the file
/// there before the app writes: size:nanoseconds, or -> [options of rustyfiles convert, such as --at 5]`.
pub const ARG: &str = "--convert-saved";

/// How long the app may take to write its file (a big video over a slow line). After that the job gives up and leaves nothing.
const WAIT_FOR_APP: Duration = Duration::from_secs(30 * 60);

/// One "Convert to …" type: its line in the type list, and the word `rustyfiles convert --to` knows the target by (two video
/// targets share the extension mp4, so the extension alone does not say which).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ConvertType {
    pub filter: Filter,
    pub word: String,
    /// A picture taken from a video: the dialog asks where in it and how big first, as Shift+click on the menu's row does.
    pub asks: Option<rf_convert::VideoTarget>,
}

/// The extension (lower case, no dot) of the type the app chose for its file: what it will write, whatever the name says.
pub(crate) fn app_ext(req: &Request) -> Option<String> {
    req.filters.get(req.filter_index.saturating_sub(1) as usize).and_then(|f| first_ext(&f.spec)).map(|e| e.to_ascii_lowercase())
}

/// What a file with the extension `from` can become, as the right-click menu's Convert offers it (`ctx_menu::convert_rows`, the
/// same families in the same order): the format's name, the new file's extension and the converter's word. Only one family, the
/// first that takes the file; archives and a PDF's pages (many files from one) are left out. The lists are the converter's own, so a
/// format it gains shows up here too.
fn targets_of(from: &str, encoders: rf_convert::Encoders) -> Vec<(String, &'static str, &'static str)> {
    let one = [from];
    let pictures = rf_convert::picture_targets(one);
    if !pictures.is_empty() {
        let mut all: Vec<_> = pictures.into_iter().map(|f| (f.label().to_string(), f.ext(), f.ext())).collect();
        // (a picture can be a PDF too, as in the menu)
        all.push((rf_convert::DocFormat::Pdf.label().to_string(), "pdf", "pdf"));
        return all;
    }
    // text files into one another, and documents (Markdown, HTML, text into PDF and DOCX; DOCX, EPUB and ODT into text)
    let text = rf_convert::text_targets(one);
    let docs = rf_convert::document_targets(one);
    if !text.is_empty() || !docs.is_empty() {
        let mut all: Vec<_> = text.iter().map(|f| (f.label().to_string(), f.ext(), f.ext())).collect();
        // (what the text rows already offer is not offered twice)
        all.extend(
            docs.into_iter()
                .filter(|f| text.is_empty() || matches!(f, rf_convert::DocFormat::Pdf | rf_convert::DocFormat::Docx))
                .map(|f| (f.label().to_string(), f.ext(), f.ext())),
        );
        return all;
    }
    let tables = rf_convert::table_targets(one);
    if !tables.is_empty() {
        return tables.into_iter().map(|f| (f.label().to_string(), f.ext(), f.ext())).collect();
    }
    let audio = rf_convert::audio_targets(one);
    if !audio.is_empty() {
        return audio.into_iter().map(|f| (f.label().to_string(), f.ext(), f.ext())).collect();
    }
    if rf_convert::is_video(from) {
        return rf_convert::video_targets(one, encoders)
            .into_iter()
            .map(|t| (crate::convert_video::label(t), t.ext(), t.key()))
            .collect();
    }
    Vec::new()
}

/// The "Convert to …" types to list after the app's own, for a Save dialog whose chosen type is a file the converter takes. A
/// format the app already offers is left out (the app writes that one itself), and so is a target `rustyfiles convert` has no word
/// for. `encoders`: the PC's HEVC and AV1 encoders (`needs_encoders`). Pure but for the interface text.
pub(crate) fn convert_types(req: &Request, encoders: rf_convert::Encoders) -> Vec<ConvertType> {
    if req.mode != Mode::Save {
        return Vec::new();
    }
    let Some(from) = app_ext(req) else { return Vec::new() };
    let offered = |ext: &str| req.filters.iter().flat_map(|f| f.spec.split(';')).filter_map(|p| p.trim().strip_prefix("*.")).any(|e| e.eq_ignore_ascii_case(ext));
    let known = |word: &str| crate::convert_cli::parse(&[format!("x.{from}"), "--to".into(), word.into()]).is_ok();
    targets_of(&from, encoders)
        .into_iter()
        // (an MP4 written again as HEVC or AV1 is a conversion, a smaller file, under the same extension; any other target the app
        // already writes is left to it)
        .filter(|(_, ext, word)| (*ext != from && !offered(ext) || matches!(*word, "hevc" | "av1")) && known(word))
        .map(|(label, ext, word)| ConvertType {
            filter: Filter { name: t!("{} biçimine dönüştür").replace("{}", &label), spec: format!("*.{ext}") },
            word: word.to_string(),
            asks: if rf_convert::is_video(&from) { rf_convert::VideoTarget::of_key(word).filter(|t| t.is_frame()) } else { None },
        })
        .collect()
}

/// Whether the type list needs to know the PC's video encoders (MP4 as HEVC or AV1): the app saves a video. A rustyfiles started for
/// the dialog has not asked the system yet (`encoders_cached` answers "none" until it has), so the picker asks before the window is
/// built, off the interface thread, and only then (a few tens of milliseconds, the first time).
pub(crate) fn needs_encoders(req: &Request) -> bool {
    req.mode == Mode::Save && app_ext(req).is_some_and(|e| rf_convert::is_video(&e))
}

/// Whether saving as `wanted` with the "Convert to …" type `to` asks for the conversion: the name ends in that type's extension. A
/// name typed with another extension goes to the app as it is.
pub(crate) fn converts(wanted: &Path, to: &ConvertType) -> bool {
    first_ext(&to.filter.spec).is_some_and(|ext| rf_convert::ext_of(wanted) == ext)
}

/// A free name for `name` in `dir`: itself, or with a number before the extension when that is taken.
fn free_name(dir: &Path, name: &str) -> PathBuf {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (name, String::new()),
    };
    (1u32..)
        .map(|n| dir.join(if n == 1 { format!("{stem}{ext}") } else { format!("{stem} ({n}){ext}") }))
        .find(|p| !p.exists())
        .expect("some numbered name is free")
}

/// A free name for `wanted` with the app's extension, in the same folder: `photo.webp`, or `photo (2).webp` when that is taken. The
/// app's file goes back to it when it cannot be converted, so it is not left under a name that says another format.
pub(crate) fn app_file(wanted: &Path, from_ext: &str) -> PathBuf {
    let dir = wanted.parent().unwrap_or(Path::new(""));
    let stem = wanted.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    free_name(dir, &format!("{stem}.{from_ext}"))
}

/// Starts the windowless job that turns what the app writes to `wanted` (its own format, `from_ext`) into the target `word`, with the
/// options `extra` of `rustyfiles convert`.
pub(crate) fn start(wanted: &Path, from_ext: &str, word: &str, extra: &[String]) {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use windows::Win32::System::Threading::CREATE_NO_WINDOW;

    let started = std::env::current_exe().and_then(|exe| {
        Command::new(exe)
            .arg(ARG)
            .arg(wanted)
            .arg(from_ext)
            .arg(word)
            .arg(state_arg(written_state(wanted)))
            .args(extra)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW.0)
            .spawn()
    });
    if let Err(e) = started {
        log::warn!("save and convert: could not start the job for {}: {e}", wanted.display());
    }
}

/// The job: 0 when `wanted` was made, 1 when not (the app's file then gets its own extension back, or was never written).
pub fn run(args: &[std::ffi::OsString]) -> i32 {
    let mut kept = None;
    match job(args, &mut kept) {
        Ok(()) => 0,
        Err(e) => {
            log::warn!("save and convert: {e:#}");
            tell_failure(args.first().map(PathBuf::from).as_deref(), kept.as_deref(), &e);
            1
        }
    }
}

/// A conversion that did not happen is said in a notification: the file the app wrote is kept in its own format, and with a target
/// of the same extension (an MP4 as AV1) nothing else would show that it is not what was chosen. Windows shows it only for the
/// installed app (`toast_post`); a build run from the source tree has it in rustyfiles.log only.
fn tell_failure(wanted: Option<&Path>, kept: Option<&Path>, error: &anyhow::Error) {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let title = t!("{} dönüştürülemedi").replace("{}", &wanted.map(name).unwrap_or_default());
    let kept_line = kept.map(|k| t!("Programın kaydettiği biçimde kaldı: {}").replace("{}", &name(k)));
    // (the converter names the file in its work folder, which is gone by now: only what went wrong is said)
    let reason = error.root_cause().to_string();
    let reason = match reason.split_once(": ") {
        Some((path, rest)) if path.contains(".rustyfiles-convert-") => rest.to_string(),
        _ => reason,
    };
    let lines: Vec<&str> = kept_line.as_deref().into_iter().chain([reason.as_str()]).collect();
    let tag = format!("save-convert-{}", std::process::id());
    let toast = rf_win::toast_post::Toast { tag: &tag, title: &title, lines: &lines, launch: "", buttons: &[], stays: false };
    if let Err(e) = rf_win::toast_post::show(crate::installer::APP_ID, &toast, |_| {}) {
        log::info!("save and convert: no notification ({e})");
    }
}

/// The job; `kept` gets the app's file when it is kept unconverted.
fn job(args: &[std::ffi::OsString], kept: &mut Option<PathBuf>) -> anyhow::Result<()> {
    let [wanted, from_ext, word, before, extra @ ..] = args else { anyhow::bail!("started wrongly") };
    let extra: Vec<String> = extra.iter().map(|a| a.to_string_lossy().into_owned()).collect();
    let wanted = PathBuf::from(wanted);
    let from_ext = from_ext.to_str().context("the app's extension is not text")?.to_ascii_lowercase();
    let word = word.to_str().context("the target is not text")?;
    // A file the user said yes to replacing is there before the app writes: it is not what is to be converted. Taken by the dialog
    // before it answered the app, which can write a file it already holds before this process has started.
    let before = before.to_str().and_then(state_of_arg);
    wait_until_written(&wanted, before)?;
    // In a folder of its own while it is converted, under a name of its own format (the converter reads a file by its extension):
    // what the converter writes beside it is then the result, whatever it names it, and nothing in the user's folder is touched.
    let dir = wanted.parent().context("the wanted file has no folder")?;
    let stem = wanted.file_stem().context("the wanted file has no name")?.to_string_lossy().into_owned();
    let work_dir = free_name(dir, &format!(".rustyfiles-convert-{}", std::process::id()));
    std::fs::create_dir(&work_dir).with_context(|| format!("making {}", work_dir.display()))?;
    let work = work_dir.join(format!("{stem}.{from_ext}"));
    if let Err(e) = std::fs::rename(&wanted, &work) {
        let _ = std::fs::remove_dir(&work_dir);
        return Err(e).with_context(|| format!("moving {}", wanted.display()));
    }
    let result = convert_alone(&work, word, &extra).and_then(|mut made| {
        // (one file, as a rule; a workbook of several sheets makes one a sheet: the first gets the name, the others go beside it)
        made.sort();
        let mut made = made.into_iter();
        let first = made.next().context("the converter made nothing")?;
        std::fs::rename(&first, &wanted).with_context(|| format!("naming {} {}", first.display(), wanted.display()))?;
        for other in made {
            let name = other.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let _ = std::fs::rename(&other, free_name(dir, &name));
        }
        Ok(())
    });
    if result.is_err() {
        let back = app_file(&wanted, &from_ext);
        if std::fs::rename(&work, &back).is_ok() {
            *kept = Some(back);
        }
    }
    let _ = std::fs::remove_dir_all(&work_dir);
    result
}

/// `source` converted by `rustyfiles convert --to <word> <extra>` (the same work as the right-click menu's Convert, with its usual
/// options): the files it made beside it.
fn convert_alone(source: &Path, word: &str, extra: &[String]) -> anyhow::Result<Vec<PathBuf>> {
    let folder = source.parent().context("no folder")?;
    let mut args = vec![source.display().to_string(), "--to".into(), word.into()];
    args.extend_from_slice(extra);
    let job = crate::convert_cli::parse(&args).map_err(anyhow::Error::msg)?;
    let lines = crate::convert_cli::convert_all(&job, &[source.to_path_buf()]);
    if let Some((_, why)) = lines.iter().find(|(ok, _)| !ok) {
        anyhow::bail!("{why}");
    }
    let made = std::fs::read_dir(folder)?.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p != source && p.is_file()).collect();
    Ok(made)
}

/// What tells one version of a file from another: its size and when it was last written.
fn written_state(path: &Path) -> Option<(u64, std::time::SystemTime)> {
    std::fs::metadata(path).ok().and_then(|m| Some((m.len(), m.modified().ok()?)))
}

/// `state` as an argument of the job, and back.
fn state_arg(state: Option<(u64, std::time::SystemTime)>) -> String {
    state.and_then(|(len, at)| Some(format!("{len}:{}", at.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos()))).unwrap_or_else(|| "-".into())
}

fn state_of_arg(arg: &str) -> Option<(u64, std::time::SystemTime)> {
    let (len, nanos) = arg.split_once(':')?;
    let nanos: u128 = nanos.parse().ok()?;
    let at = std::time::UNIX_EPOCH + Duration::new((nanos / 1_000_000_000) as u64, (nanos % 1_000_000_000) as u32);
    Some((len.parse().ok()?, at))
}

/// Waits for the app to be done with `path`: it is there, not the file that was there `before`, not empty, the same size twice in a
/// row, and nobody else has it open (a browser renames its finished download to the name, other apps write it in place).
fn wait_until_written(path: &Path, before: Option<(u64, std::time::SystemTime)>) -> anyhow::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;

    let begun = Instant::now();
    let mut last = None;
    while begun.elapsed() < WAIT_FOR_APP {
        std::thread::sleep(Duration::from_millis(500));
        let len = written_state(path).filter(|st| st.0 > 0 && Some(*st) != before).map(|st| st.0);
        if len.is_some() && len == last && std::fs::OpenOptions::new().read(true).share_mode(0).open(path).is_ok() {
            return Ok(());
        }
        last = len;
    }
    anyhow::bail!("{} was not written in time", path.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save(filters: &[(&str, &str)]) -> Request {
        Request {
            mode: Mode::Save,
            file_name: "photo.webp".into(),
            filters: filters.iter().map(|(n, s)| Filter { name: (*n).into(), spec: (*s).into() }).collect(),
            filter_index: 1,
            ..Default::default()
        }
    }

    /// The types on a PC without HEVC or AV1 encoders.
    fn types(req: &Request) -> Vec<ConvertType> {
        convert_types(req, rf_convert::Encoders::default())
    }

    fn specs(types: &[ConvertType]) -> Vec<&str> {
        types.iter().map(|t| t.filter.spec.as_str()).collect()
    }

    #[test]
    fn a_browsers_webp_gets_the_other_picture_formats() {
        let types = types(&save(&[("WEBP File", "*.webp"), ("All Files", "*.*")]));
        let specs = specs(&types);
        assert_eq!(specs.first(), Some(&"*.jpg"));
        assert!(specs.contains(&"*.png") && specs.contains(&"*.avif") && specs.contains(&"*.pdf"));
        assert!(!specs.contains(&"*.webp"), "WebP to WebP is no conversion");
        assert!(!specs.contains(&"*.mp3") && !specs.contains(&"*.md"), "a picture becomes no song or text");
    }

    #[test]
    fn a_format_the_app_offers_is_not_offered_again() {
        let types = types(&save(&[("PNG", "*.png"), ("JPEG", "*.jpeg;*.jpg"), ("All files", "*.*")]));
        let specs = specs(&types);
        assert!(!specs.contains(&"*.png") && !specs.contains(&"*.jpg"));
        assert!(specs.contains(&"*.webp"));
    }

    #[test]
    fn a_saved_page_gets_text_and_documents_but_no_pictures() {
        let types = types(&save(&[("Webpage, HTML only", "*.html;*.htm"), ("All Files", "*.*")]));
        let specs = specs(&types);
        // (the converter turns a page into text, not into Markdown: the right-click menu offers the same)
        assert!(specs.contains(&"*.txt") && specs.contains(&"*.pdf") && specs.contains(&"*.docx"), "{specs:?}");
        assert!(!specs.contains(&"*.jpg") && !specs.contains(&"*.html"), "{specs:?}");
    }

    #[test]
    fn a_song_gets_the_other_audio_formats() {
        let specs_of = |spec: &str| specs(&types(&save(&[("Audio", spec)]))).into_iter().map(str::to_string).collect::<Vec<_>>();
        let wav = specs_of("*.wav");
        assert!(wav.iter().any(|s| s == "*.mp3") && !wav.iter().any(|s| s == "*.wav" || s == "*.jpg"), "{wav:?}");
    }

    #[test]
    fn a_table_gets_the_other_table_formats() {
        let types = types(&save(&[("CSV", "*.csv")]));
        let specs = specs(&types);
        assert!(specs.contains(&"*.xlsx") && !specs.contains(&"*.csv") && !specs.contains(&"*.png"), "{specs:?}");
    }

    #[test]
    fn every_word_is_one_the_converter_knows() {
        for spec in ["*.webp", "*.html", "*.md", "*.csv", "*.wav", "*.docx"] {
            for t in types(&save(&[("x", spec)])) {
                assert!(crate::convert_cli::parse(&["x.y".into(), "--to".into(), t.word.clone()]).is_ok(), "{spec}: {}", t.word);
            }
        }
    }

    #[test]
    fn nothing_for_open_or_for_what_the_converter_does_not_take() {
        assert!(types(&Request { mode: Mode::Open, ..save(&[("WEBP File", "*.webp")]) }).is_empty());
        assert!(types(&save(&[("Program", "*.exe")])).is_empty());
        assert!(types(&save(&[("All Files", "*.*")])).is_empty());
    }

    #[test]
    fn a_pc_with_hevc_and_av1_encoders_gets_them_for_a_video() {
        let words = |encoders| convert_types(&save(&[("MP4", "*.mp4")]), encoders).into_iter().map(|t| t.word).collect::<Vec<_>>();
        let none = words(rf_convert::Encoders::default());
        assert!(!none.iter().any(|w| w == "hevc" || w == "av1") && none.iter().any(|w| w == "mp3"), "{none:?}");
        let both = words(rf_convert::Encoders { hevc: true, av1: true });
        assert!(both.iter().any(|w| w == "hevc") && both.iter().any(|w| w == "av1"), "an MP4 can be made smaller as HEVC or AV1: {both:?}");
        assert!(!both.iter().any(|w| w == "h264"), "an MP4 as H.264 is what the app writes: {both:?}");
        assert!(needs_encoders(&save(&[("MP4", "*.mp4")])) && !needs_encoders(&save(&[("WEBP File", "*.webp")])));
    }

    #[test]
    fn only_a_picture_taken_from_a_video_asks_for_its_options() {
        let video = types(&save(&[("MP4", "*.mp4")]));
        let asks: Vec<_> = video.iter().filter(|t| t.asks.is_some()).map(|t| t.filter.spec.as_str()).collect();
        assert_eq!(asks, ["*.png", "*.jpg"], "{video:?}");
        assert!(types(&save(&[("WEBP File", "*.webp")])).iter().all(|t| t.asks.is_none()), "a picture to a picture asks nothing");
    }

    #[test]
    fn a_name_with_another_extension_goes_to_the_app_as_it_is() {
        let jpeg = ConvertType { filter: Filter { name: "Convert to JPEG".into(), spec: "*.jpg".into() }, word: "jpg".into(), asks: None };
        assert!(converts(Path::new(r"C:\x\photo.jpg"), &jpeg));
        assert!(converts(Path::new(r"C:\x\photo.JPG"), &jpeg));
        assert!(!converts(Path::new(r"C:\x\photo.webp"), &jpeg));
        assert!(!converts(Path::new(r"C:\x\photo"), &jpeg));
    }

    #[test]
    fn a_free_name_gets_a_number_before_the_extension() {
        let dir = std::env::temp_dir().join(format!("rf-save-convert-free-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(free_name(&dir, "a.csv"), dir.join("a.csv"));
        std::fs::write(dir.join("a.csv"), b"x").unwrap();
        assert_eq!(free_name(&dir, "a.csv"), dir.join("a (2).csv"));
        assert_eq!(free_name(&dir, ".rustyfiles-convert-1"), dir.join(".rustyfiles-convert-1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_file_there_before_goes_to_the_job_and_back() {
        let at = std::time::UNIX_EPOCH + Duration::new(1_766_000_000, 123_456_700);
        assert_eq!(state_of_arg(&state_arg(Some((4096, at)))), Some((4096, at)));
        assert_eq!(state_of_arg(&state_arg(None)), None);
    }

    #[test]
    fn the_apps_file_never_takes_a_name_that_is_there() {
        let dir = std::env::temp_dir().join(format!("rf-save-convert-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wanted = dir.join("photo.jpg");
        assert_eq!(app_file(&wanted, "webp"), dir.join("photo.webp"));
        std::fs::write(dir.join("photo.webp"), b"x").unwrap();
        assert_eq!(app_file(&wanted, "webp"), dir.join("photo (2).webp"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
