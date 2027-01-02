//! A preset's file: a zip with `preset.json`, `pictures/<name>` and `themes/<folder>/…`. Only these names are ever read from it, each
//! to its own limit, whatever else a file from someone else holds.
//!
//! The folder of presets may be one that another program keeps the same on several devices: a preset is written beside its place and
//! renamed into it, and one that is half there or held by that program is [`Trouble::Busy`], to be tried again, and not a bad preset.

use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use rf_core::preset::{MAX_JSON, Preset, ReadError};
use sha2::{Digest, Sha256};

use super::Picture;
use crate::settings_bundle::{THEMES, each_theme_file, theme_name};
use crate::theme_bundle::{THEME_LIMIT, THEME_MEMBERS, member_limit};

pub(crate) const EXT: &str = "rfpreset";
const JSON: &str = "preset.json";
const PICTURES: &str = "pictures/";
/// The most presets a folder is asked for.
const MAX_PRESETS: usize = 500;

/// Why a file is not a preset that can be looked at now.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Trouble {
    /// Another program holds it, or it is not all there yet.
    Busy,
    NotAPreset,
    /// Saved by the version named, which writes a kind of file this one cannot read.
    TooNew(String),
}

type Zip = rf_archive::ZipArchive<std::io::BufReader<std::fs::File>>;

pub(crate) const THEME_TOML: &str = "theme.toml";

fn open(file: &Path) -> Result<Zip, Trouble> {
    let mut head = Vec::new();
    std::fs::File::open(file).and_then(|f| f.take(4).read_to_end(&mut head)).map_err(|_| Trouble::Busy)?;
    // (an empty file is what a synced folder shows before the file comes)
    if !head.is_empty() && !b"PK\x03\x04".starts_with(&head) {
        return Err(Trouble::NotAPreset);
    }
    // (a zip's list of files is at its end: without it the file is not all there)
    let zip = std::fs::File::open(file).ok().and_then(|f| rf_archive::ZipArchive::new(std::io::BufReader::new(f)).ok()).ok_or(Trouble::Busy)?;
    if zip.len() > THEME_MEMBERS + 16 { Err(Trouble::NotAPreset) } else { Ok(zip) }
}

/// What the entry `name` holds, `None` when there is none, too large a one, or one that cannot be read.
fn entry(zip: &mut Zip, name: &str, limit: u64) -> Option<Vec<u8>> {
    let entry = zip.by_name(name).ok()?;
    let size = entry.size();
    if size > limit {
        return None;
    }
    let mut bytes = Vec::new();
    entry.take(size + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 == size).then_some(bytes)
}

/// The `theme.toml` of the theme `name` in the preset `file`.
pub(crate) fn theme_toml(file: &Path, name: &str) -> Option<Vec<u8>> {
    entry(&mut open(file).ok()?, &format!("{THEMES}{name}/{THEME_TOML}"), member_limit(THEME_TOML)?)
}

/// Reads the preset of `file`, without its pictures and theme. Blocking.
pub(crate) fn read(file: &Path) -> Result<Preset, Trouble> {
    let mut zip = open(file)?;
    if zip.by_name(JSON).is_err() {
        return Err(Trouble::NotAPreset);
    }
    let bytes = entry(&mut zip, JSON, MAX_JSON as u64).ok_or(Trouble::NotAPreset)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| Trouble::NotAPreset)?;
    Preset::parse(text).map_err(|e| match e {
        ReadError::NotAPreset => Trouble::NotAPreset,
        ReadError::TooNew(v) => Trouble::TooNew(v),
    })
}

/// The presets of the folder `dir`, by name. One that cannot be read now is in the list with its reason. Blocking.
pub(crate) fn list(dir: &Path) -> std::io::Result<Vec<(PathBuf, Result<Preset, Trouble>)>> {
    let entries = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        r => r?,
    };
    let is_preset = |p: &PathBuf| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(EXT));
    let mut out: Vec<_> = entries.flatten().map(|e| e.path()).filter(is_preset).take(MAX_PRESETS).map(|p| (p.clone(), read(&p))).collect();
    out.sort_by_key(|(p, preset)| preset.as_ref().map_or_else(|_| p.file_stem().unwrap_or_default().to_string_lossy().to_lowercase(), |p| p.name.to_lowercase()));
    Ok(out)
}

/// `name` as a file may be called, without the extension.
fn stem_of(name: &str) -> String {
    let plain: String = name.chars().map(|c| if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (c as u32) < 32 { '_' } else { c }).take(80).collect();
    let plain = plain.trim().trim_end_matches(['.', ' ']);
    if rf_core::rename::validate(plain).is_ok() && !plain.starts_with('.') { plain.into() } else { "Preset".into() }
}

pub(crate) fn file_name(name: &str) -> String {
    format!("{}.{EXT}", stem_of(name))
}

/// The file a preset called `name` with the id `id` is written to in `dir`: its own when it is there already, never another's.
pub(crate) fn place(dir: &Path, name: &str, id: &str) -> PathBuf {
    let plain = stem_of(name);
    (1..)
        .map(|n| dir.join(if n == 1 { format!("{plain}.{EXT}") } else { format!("{plain} ({n}).{EXT}") }))
        .find(|p| !p.exists() || read(p).is_ok_and(|had| had.id == id))
        .expect("a free name")
}

/// Where the files of a preset's theme are read when it is written.
#[derive(Clone, Copy)]
pub(crate) enum ThemeFrom<'a> {
    /// The preset stays on this device.
    Nowhere,
    /// The themes folder.
    Folder(&'a Path),
    /// Another preset file.
    File(&'a Path),
    /// The files themselves, by their names in the theme: a preset that comes with the program.
    Made(&'a [(&'a str, &'a [u8])]),
}

/// Writes a preset with its pictures and its theme. `dest` is replaced only by a finished file. Gives back the theme's files that no
/// theme can hold and that were left out. Blocking.
pub(crate) fn write(dest: &Path, preset: &Preset, pictures: &[Picture], theme: ThemeFrom) -> Result<Vec<String>> {
    let text = preset.text()?;
    ensure!(text.len() <= MAX_JSON, "the preset is too large");
    let mut part = dest.as_os_str().to_owned();
    part.push(format!(".{}.part", std::process::id()));
    let part = PathBuf::from(part);
    // (made before anything can fail below: a file of that name that is not ours stays)
    let file = std::fs::File::create_new(&part).with_context(|| part.display().to_string())?;
    let mut left_out = Vec::new();
    let result = (|| -> Result<()> {
        let mut zip = rf_archive::ZipWriter::new(file);
        let options = rf_archive::SimpleFileOptions::default();
        zip.start_file(JSON, options)?;
        zip.write_all(text.as_bytes())?;
        for (name, bytes) in pictures {
            zip.start_file(format!("{PICTURES}{name}"), options)?;
            zip.write_all(bytes)?;
        }
        if let Some(t) = &preset.theme {
            let mut add = |name: &str, bytes: &[u8]| -> Result<()> {
                zip.start_file(format!("{THEMES}{}/{name}", t.id), options)?;
                Ok(zip.write_all(bytes)?)
            };
            match theme {
                ThemeFrom::Nowhere => {}
                ThemeFrom::Folder(root) => each_theme_file(root, &t.id, &mut left_out, &mut add)?,
                ThemeFrom::Made(files) => {
                    for (name, bytes) in files {
                        add(name, bytes)?;
                    }
                }
                ThemeFrom::File(old) => {
                    for (name, bytes) in theme_in(old, &t.id)? {
                        add(&name, &bytes)?;
                    }
                }
            }
        }
        zip.finish()?.sync_all()?;
        std::fs::rename(&part, dest)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result.map(|_| left_out)
}

/// Writes the preset of the file `from` to `to` as `preset`, which is it with something changed (another name, fewer parts), with the
/// pictures and the theme it still speaks of. Blocking.
pub(crate) fn copy(from: &Path, to: &Path, preset: &Preset) -> Result<()> {
    let mut zip = open(from).map_err(|t| anyhow::anyhow!("{t:?}"))?;
    let names: std::collections::BTreeSet<&str> = super::pictures_in(preset).filter(|m| member(m)).collect();
    let pictures: Vec<Picture> = names.into_iter().filter_map(|m| Some((m.to_string(), entry(&mut zip, &format!("{PICTURES}{m}"), limit_of(m)?)?))).collect();
    // (`to` may be the same file, and one that is open cannot be replaced everywhere)
    drop(zip);
    write(to, preset, &pictures, ThemeFrom::File(from)).map(drop)
}

/// Whether `name` is a name this program gives a picture in a preset.
fn member(name: &str) -> bool {
    limit_of(name).is_some()
}

/// The most the picture `name` ("background_image.png", "under_background_image.png") may take, by the setting it is for.
fn limit_of(name: &str) -> Option<u64> {
    let (stem, kind) = name.rsplit_once('.')?;
    let stem = stem.strip_prefix("under_").unwrap_or(stem);
    super::PICTURES.iter().find(|p| p.0 == stem && p.2.contains(&kind)).map(|p| p.1)
}

#[derive(Debug, PartialEq)]
pub(crate) enum PictureError {
    Missing,
    Bad,
}

/// The picture `name` of the preset `file`, for the setting `setting`, when it is one that can be drawn.
pub(crate) fn picture(file: &Path, setting: &str, name: &str) -> Result<Vec<u8>, PictureError> {
    let limit = limit_of(name).filter(|_| name.strip_prefix("under_").unwrap_or(name).starts_with(setting)).ok_or(PictureError::Bad)?;
    let mut zip = open(file).map_err(|_| PictureError::Missing)?;
    let member = format!("{PICTURES}{name}");
    if zip.by_name(&member).is_err() {
        return Err(PictureError::Missing);
    }
    let bytes = entry(&mut zip, &member, limit).ok_or(PictureError::Bad)?;
    check_picture(name.rsplit_once('.').map_or("", |n| n.1), &bytes).map_err(|_| PictureError::Bad)?;
    Ok(bytes)
}

/// Whether `bytes` are a picture of the kind `kind` (its extension) that can be drawn without costing too much.
pub(crate) fn check_picture(kind: &str, bytes: &[u8]) -> Result<()> {
    match kind {
        "svg" => {
            let text = std::str::from_utf8(bytes)?;
            ensure!(bytes.len() <= 2 << 20 && text.contains("<svg"), "no SVG");
        }
        "ico" => ensure!(bytes.starts_with(&[0, 0, 1, 0]) && bytes.len() > 22, "no icon"),
        _ => {
            let reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
            let format = reader.format().context("no picture")?;
            ensure!(image::ImageFormat::from_extension(kind) == Some(format), "another kind of picture than its name says");
            // (a kind this build cannot measure is a kind it cannot hold to a size)
            let (w, h) = reader.into_dimensions()?;
            ensure!(w <= 16_384 && h <= 16_384 && u64::from(w) * u64::from(h) <= 100_000_000, "oversized picture");
        }
    }
    Ok(())
}

pub(crate) fn read_up_to(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(!bytes.is_empty() && bytes.len() as u64 <= limit, "too large");
    Ok(bytes)
}

/// Keeps a picture taken from a preset in `dir`, named by what is in it, so that the same one is there once. Blocking.
pub(crate) fn keep_picture(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf> {
    let kind = name.rsplit_once('.').map_or("", |n| n.1);
    let path = dir.join(format!("{}.{kind}", &sum(bytes)[..24]));
    if std::fs::read(&path).is_ok_and(|had| had == bytes) {
        return Ok(path);
    }
    std::fs::create_dir_all(dir)?;
    let part = dir.join(format!("{}.part", new_id()));
    let done = std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, &path));
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done?;
    Ok(path)
}

pub(crate) fn sum(bytes: &[u8]) -> String {
    hex(Sha256::digest(bytes))
}

fn hex(bytes: impl AsRef<[u8]>) -> String {
    bytes.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// An id no other preset has: the time, the process and a count, told by their sum.
pub(crate) fn new_id() -> String {
    static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    // (the address of a value of this run: two devices that start a copy at the same moment have the rest alike)
    let run = std::hash::BuildHasher::hash_one(&std::collections::hash_map::RandomState::new(), count);
    sum(format!("{now} {} {count} {run}", std::process::id()).as_bytes())[..32].to_string()
}

/// The sum of what is in the theme `name` of the folder `root`: of its files' names and contents, in the order of the names.
pub(crate) fn theme_sum(root: &Path, name: &str) -> Result<String> {
    let mut parts = Vec::new();
    each_theme_file(root, name, &mut Vec::new(), &mut |file, bytes| {
        parts.push((file.to_string(), sum(bytes)));
        Ok(())
    })?;
    ensure!(!parts.is_empty(), "an empty theme");
    parts.sort();
    let mut all = Sha256::new();
    for (file, sum) in parts {
        all.update(format!("{file}\n{sum}\n"));
    }
    Ok(hex(all.finalize()))
}

/// How much the files of the theme `name` take in the preset `file`; `None` when it is not in it.
pub(crate) fn theme_size(file: &Path, name: &str) -> Option<u64> {
    let mut zip = open(file).ok()?;
    let prefix = format!("{THEMES}{name}/");
    let mut size = None;
    for i in 0..zip.len() {
        let entry = zip.by_index(i).ok()?;
        if entry.name().is_ok_and(|n| n.starts_with(&prefix)) && entry.is_file() {
            size = Some(size.unwrap_or(0) + entry.size());
        }
    }
    size
}

/// The theme of the folder `root` whose sum is `wanted`: the one called `name` first, then any other of the size `size`.
pub(crate) fn theme_with_sum(root: &Path, name: &str, wanted: &str, size: Option<u64>) -> Option<String> {
    let is = |n: &str| theme_sum(root, n).is_ok_and(|s| s == wanted);
    if root.join(name).is_dir() && is(name) {
        return Some(name.to_string());
    }
    // (the size first: reading every theme of someone with hundreds would take minutes)
    let sized = |n: &str| {
        let mut all = 0;
        for folder in ["", "icons", "fonts"] {
            all += std::fs::read_dir(root.join(n).join(folder)).into_iter().flatten().flatten().filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum::<u64>();
        }
        all
    };
    let size = size?;
    crate::themes::read_list(root).ok()?.into_iter().find(|n| n != name && sized(n) >= size && sized(n) <= size + (64 << 10) && is(n))
}

/// Puts the theme `name` of the preset `file` into the themes folder `root`, beside a theme of that name rather than over it, and says
/// what its folder is called. Blocking.
pub(crate) fn install_theme(file: &Path, root: &Path, name: &str) -> Result<String> {
    ensure!(theme_name(name), "no folder name");
    let free = (1..1000).map(|n| if n == 1 { name.to_string() } else { format!("{name} ({n})") }).find(|n| !root.join(n).exists()).context("no free name")?;
    crate::settings_bundle::install_theme(file, root, name, &free)?;
    Ok(free)
}

/// The files of the theme `name` in the preset `file`.
fn theme_in(file: &Path, name: &str) -> Result<Vec<(String, Vec<u8>)>> {
    let mut zip = open(file).map_err(|t| anyhow::anyhow!("{t:?}"))?;
    let prefix = format!("{THEMES}{name}/");
    let mut left = THEME_LIMIT;
    let mut out = Vec::new();
    for i in 0..zip.len() {
        let entry = zip.by_index(i)?;
        let full = entry.name()?.into_owned();
        let Some(name) = full.strip_prefix(&prefix) else { continue };
        let Some(limit) = member_limit(name).filter(|_| entry.is_file()) else { continue };
        let size = entry.size();
        ensure!(size <= limit.min(left), "a theme too large");
        let mut bytes = Vec::new();
        entry.take(size + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 == size, "wrong size");
        left -= size;
        out.push((name.to_string(), bytes));
    }
    Ok(out)
}
