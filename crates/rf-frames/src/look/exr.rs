//! OpenEXR pictures with their layers. A render keeps the light passes, depth, normals and masks beside the picture itself, as groups
//! of named channels ("ViewLayer.Normal.X") or as parts of the file. The `image` crate knows only channels called R, G and B, so a file
//! with nothing but named layers did not open at all.
//!
//! The list comes from the header alone. A picture is read strip by strip: a strip is unpacked, the channels asked for are put into the
//! picture (made smaller on the way, when asked) and the strip is let go, so the other layers never lie in memory together.

use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Context, anyhow, ensure};
use exr::block::UncompressedBlock;
use exr::block::chunk::Chunk;
use exr::meta::header::Header;
use exr::meta::{BlockDescription, MetaData};
use exr::prelude::{SampleType, f16};

use super::decode::{Decoded, DecodedSource, alpha_byte, cover, fit, linear_to_srgb};
use crate::thumbs::Bgra;

/// What one reading may hold: the unpacked strips, and apart from them the picture. The same number the `image` crate stops at.
const LIMIT: usize = 512 << 20;
/// A damaged header may name any number of channels; nobody looks through more layers than this.
const MAX_LAYERS: usize = 1024;
/// No picture is this wide or high; a damaged header says so.
const MAX_SIZE: u32 = 1 << 18;

/// How the numbers of a layer become a picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// Linear light, shown in the screen's colours.
    Colour,
    /// Distances: stretched over the range they have. Small is dark.
    Depth,
    /// Normals, positions, motion: the numbers themselves, without the screen's curve. With negative ones, 0 is the middle grey.
    Vector,
    /// A mask or any other single channel: the number itself, stretched only when it goes beyond 0 to 1.
    Grey,
    /// Cryptomatte: two pairs of an object's number and how much of the pixel it covers. Every object gets a colour of its own.
    Crypto,
}

#[derive(Clone, Debug)]
pub struct Layer {
    /// As a compositing program names it: "rgba", "Normal", "DiffDir".
    pub name: String,
    /// "RGBA", "XYZ", "Z".
    pub channels: String,
    pub(super) kind: Kind,
    pub(super) part: usize,
    /// Channel numbers in the part, in the order they are shown.
    pub(super) picks: Vec<usize>,
}

impl Layer {
    pub fn is_depth(&self) -> bool {
        self.kind == Kind::Depth
    }

    /// Whether it has numbers that are no light: what is shown as black and as white has to be found first.
    pub fn needs_range(&self) -> bool {
        matches!(self.kind, Kind::Depth | Kind::Vector | Kind::Grey)
    }

    /// Where the picture of this layer keeps the channel that a key (r, g, b or a) stands for, 0 for red to 3 for alpha, and its name. In a
    /// layer of X, Y and Z the keys are the first, the second and the third. A Cryptomatte is shown in made-up colours, which have none.
    pub fn channel(&self, key: char) -> Option<(usize, String)> {
        if self.kind == Kind::Crypto {
            return None;
        }
        let names: Vec<String> = if self.picks.len() == 1 { vec![self.channels.clone()] } else { self.channels.chars().map(String::from).collect() };
        // (of numbers that are no light only three fit in a picture)
        let shown = names.len().min(if self.kind == Kind::Colour { 4 } else { 3 });
        let at = names.iter().position(|n| n.eq_ignore_ascii_case(key.encode_utf8(&mut [0; 4]))).or_else(|| "rgb".find(key))?;
        (at < shown).then(|| (at, names[at].clone()))
    }
}

pub struct Layers {
    pub size: (u32, u32),
    /// Never empty. The first is the one to begin with.
    pub list: Vec<Layer>,
}

/// What to read of a file, and how.
pub struct Request<'a> {
    /// By its name: the next frame of a sequence may have its layers in another order. `None` is the first.
    pub layer: Option<&'a str>,
    /// The picture's longest side; a larger one is made smaller while it is read, a smaller one stays as it is.
    pub max_side: u32,
    /// With 1 everything happens on the calling thread.
    pub threads: usize,
    /// The numbers shown as black and as white in a layer that is no light. `None` finds them in the picture; the frames of a sequence
    /// would then each have their own.
    pub range: Option<(f32, f32)>,
    /// Set by somebody else when the picture is no longer wanted: the reading ends with [`Cancelled`].
    pub cancel: Option<&'a AtomicBool>,
}

/// The reading was given up because it was asked to: nothing is wrong with the file.
#[derive(Debug, thiserror::Error)]
#[error("the picture is no longer wanted")]
pub struct Cancelled;

/// How many threads one picture is worth: unpacking gains from every one of the first few, then the drive and the memory set the pace.
pub fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get()).min(8)
}

/// The layers of a file, from its header.
pub fn layers(path: &Path) -> anyhow::Result<Layers> {
    let (meta, _) = header(open(path)?, None)?;
    let list = list(&meta.headers);
    let first = list.first().ok_or_else(|| anyhow!("no channels"))?;
    Ok(Layers { size: shown_size(&meta.headers[first.part])?, list })
}

/// One layer of a file as a picture, with the numbers shown as black and as white when it is no light (see [`Request::range`]).
pub fn read(path: &Path, ask: &Request) -> anyhow::Result<(Decoded, Option<(f32, f32)>)> {
    read_input(open(path)?, ask)
}

/// [`read`] of a file that is in memory already (a frame of a sequence).
pub fn read_in(bytes: &[u8], ask: &Request) -> anyhow::Result<(Decoded, Option<(f32, f32)>)> {
    read_input((Box::new(Cursor::new(bytes)), bytes.len() as u64), ask)
}

/// [`read`] of what can be read and sought in like a file of `len` bytes.
pub(super) fn read_from<'a>(file: impl ReadSeek + 'a, len: u64, ask: &Request<'a>) -> anyhow::Result<(Decoded, Option<(f32, f32)>)> {
    read_input((Box::new(file), len), ask)
}

fn read_input<'a>(file: Input<'a>, ask: &Request<'a>) -> anyhow::Result<(Decoded, Option<(f32, f32)>)> {
    let read = || {
        let (meta, mut file) = header(file, ask.cancel)?;
        let list = list(&meta.headers);
        let layer = match ask.layer {
            Some(name) => list.iter().find(|l| l.name == name).with_context(|| format!("no layer {name}"))?,
            None => list.first().ok_or_else(|| anyhow!("no channels"))?,
        };
        let part = &meta.headers[layer.part];
        let mut pictures = [Picture::new(part, layer, ask.max_side, false)?];
        fill(&meta, layer.part, &mut file, &mut pictures, ask.threads)?;
        let [picture] = pictures;
        let (width, height) = shown_size(part)?;
        let (frame, file_alpha, range) = picture.finish(ask.range);
        Ok((Decoded { source: DecodedSource::Image, frames: vec![(frame, 0)], orientation: 1, exif: Vec::new(), width, height, file_alpha }, range))
    };
    or_cancelled(ask.cancel, read())
}

/// Small pictures of all the layers of a file, each given to `ready` with its number in the list. Layers that lie in the file together
/// come together: a strip has them all, and unpacking it is nearly the whole work.
pub fn thumbnails(path: &Path, max_side: u32, threads: usize, cancel: Option<&AtomicBool>, mut ready: impl FnMut(usize, Bgra)) -> anyhow::Result<()> {
    let mut read = || {
        let (meta, mut file) = header(open(path)?, cancel)?;
        let start = file.stream_position()?;
        let list = list(&meta.headers);
        let mut parts: Vec<usize> = Vec::new();
        list.iter().for_each(|l| if !parts.contains(&l.part) { parts.push(l.part) });
        for part in parts {
            let mine = || list.iter().enumerate().filter(|(_, l)| l.part == part);
            let mut one = || -> anyhow::Result<()> {
                let mut pictures = mine().map(|(_, l)| Picture::new(&meta.headers[part], l, max_side, true)).collect::<anyhow::Result<Vec<_>>>()?;
                file.seek(SeekFrom::Start(start))?;
                fill(&meta, part, &mut file, &mut pictures, threads)?;
                mine().zip(pictures).for_each(|((i, _), p)| ready(i, p.finish(None).0));
                Ok(())
            };
            // (one damaged part leaves the others their pictures)
            if let Err(e) = one() {
                ensure!(!is_set(cancel), Cancelled);
                log::warn!("exr {} part {part}: {e:#}", path.display());
            }
        }
        Ok(())
    };
    or_cancelled(cancel, read())
}

fn is_set(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|c| c.load(Ordering::Relaxed))
}

/// Whatever error a reading ended with after it was given up, that is the reason.
fn or_cancelled<T>(cancel: Option<&AtomicBool>, result: anyhow::Result<T>) -> anyhow::Result<T> {
    result.map_err(|e| if is_set(cancel) { Cancelled.into() } else { e })
}

pub(super) trait ReadSeek: Read + Seek + Send {}
impl<T: Read + Seek + Send> ReadSeek for T {}

/// A file and its length.
type Input<'a> = (Box<dyn ReadSeek + 'a>, u64);

fn open(path: &Path) -> anyhow::Result<Input<'static>> {
    let file = File::open(path)?;
    let len = file.metadata()?.len();
    Ok((Box::new(file), len))
}

/// The file, read a megabyte at a time: a strip can be large and the drive slow, and a picture given up must not wait for it.
struct Source<'a> {
    file: Box<dyn ReadSeek + 'a>,
    len: u64,
    cancel: Option<&'a AtomicBool>,
}

impl Read for Source<'_> {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        if is_set(self.cancel) {
            return Err(std::io::Error::other(Cancelled));
        }
        let n = into.len().min(1 << 20);
        self.file.read(&mut into[..n])
    }
}

impl Seek for Source<'_> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.file.seek(to)
    }
}

/// The file's header, and the file right behind it.
fn header<'a>((file, len): Input<'a>, cancel: Option<&'a AtomicBool>) -> anyhow::Result<(MetaData, BufReader<Source<'a>>)> {
    ensure!(!is_set(cancel), Cancelled);
    let mut file = BufReader::with_capacity(64 << 10, Source { file, len, cancel });
    let meta = header_of(&mut file)?;
    Ok((meta, file))
}

pub(super) fn header_of(file: &mut impl Read) -> anyhow::Result<MetaData> {
    let meta = MetaData::read_from_buffered(file, false)?;
    MetaData::validate(&meta.headers, false)?;
    Ok(meta)
}

/// Reads all the strips of one part and puts them into the pictures. The file stands behind the header.
fn fill(meta: &MetaData, part: usize, file: &mut BufReader<Source>, pictures: &mut [Picture], threads: usize) -> anyhow::Result<()> {
    let len = file.get_ref().len;
    let mut strips = table(meta, part, file, len)?;
    strips.sort_unstable();
    let block = block_bytes(&meta.headers[part])?;
    // (a worker holds its strip packed, unpacked and as numbers)
    let workers = threads.min(LIMIT / (block * 3)).min(strips.len()).max(1);
    let cancel = file.get_ref().cancel;
    let (plans, pixels): (Vec<&Plan>, Vec<_>) = pictures.iter_mut().map(|p| (&p.plan, (&mut p.pixels, &mut p.file_alpha))).unzip();
    let source = Mutex::new((file, strips.iter().enumerate()));
    let stop = AtomicBool::new(false);
    // The strips are put in one after another, as they lie in the file: a pixel made of several strips is a sum of floats, and in another
    // order its last bit, and with it the picture, could change from one reading to the next.
    let (filled, turn) = (Mutex::new((0, pixels)), Condvar::new());
    let work = || -> anyhow::Result<()> {
        while !stop.load(Ordering::Relaxed) {
            ensure!(!is_set(cancel), Cancelled);
            let (number, chunk) = {
                let mut source = source.lock().unwrap_or_else(PoisonError::into_inner);
                let Some((number, &at)) = source.1.next() else { break };
                source.0.seek(SeekFrom::Start(at))?;
                (number, Chunk::read(&mut source.0, meta)?)
            };
            let strip = super::exr_strips::unpack(chunk, meta)?;
            ensure!(strip.index.layer == part && strip.index.level.0 == 0 && strip.index.level.1 == 0, "a strip of another picture");
            let pieces: Vec<Option<Piece>> = plans.iter().map(|plan| plan.piece(&strip)).collect();
            drop(strip);
            let mut filled = filled.lock().unwrap_or_else(PoisonError::into_inner);
            while filled.0 != number {
                if stop.load(Ordering::Relaxed) || is_set(cancel) {
                    return Ok(());
                }
                // (nobody wakes it when the reading is given up, so it looks by itself)
                filled = turn.wait_timeout(filled, Duration::from_millis(20)).unwrap_or_else(PoisonError::into_inner).0;
            }
            for ((plan, piece), (pixels, file_alpha)) in plans.iter().zip(&pieces).zip(&mut filled.1) {
                if let Some(piece) = piece {
                    plan.put(piece, pixels, file_alpha);
                }
            }
            filled.0 += 1;
            turn.notify_all();
        }
        Ok(())
    };
    // (a panic, where it does not end the program, must not leave the others waiting for that strip)
    let run = || {
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|_| Err(anyhow!("a strip could not be unpacked")));
        done.inspect_err(|_| stop.store(true, Ordering::Relaxed))
    };
    std::thread::scope(|s| {
        let others: Vec<_> = (1..workers).map(|_| s.spawn(run)).collect();
        let mine = run();
        others.into_iter().map(|t| t.join().unwrap_or_else(|p| std::panic::resume_unwind(p))).fold(mine, |a, b| a.and(b))
    })?;
    // (somebody who only waited for their turn left without an error)
    ensure!(!is_set(cancel), Cancelled);
    Ok(())
}

/// The size a picture is shown at: its display window. What lies outside it is cut off, what is missing in it is empty.
pub(super) fn shown_size(part: &Header) -> anyhow::Result<(u32, u32)> {
    let size = part.shared_attributes.display_window.size;
    let (w, h) = (u32::try_from(size.0)?, u32::try_from(size.1)?);
    ensure!(w > 0 && h > 0, "an empty picture");
    ensure!(w <= MAX_SIZE && h <= MAX_SIZE, "a picture of an impossible size");
    Ok((w, h))
}

/// Where the strips (or tiles) of a part's full-size picture begin in a file of `len` bytes, the picture's top first. `file` stands
/// behind the header.
pub(super) fn table(meta: &MetaData, part: usize, file: &mut (impl Read + Seek), len: u64) -> anyhow::Result<Vec<u64>> {
    let start = file.stream_position()?;
    let before: usize = meta.headers[..part].iter().map(|h| h.chunk_count).sum();
    let h = &meta.headers[part];
    // (the smaller copies of a tiled picture come after its full size)
    let count = match h.blocks {
        BlockDescription::ScanLines => h.chunk_count,
        BlockDescription::Tiles(t) => h.layer_size.0.div_ceil(t.tile_size.0.max(1)) * h.layer_size.1.div_ceil(t.tile_size.1.max(1)),
    };
    // (the table is in the file: a count beyond its length is a damaged header, and no memory is asked for it)
    ensure!(((before + count) as u64).checked_mul(8).and_then(|bytes| bytes.checked_add(start)).is_some_and(|end| end <= len), "the file is cut off");
    file.seek(SeekFrom::Start(start + before as u64 * 8))?;
    let mut table = vec![0; count * 8];
    file.read_exact(&mut table)?;
    let at: Vec<u64> = table.as_chunks().0.iter().map(|b| u64::from_le_bytes(*b)).collect();
    // (a renderer writes the table last: strips not there yet are at 0, and the rest of the picture is not to pass for the whole)
    let data = start + (before + count) as u64 * 8;
    ensure!(at.iter().all(|at| (data..len).contains(at)), "the file is not finished");
    Ok(at)
}

/// What one unpacked strip or tile takes, all its channels together.
pub(super) fn block_bytes(part: &Header) -> anyhow::Result<usize> {
    let (w, h) = match part.blocks {
        BlockDescription::ScanLines => (part.layer_size.0, part.compression.scan_lines_per_block()),
        BlockDescription::Tiles(t) => (t.tile_size.0, t.tile_size.1),
    };
    w.checked_mul(h)
        .and_then(|n| n.checked_mul(part.channels.bytes_per_pixel))
        .filter(|n| (1..=LIMIT).contains(n))
        .ok_or_else(|| anyhow!("strips too large to unpack"))
}

// ---- the list ----

pub(super) fn list(parts: &[Header]) -> Vec<Layer> {
    let mut found: Vec<(u32, Layer)> = Vec::new();
    'parts: for (part, h) in parts.iter().enumerate() {
        let part_name = h.own_attributes.layer_name.as_ref().map(|n| n.to_string()).unwrap_or_default();
        let mut groups: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
        for (i, c) in h.channels.list.iter().enumerate() {
            let name = c.name.to_string();
            let (group, channel) = name.rsplit_once('.').unwrap_or(("", &name));
            groups.entry(group.to_owned()).or_default().push((i, channel.to_owned()));
        }
        for (group, channels) in groups {
            let bare = group.is_empty();
            // (a part and its channels are often named twice: part "diffuse", channel "diffuse.R")
            let name = match (part_name.as_str(), group.as_str()) {
                (part, group) if group.is_empty() || part == group || part.starts_with(&format!("{group}.")) => part.to_owned(),
                (part, group) if part.is_empty() || parts.len() == 1 || group.starts_with(&format!("{part}.")) => group.to_owned(),
                (part, group) => format!("{part}.{group}"),
            };
            // (the one part of a file is a file: its name says nothing about a layer)
            let name = if bare && parts.len() == 1 { String::new() } else { name };
            for layer in layers_of(part, &name, channels) {
                found.push((order(&layer, bare, parts.len() == 1 || part_name.is_empty()), layer));
                if found.len() >= MAX_LAYERS {
                    break 'parts;
                }
            }
        }
    }
    // the one to begin with goes first, the rest stay as they are in the file
    if let Some(best) = (0..found.len()).min_by_key(|&i| found[i].0) {
        found[..=best].rotate_right(1);
    }
    let mut list: Vec<Layer> = found.into_iter().map(|(_, l)| l).collect();
    drop_common_prefix(&mut list);
    let mut seen = HashSet::new();
    for l in &mut list {
        if !seen.insert(l.name.clone()) {
            l.name = format!("{} ({})", l.name, l.part + 1);
        }
    }
    list
}

/// Blender puts the view layer's name before every layer: left out when it is the same for all.
fn drop_common_prefix(list: &mut [Layer]) {
    let Some(prefix) = list.first().and_then(|l| l.name.split_once('.')).map(|(p, _)| format!("{p}.")) else { return };
    if list.len() > 1 && list.iter().all(|l| l.name.len() > prefix.len() && l.name.starts_with(&prefix)) {
        list.iter_mut().for_each(|l| l.name.drain(..prefix.len()).for_each(drop));
    }
}

/// How good a layer is to begin with; the smallest wins. The plain picture as before, then the names programs give the finished one.
fn order(layer: &Layer, bare: bool, plain_part: bool) -> u32 {
    const FINISHED: &[&str] = &["combined", "rgba", "beauty", "rgb", "c", "ci", "color", "image", "main"];
    let colour = layer.kind == Kind::Colour && layer.picks.len() >= 3;
    let base = base_name(&layer.name).to_ascii_lowercase();
    match FINISHED.iter().position(|n| *n == base) {
        _ if colour && bare && plain_part => 0,
        Some(i) if colour => 1 + i as u32,
        _ if colour && bare => 20,
        _ if colour => 21,
        _ => 22,
    }
}

fn base_name(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// The layers in one group of channels: usually one, but a file's own R, G, B, A and Z are two.
fn layers_of(part: usize, name: &str, mut left: Vec<(usize, String)>) -> Vec<Layer> {
    let mut out = Vec::new();
    let take = |left: &mut Vec<(usize, String)>, wanted: &[&str], needed: usize| -> Option<(Vec<usize>, String)> {
        let at = |w: &str| {
            left.iter().position(|(_, c)| {
                let c = c.to_ascii_lowercase();
                c == w || matches!((w, c.as_str()), ("r", "red") | ("g", "green") | ("b", "blue") | ("a", "alpha"))
            })
        };
        let there: Vec<(usize, &str)> = wanted.iter().map_while(|w| at(w).map(|i| (i, *w))).collect();
        if there.len() < needed {
            return None;
        }
        let picks = there.iter().map(|(i, _)| left[*i].0).collect();
        let label = there.iter().map(|(_, w)| w.to_ascii_uppercase()).collect();
        let gone: Vec<usize> = there.iter().map(|(i, _)| *i).collect();
        let mut i = 0;
        left.retain(|_| (!gone.contains(&i), i += 1).0);
        Some((picks, label))
    };
    let mut add = |name: String, channels: String, kind: Kind, picks: Vec<usize>| out.push(Layer { name, channels, kind, part, picks });

    if let Some((mut picks, mut label)) = take(&mut left, &["r", "g", "b", "a"], 3) {
        let kind = kind_by_name(name, picks.len());
        let own = if name.is_empty() { label.to_ascii_lowercase() } else { name.to_owned() };
        if kind == Kind::Depth {
            picks.truncate(1);
            label.truncate(1);
        }
        add(own, label, kind, picks);
    }
    let or_label = |label: &str| if name.is_empty() { label.to_ascii_lowercase() } else { name.to_owned() };
    for wanted in [&["x", "y", "z", "w"][..], &["u", "v", "a"], &["r", "g"]] {
        if let Some((picks, label)) = take(&mut left, wanted, 2) {
            add(or_label(&label), label, Kind::Vector, picks);
        }
    }
    let alone = left.len() == 1 && out.is_empty();
    for (i, channel) in left {
        let lower = channel.to_ascii_lowercase();
        let kind = if matches!(lower.as_str(), "z" | "pz" | "depth" | "zdepth") || base_name(name).to_ascii_lowercase().contains("depth") {
            Kind::Depth
        } else if lower == "y" {
            // the brightness of a grey picture
            Kind::Colour
        } else {
            Kind::Grey
        };
        let own = match (name, alone) {
            ("", _) => channel.clone(),
            (name, true) => name.to_owned(),
            (name, false) => format!("{name}.{channel}"),
        };
        out.push(Layer { name: own, channels: channel, kind, part, picks: vec![i] });
    }
    out
}

/// What a layer of R, G and B holds: some renderers write normals and motion under those letters too.
fn kind_by_name(name: &str, channels: usize) -> Kind {
    let base = base_name(name).to_ascii_lowercase();
    let word: String = base.chars().filter(|c| c.is_ascii_alphabetic()).collect();
    // (the two digits are the level: without them it is only a picture of the mattes. A studio may put more behind them)
    let level = base.find("crypto").is_some_and(|at| base.as_bytes()[at..].windows(2).any(|two| two.iter().all(u8::is_ascii_digit)));
    if channels == 4 && level {
        Kind::Crypto
    } else if word.contains("depth") {
        Kind::Depth
    } else if ["normal", "position", "motion", "velocity", "vector"].iter().any(|w| word.contains(w))
        || matches!(word.as_str(), "n" | "p" | "uv" | "st" | "pref" | "forward" | "backward")
    {
        Kind::Vector
    } else {
        Kind::Colour
    }
}

// ---- the picture ----

/// Where the samples of a strip go. The picture asked for may be smaller: every sample then belongs to one of its pixels, and a pixel is
/// the mean of its samples, taken in linear light.
struct Plan {
    kind: Kind,
    /// The channels wanted, as (type, bytes before it in one pixel).
    picks: Vec<(SampleType, usize)>,
    bytes_per_pixel: usize,
    /// The data window's corner in the picture.
    corner: (i64, i64),
    size: (usize, usize),
    out: (usize, usize),
    /// Every so manieth row and column is looked at: all of them, but for a thumbnail.
    step: (usize, usize),
    /// Numbers kept for a pixel until the whole picture is there; 0 when the bytes are written at once.
    kept: usize,
}

enum Pixels {
    Bytes(Vec<u8>),
    Sums(Vec<f32>),
}

impl Pixels {
    /// The alphas alone, of pixels with four values.
    fn alphas(&self) -> Pixels {
        match self {
            Pixels::Bytes(b) => Pixels::Bytes(b.as_chunks::<4>().0.iter().map(|p| p[3]).collect()),
            Pixels::Sums(s) => Pixels::Sums(s.as_chunks::<4>().0.iter().map(|p| p[3]).collect()),
        }
    }

    /// Puts a piece in its place, `n` values a pixel: bytes take the place of what was there, sums are added to it.
    fn take(&mut self, from: &Pixels, piece: &Piece, width: usize, n: usize) {
        match (from, self) {
            (Pixels::Bytes(from), Pixels::Bytes(to)) => rows(from, to, piece, width, n).for_each(|(from, to)| to.copy_from_slice(from)),
            (Pixels::Sums(from), Pixels::Sums(to)) => {
                for (from, to) in rows(from, to, piece, width, n) {
                    to.iter_mut().zip(from).for_each(|(to, from)| *to += from);
                }
            }
            _ => unreachable!("a piece is made the way its picture is"),
        }
    }
}

struct Picture {
    plan: Plan,
    pixels: Pixels,
    /// The alphas of the file, one value a pixel, from the first piece on that has one which is not the alpha that is shown.
    file_alpha: Option<Pixels>,
}

/// A strip's share of the picture.
struct Piece {
    at: (usize, usize),
    size: (usize, usize),
    pixels: Pixels,
    file_alpha: Option<Pixels>,
}

impl Picture {
    fn new(part: &Header, layer: &Layer, max_side: u32, quick: bool) -> anyhow::Result<Picture> {
        let (w, h) = shown_size(part)?;
        let mut before = 0;
        let offsets: Vec<(SampleType, usize)> = part
            .channels
            .list
            .iter()
            .map(|c| {
                let at = before;
                before += c.sample_type.bytes_per_sample();
                (c.sample_type, at)
            })
            .collect();
        let (data, shown) = (part.own_attributes.layer_position, part.shared_attributes.display_window.position);
        let (out, kept) = room_for(layer.kind, (w, h), max_side);
        // (three samples a side are plenty for a thumbnail; never more apart than its pixels, or some would get none)
        let step = |size: u32, out: u32| if quick { (size / out / 3).max(1) as usize } else { 1 };
        let plan = Plan {
            step: (step(w, out.0), step(h, out.1)),
            kind: layer.kind,
            picks: layer.picks.iter().map(|&i| offsets[i]).collect(),
            bytes_per_pixel: before,
            corner: (i64::from(data.0) - i64::from(shown.0), i64::from(data.1) - i64::from(shown.1)),
            size: (w as usize, h as usize),
            out: (out.0 as usize, out.1 as usize),
            kept,
        };
        let count = plan.out.0 * plan.out.1;
        // (without an alpha the picture is opaque where the file has no pixels too, as the `image` crate leaves it)
        let empty = [0, 0, 0, if plan.has_alpha() { 0 } else { 255 }];
        let pixels = if kept == 0 { Pixels::Bytes(empty.repeat(count)) } else { Pixels::Sums(vec![0.; count * kept]) };
        Ok(Picture { plan, pixels, file_alpha: None })
    }

    /// The picture, the alphas of the file where they are others than its own, and the numbers shown as black and as white.
    fn finish(self, range: Option<(f32, f32)>) -> (Bgra, Option<Vec<u8>>, Option<(f32, f32)>) {
        let Plan { kind, size, out, step, kept, .. } = self.plan;
        let mean = |sums: &mut [f32], n: usize| {
            if out != size {
                let (columns, rows) = (samples_per_pixel(size.0, out.0, step.0), samples_per_pixel(size.1, out.1, step.1));
                for (row, high) in sums.chunks_exact_mut(out.0 * n).zip(rows) {
                    for (pixel, wide) in row.chunks_exact_mut(n).zip(&columns) {
                        pixel.iter_mut().for_each(|v| *v /= wide * high);
                    }
                }
            }
        };
        let file_alpha = self.file_alpha.map(|alphas| match alphas {
            Pixels::Bytes(bytes) => bytes,
            Pixels::Sums(mut sums) => {
                mean(&mut sums, 1);
                sums.into_iter().map(alpha_byte).collect()
            }
        });
        let mut used = None;
        let data = match self.pixels {
            Pixels::Bytes(bytes) => bytes,
            Pixels::Sums(mut sums) => {
                mean(&mut sums, kept);
                match kind {
                    Kind::Colour | Kind::Crypto => {
                        if !self.plan.has_alpha() {
                            sums.chunks_exact_mut(4).for_each(|p| p[3] = 1.);
                        }
                        to_screen(out, sums)
                    }
                    _ => {
                        let range = range.unwrap_or_else(|| range_of(kind, &sums, kept));
                        used = Some(range);
                        numbers_to_bytes(range, &sums, kept)
                    }
                }
            }
        };
        (Bgra { width: out.0 as u32, height: out.1 as u32, data }, file_alpha, used)
    }
}

impl Plan {
    fn has_alpha(&self) -> bool {
        self.kind == Kind::Colour && self.picks.len() == 4
    }

    /// The part of the picture that a strip fills. `None` when it lies outside.
    fn piece(&self, strip: &UncompressedBlock) -> Option<Piece> {
        let (at, wide, high) = (strip.index.pixel_position, strip.index.pixel_size.0, strip.index.pixel_size.1);
        let (x0, y0) = (self.corner.0 + at.0 as i64, self.corner.1 + at.1 as i64);
        // the strip's columns and rows that are inside, and of these the first that is looked at
        let inside = |start: i64, len: usize, size: usize, step: usize| {
            let (from, to) = ((-start).max(0), (size as i64 - start).min(len as i64));
            let from = from + (-(start + from)).rem_euclid(step as i64);
            (from < to).then_some(from as usize..to as usize)
        };
        let (columns, rows) = (inside(x0, wide, self.size.0, self.step.0)?, inside(y0, high, self.size.1, self.step.1)?);
        let across: Vec<usize> = columns.clone().step_by(self.step.0).map(|c| scaled((x0 + c as i64) as usize, self.size.0, self.out.0)).collect();
        let down = |row: usize| scaled((y0 + row as i64) as usize, self.size.1, self.out.1);
        let (ox, oy) = (across[0], down(rows.start));
        let last = rows.clone().step_by(self.step.1).next_back()?;
        let size = (across[across.len() - 1] - ox + 1, down(last) - oy + 1);

        let n = if self.kept == 0 { 4 } else { self.kept };
        let averaged = self.out != self.size;
        let mut sums = vec![0f32; size.0 * size.1 * n];
        let mut alphas: Option<Vec<f32>> = None;
        let mut lines = vec![vec![0f32; across.len()]; self.picks.len()];
        for row in rows.step_by(self.step.1) {
            let line = row * wide * self.bytes_per_pixel;
            for ((sample, before), into) in self.picks.iter().zip(&mut lines) {
                let (bytes, start) = (sample.bytes_per_sample(), line + wide * before);
                samples(*sample, &strip.data[start + columns.start * bytes..start + columns.end * bytes], self.step.0, into);
            }
            let to = down(row) - oy;
            for (x, place) in across.iter().map(|x| x - ox).enumerate() {
                let mut v = self.pixel(&lines, x);
                if self.has_alpha() {
                    let alpha = v[3].clamp(0., 1.);
                    if alphas.is_none() && alpha_byte(alpha) != alpha_byte(cover(v)) {
                        // (up to here the file's were the ones that are shown)
                        alphas = Some(sums.as_chunks::<4>().0.iter().map(|p| p[3]).collect());
                    }
                    if let Some(alphas) = &mut alphas {
                        alphas[to * size.0 + place] += if alpha.is_nan() { 0. } else { alpha };
                    }
                }
                if averaged && self.kind == Kind::Colour {
                    // (what the screen shows is averaged: one lamp a hundred times as bright as white would make white of every pixel it is in)
                    v[3] = cover(v);
                    v[..3].iter_mut().for_each(|c| *c = c.clamp(0., 1.));
                }
                for (sum, v) in sums[(to * size.0 + place) * n..][..n].iter_mut().zip(v) {
                    // (one sample that is not a number would make a hole of the whole pixel)
                    *sum += if averaged && v.is_nan() { 0. } else { v };
                }
            }
        }
        let file_alpha = alphas.map(|a| if self.kept == 0 { Pixels::Bytes(a.into_iter().map(alpha_byte).collect()) } else { Pixels::Sums(a) });
        let pixels = if self.kept == 0 { Pixels::Bytes(to_screen(size, sums)) } else { Pixels::Sums(sums) };
        Some(Piece { at: (ox, oy), size, pixels, file_alpha })
    }

    #[inline]
    fn pixel(&self, lines: &[Vec<f32>], x: usize) -> [f32; 4] {
        let v = |i: usize| lines.get(i).map_or(0., |l| l[x]);
        match self.kind {
            Kind::Colour if lines.len() == 1 => [v(0), v(0), v(0), 1.],
            Kind::Colour => [v(0), v(1), v(2), if lines.len() > 3 { v(3) } else { 1. }],
            Kind::Crypto => {
                let (a, b) = (object_colour(v(0)), object_colour(v(2)));
                let (ka, kb) = (v(1).clamp(0., 1.), v(3).clamp(0., 1.));
                [a[0] * ka + b[0] * kb, a[1] * ka + b[1] * kb, a[2] * ka + b[2] * kb, 1.]
            }
            _ => [v(0), v(1), v(2), 0.],
        }
    }

    fn put(&self, piece: &Piece, picture: &mut Pixels, file_alpha: &mut Option<Pixels>) {
        if piece.file_alpha.is_some() && file_alpha.is_none() {
            *file_alpha = Some(picture.alphas());
        }
        if let Some(to) = file_alpha {
            match &piece.file_alpha {
                Some(from) => to.take(from, piece, self.out.0, 1),
                None => to.take(&piece.pixels.alphas(), piece, self.out.0, 1),
            }
        }
        picture.take(&piece.pixels, piece, self.out.0, if self.kept == 0 { 4 } else { self.kept });
    }
}

/// The size a layer is read at, and the numbers kept for each of its pixels (0: the bytes are written at once). Normals of 8K x 8K take
/// three times the room of the same picture in colour: what does not fit in `LIMIT` is made smaller, not refused.
fn room_for(kind: Kind, (w, h): (u32, u32), max_side: u32) -> ((u32, u32), usize) {
    let mut out = fit(w, h, max_side.max(1));
    loop {
        let kept = match kind {
            Kind::Colour | Kind::Crypto if out == (w, h) => 0,
            Kind::Colour | Kind::Crypto => 4,
            Kind::Vector => 3,
            _ => 1,
        };
        let bytes = u64::from(out.0) * u64::from(out.1) * 4 * kept.max(1) as u64;
        if bytes <= LIMIT as u64 {
            return (out, kept);
        }
        // (a colour picture made smaller needs four numbers a pixel where it needed none, so it can take a second step; a side of a long
        // and narrow one is never less than 1)
        let side = out.0.max(out.1);
        out = fit(w, h, ((f64::from(side) * (LIMIT as f64 / bytes as f64).sqrt()) as u32).min(side - 1).max(1));
    }
}

/// The rows of a piece with the places in the picture they belong to; `n` values make a pixel.
fn rows<'a, T>(from: &'a [T], to: &'a mut [T], piece: &Piece, width: usize, n: usize) -> impl Iterator<Item = (&'a [T], &'a mut [T])> {
    let (left, wide) = (piece.at.0 * n, piece.size.0 * n);
    from.chunks_exact(wide).zip(to[piece.at.1 * width * n..].chunks_exact_mut(width * n).map(move |row| &mut row[left..left + wide]))
}

/// The pixel of a smaller picture (`out` of them) that the sample `i` of `size` belongs to.
fn scaled(i: usize, size: usize, out: usize) -> usize {
    if out == size { i } else { i * out / size }
}

/// How many samples each pixel of a smaller picture is the mean of.
fn samples_per_pixel(size: usize, out: usize, step: usize) -> Vec<f32> {
    let mut n = vec![0f32; out];
    (0..size).step_by(step).for_each(|i| n[scaled(i, size, out)] += 1.);
    n
}

/// One channel's samples in one line, every `step`th.
fn samples(kind: SampleType, bytes: &[u8], step: usize, into: &mut [f32]) {
    // (a table: the `half` crate asks the processor what it can do for every single number)
    static HALF: LazyLock<Vec<f32>> = LazyLock::new(|| (0..=u16::MAX).map(|b| f16::from_bits(b).to_f32()).collect());
    match kind {
        SampleType::F16 => {
            let half = HALF.as_slice();
            into.iter_mut().zip(bytes.as_chunks().0.iter().step_by(step)).for_each(|(v, b)| *v = half[usize::from(u16::from_ne_bytes(*b))]);
        }
        SampleType::F32 => into.iter_mut().zip(bytes.as_chunks().0.iter().step_by(step)).for_each(|(v, b)| *v = f32::from_ne_bytes(*b)),
        SampleType::U32 => into.iter_mut().zip(bytes.as_chunks().0.iter().step_by(step)).for_each(|(v, b)| *v = u32::from_ne_bytes(*b) as f32),
    }
}

/// Linear RGBA to the bytes the screen wants (BGRA).
fn to_screen(size: (usize, usize), rgba: Vec<f32>) -> Vec<u8> {
    let img = image::Rgba32FImage::from_raw(size.0 as u32, size.1 as u32, rgba).expect("four numbers for every pixel");
    let mut bytes = linear_to_srgb(image::DynamicImage::ImageRgba32F(img)).into_raw();
    bytes.chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
    bytes
}

/// A colour for an object's number in a Cryptomatte: always the same for the same object, and never so dark that it is taken for none.
pub(super) fn object_colour(id: f32) -> [f32; 3] {
    let mut n = id.to_bits();
    if n << 1 == 0 {
        return [0.; 3];
    }
    // (the numbers are hashes already; mixed once more, because their top bits are a float's exponent)
    n = (n ^ (n >> 15)).wrapping_mul(0x2c1b_3c6d);
    n = (n ^ (n >> 12)).wrapping_mul(0x297a_2d39);
    n ^= n >> 15;
    [n, n >> 8, n >> 16].map(|b| 0.03 + 0.97 * (b as u8 as f32 / 255.).powi(2))
}

/// The numbers to show as black and as white in a layer that is no light, with `n` of them a pixel.
fn range_of(kind: Kind, values: &[f32], n: usize) -> (f32, f32) {
    // Where nothing is, renderers write "infinitely far": infinity, 1e10, or the largest number a half can hold.
    let real = |v: &f32| v.is_finite() && v.abs() < 1e9 && v.abs() != 65504.;
    // (every so manieth pixel is enough to know the range, and one stray sample must not set it: 1 % at either end is left out)
    let pixels = values.len() / n.max(1);
    let step = (pixels / 65_536).max(1);
    let mut seen: Vec<f32> = values.chunks_exact(n).step_by(step).flatten().copied().filter(|v| real(v) && (kind != Kind::Depth || *v != 0.)).collect();
    seen.sort_unstable_by(f32::total_cmp);
    let share = |k: f32| seen.get(((seen.len().max(1) - 1) as f32 * k).round() as usize).copied().unwrap_or(0.);
    let (low, high) = (share(0.01), share(0.99));
    match kind {
        Kind::Depth => (low, high),
        Kind::Vector => {
            // a direction goes from -1 to 1 and is shown so even when no surface faces that way; the rest is stretched
            let most = high.abs().max(low.abs());
            let most = if (0.5..=1.001).contains(&most) { 1. } else { most };
            (if low < 0. { -most } else { 0. }, most)
        }
        _ if low >= 0. && high <= 1. => (0., 1.),
        _ => (low.min(0.), high),
    }
}

/// `v.round() as u8`. WHY not that: the x64 processors we build for need not have an instruction for it, so every number is a call into
/// the C runtime, and the one inside the program (`.cargo/config.toml`) is slow at it: 0.2 s for the 25 million numbers of a 4K layer,
/// three times as long as reading it. (Just under a half, not a half: 0.49999997 + 0.5 is 1.)
fn nearest_byte(v: f32) -> u8 {
    const HALF: f32 = 0.5f32.next_down();
    (v + HALF) as u8
}

/// Numbers that are no light, as grey (one a pixel) or colour (three).
pub(super) fn numbers_to_bytes((black, white): (f32, f32), values: &[f32], n: usize) -> Vec<u8> {
    let k = if white > black { 255. / (white - black) } else { 0. };
    let byte = |v: f32| match () {
        _ if v.is_nan() => 0,
        // (all the same: there or not there)
        _ if k == 0. => u8::from(v >= white && v != 0.) * 255,
        _ => nearest_byte((v - black) * k),
    };
    let mut out = Vec::with_capacity(values.len() / n * 4);
    for p in values.chunks_exact(n) {
        out.extend(match p {
            [x, y, z] => [byte(*z), byte(*y), byte(*x), 255],
            _ => [byte(p[0]), byte(p[0]), byte(p[0]), 255],
        });
    }
    out
}

#[cfg(test)]
pub(super) mod tests {
    use std::path::PathBuf;

    use exr::prelude::*;

    use super::{Cancelled, Kind, Request, layers, read, thumbnails};

    pub const ZIP: Encoding = Encoding::SMALL_LOSSLESS;

    /// A part of a file: its name, its size and its channels.
    pub fn part(name: &str, size: (usize, usize), encoding: Encoding, channels: Vec<(&str, FlatSamples)>) -> Layer<AnyChannels<FlatSamples>> {
        let attributes = if name.is_empty() { LayerAttributes::default() } else { LayerAttributes::named(name) };
        let channels = channels.into_iter().map(|(name, samples)| AnyChannel::new(name, samples)).collect();
        Layer::new(size, attributes, encoding, AnyChannels::sort(channels))
    }

    pub fn save(name: &str, shown: IntegerBounds, parts: Vec<Layer<AnyChannels<FlatSamples>>>) -> PathBuf {
        let path = std::env::temp_dir().join(format!("rf-exr-{name}-{}.exr", std::process::id()));
        Image::from_layers(ImageAttributes::new(shown), parts).write().to_file(&path).unwrap();
        path
    }

    fn row(values: &[f32]) -> FlatSamples {
        FlatSamples::F32(values.to_vec())
    }

    fn ask(layer: Option<&str>) -> Request<'_> {
        Request { layer, max_side: 4096, threads: 2, range: None, cancel: None }
    }

    fn names(path: &std::path::Path) -> Vec<(String, String)> {
        layers(path).unwrap().list.into_iter().map(|l| (l.name, l.channels)).collect()
    }

    fn named(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn a_number_becomes_the_nearest_byte() {
        // around every byte and half, a little below black and above white too
        let near = (-6..=520).map(|i| i as f32 / 2.).flat_map(|v| [v.next_down(), v, v.next_up()]);
        let odd = [-0., f32::MIN_POSITIVE, f32::MAX, f32::MIN, f32::INFINITY, f32::NEG_INFINITY, f32::NAN];
        for v in near.chain(odd) {
            assert_eq!(super::nearest_byte(v), v.round() as u8, "{v:?}");
        }
    }

    #[test]
    fn the_layers_are_named_as_in_a_compositing_program() {
        let size = IntegerBounds::from_dimensions((2, 1));
        let v = || row(&[0., 1.]);
        // everything in one part, the way most renderers write it
        let channels = ["R", "G", "B", "A", "Z", "N.X", "N.Y", "N.Z", "diffuse.R", "diffuse.G", "diffuse.B", "ao.Y", "id.mask"];
        let one = save("one-part", size, vec![part("", (2, 1), ZIP, channels.map(|c| (c, v())).to_vec())]);
        let wanted = [("rgba", "RGBA"), ("Z", "Z"), ("N", "XYZ"), ("ao", "Y"), ("diffuse", "RGB"), ("id", "mask")];
        assert_eq!(names(&one), named(&wanted));
        // a part for every layer, each channel with the layer's name before it (Blender)
        let blender = |layer: &str, c: &[&str]| {
            let full: Vec<String> = c.iter().map(|c| format!("ViewLayer.{layer}.{c}")).collect();
            part(&format!("ViewLayer.{layer}"), (2, 1), ZIP, full.iter().map(|c| (c.as_str(), v())).collect())
        };
        let parts = vec![blender("Depth", &["Z"]), blender("Normal", &["X", "Y", "Z"]), blender("Combined", &["R", "G", "B", "A"]), blender("CryptoObject00", &["r", "g", "b", "a"])];
        let many = save("many-parts", size, parts);
        assert_eq!(names(&many), named(&[("Combined", "RGBA"), ("Depth", "Z"), ("Normal", "XYZ"), ("CryptoObject00", "RGBA")]));
        assert_eq!(layers(&many).unwrap().list[3].kind, Kind::Crypto);
        // no finished picture in it: something in colour goes first
        let passes = save("passes", size, vec![part("", (2, 1), ZIP, ["depth.Z", "spec.R", "spec.G", "spec.B"].map(|c| (c, v())).to_vec())]);
        assert_eq!(names(&passes), named(&[("spec", "RGB"), ("depth", "Z")]));
        for (name, kind) in [("CryptoAsset01", Kind::Crypto), ("beauty_cryptoobject00_key_left", Kind::Crypto), ("CryptoAsset", Kind::Colour), ("v02_crypto", Kind::Colour)] {
            assert_eq!(super::kind_by_name(name, 4), kind, "{name}");
        }
        [one, many, passes].iter().for_each(|p| std::fs::remove_file(p).unwrap());
    }

    #[test]
    fn the_keys_of_the_channels_fit_every_kind_of_layer() {
        let v = || row(&[0., 1.]);
        let file = |name: &str, channels: &[&str]| {
            let path = save(name, IntegerBounds::from_dimensions((2, 1)), vec![part("", (2, 1), ZIP, channels.iter().map(|c| (*c, v())).collect())]);
            let list = layers(&path).unwrap().list;
            std::fs::remove_file(path).unwrap();
            list
        };
        let list = file(
            "keys",
            &["R", "G", "B", "A", "N.X", "N.Y", "N.Z", "light.R", "light.G", "light.B", "move.X", "move.Y", "move.Z", "move.W", "uv.U", "uv.V", "id.mask", "crypto00.R", "crypto00.G", "crypto00.B", "crypto00.A"],
        );
        for (layer, keys) in [("rgba", "R0 G1 B2 A3"), ("N", "X0 Y1 Z2 -"), ("light", "R0 G1 B2 -"), ("move", "X0 Y1 Z2 -"), ("uv", "U0 V1 - -"), ("id", "mask0 - - -"), ("crypto00", "- - - -")] {
            let l = list.iter().find(|l| l.name == layer).unwrap();
            let got = ['r', 'g', 'b', 'a'].map(|k| l.channel(k).map_or("-".to_owned(), |(at, name)| format!("{name}{at}")));
            assert_eq!(got.join(" "), keys, "{layer}");
        }
        // the depth, however it is called
        for (n, depth) in ["Z", "Depth.Z", "ViewLayer.Depth.Z", "depth.R", "zdepth"].into_iter().enumerate() {
            let list = file(&format!("depth-{n}"), &["R", "G", "B", depth]);
            assert_eq!(list.iter().map(|l| l.is_depth()).collect::<Vec<_>>(), [false, true], "{depth}");
        }
        let list = file("depth-rgb", &["R", "G", "B", "depth.R", "depth.G", "depth.B"]);
        assert!(list[1].is_depth() && list[1].channel('r') == Some((0, "R".to_owned())) && list[1].channel('g').is_none());
    }

    #[test]
    fn numbers_that_are_no_light_are_shown_so_that_they_can_be_told_apart() {
        let channels = vec![
            ("depth.Z", row(&[0., 1., 2., 3., 1e10])),
            ("N.X", row(&[0., -1., 0., 0., 0.])),
            ("N.Y", row(&[0., 0., 1., 0., 0.])),
            ("N.Z", row(&[1., 0., 0., 1., 1.])),
            ("mask", row(&[0., 0.5, 1., 1., 0.])),
            ("crypto00.R", row(&[3e-9, 7e12, 3e-9, 0., 0.])),
            ("crypto00.G", row(&[1., 1., 1., 0., 0.])),
            ("crypto00.B", row(&[0.; 5])),
            ("crypto00.A", row(&[0.; 5])),
        ];
        let path = save("data", IntegerBounds::from_dimensions((5, 1)), vec![part("", (5, 1), ZIP, channels)]);
        let grey = |ask: &Request| {
            let (d, range) = read(&path, ask).unwrap();
            (d.frames[0].0.data.chunks_exact(4).map(|p| p[0]).collect::<Vec<_>>(), range)
        };
        // the nothing behind the picture (1e10) does not make everything before it black
        assert_eq!(grey(&ask(Some("depth"))), (vec![0, 0, 128, 255, 255], Some((1., 3.))));
        // the range of another frame
        assert_eq!(grey(&Request { range: Some((0., 5.)), ..ask(Some("depth")) }), (vec![0, 51, 102, 153, 255], Some((0., 5.))));
        assert_eq!(grey(&ask(Some("mask"))).0, [0, 128, 255, 255, 0]);
        let normal = read(&path, &ask(Some("N"))).unwrap().0.frames.remove(0).0.data;
        assert_eq!(normal[..12], [255, 128, 128, 255, 128, 128, 0, 255, 128, 255, 128, 255]);
        let objects = read(&path, &ask(Some("crypto00"))).unwrap().0.frames.remove(0).0.data;
        let of = |i: usize| &objects[i * 4..][..4];
        assert!(of(0) == of(2) && of(0) != of(1) && of(3) == [0, 0, 0, 255], "{objects:?}");
        std::fs::remove_file(path).unwrap();
    }

    /// 97 x 61 with a value of its own in every sample, in light, depth and normals.
    fn uneven(name: &str, encoding: Encoding) -> PathBuf {
        let (w, h) = (97, 61);
        let noise = |seed: u32| FlatSamples::F32((0..(w * h) as u32).map(|i| ((i * 7919 + seed * 104_729) % 1009) as f32 / 1009.).collect());
        let channels = ["R", "G", "B", "Z", "N.X", "N.Y", "N.Z"].into_iter().zip(1..).map(|(c, i)| (c, noise(i))).collect();
        save(name, IntegerBounds::from_dimensions((w, h)), vec![part("", (w, h), encoding, channels)])
    }

    #[test]
    fn a_smaller_picture_is_the_same_with_one_thread_and_with_many() {
        for (name, encoding) in [("lines", Encoding { compression: Compression::ZIP1, ..ZIP }), ("tiles", Encoding { blocks: Blocks::Tiles((16, 16).into()), ..ZIP })] {
            let path = uneven(name, encoding);
            for layer in ["rgb", "Z", "N"] {
                for max_side in [10, 40, 97, 4000] {
                    let with = |threads| read(&path, &Request { max_side, threads, ..ask(Some(layer)) }).unwrap();
                    let (one, range) = with(1);
                    let side = max_side.min(97);
                    assert_eq!((one.frames[0].0.width, one.width, one.height), (side, 97, 61));
                    for _ in 0..5 {
                        let many = with(8);
                        assert!(many.0.frames[0].0.data == one.frames[0].0.data && many.1 == range, "{name} {layer} {max_side}");
                    }
                }
            }
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn a_layer_too_large_for_the_memory_is_made_smaller() {
        use super::{LIMIT, MAX_SIZE, room_for};
        let k8 = (8192, 8192);
        // what fits keeps its size
        assert_eq!(room_for(Kind::Colour, k8, 8192), (k8, 0));
        assert_eq!(room_for(Kind::Depth, k8, 8192), (k8, 1));
        assert_eq!(room_for(Kind::Vector, (8192, 4320), 8192), ((8192, 4320), 3));
        assert_eq!(room_for(Kind::Vector, (3840, 2160), 1920), ((1920, 1080), 3));
        // what does not is as large as the room allows, in the same shape
        for (kind, size, max_side) in [
            (Kind::Vector, k8, 8192),
            (Kind::Vector, (8000, 8192), u32::MAX),
            (Kind::Colour, (10_000, 10_000), 8192),
            (Kind::Colour, (12_000, 12_000), u32::MAX),
            (Kind::Grey, (20_000, 15_000), u32::MAX),
        ] {
            let ((w, h), kept) = room_for(kind, size, max_side);
            let part = (w as usize * h as usize * 4 * kept) as f64 / LIMIT as f64;
            assert!((0.99..=1.).contains(&part), "{kind:?} {size:?}: {w} x {h}, {part}");
            assert!((f64::from(w) / f64::from(h) - f64::from(size.0) / f64::from(size.1)).abs() < 0.001, "{kind:?} {size:?}: {w} x {h}");
        }
        // the largest sizes that are not taken for damage
        for size in [(MAX_SIZE, MAX_SIZE), (MAX_SIZE, 1), (1, MAX_SIZE)] {
            for kind in [Kind::Colour, Kind::Crypto, Kind::Vector, Kind::Depth, Kind::Grey] {
                let ((w, h), kept) = room_for(kind, size, u32::MAX);
                assert!(w > 0 && h > 0 && w as usize * h as usize * 4 * kept.max(1) <= LIMIT, "{kind:?} {size:?}: {w} x {h}");
            }
        }
    }

    #[test]
    fn a_smaller_picture_is_the_mean_of_the_light() {
        // white beside black: half the light is 188 on the screen, not 128
        let checks = FlatSamples::F32((0..64).map(|i| ((i + i / 8) % 2) as f32).collect());
        let path = save("checks", IntegerBounds::from_dimensions((8, 8)), vec![part("", (8, 8), ZIP, vec![("R", checks.clone()), ("G", checks.clone()), ("B", checks)])]);
        let small = read(&path, &Request { max_side: 4, ..ask(None) }).unwrap().0.frames.remove(0).0;
        assert_eq!((small.width, small.height), (4, 4));
        assert!(small.data.chunks_exact(4).all(|p| p == [188, 188, 188, 255]), "{:?}", small.data);
        std::fs::remove_file(path).unwrap();
        // a lamp far brighter than white, one of four samples, counts as white: a quarter of the light, or a quarter of the pixel where
        // nothing is behind it. White that covers a half of its sample covers an eighth, and so does a glow as bright without an alpha
        for (lamp, alpha, shown, file_alpha) in [
            (50., 1., [137, 137, 137, 255], None),
            (50., 0.5, [255, 255, 255, 64], Some(32)),
            (0.5, 0.5, [255, 255, 255, 32], None),
            (0.5, 0., [255, 255, 255, 32], Some(0)),
        ] {
            let one = |v: f32, rest: f32| row(&[v, rest, rest, rest]);
            let rest = if alpha == 1. { 1. } else { 0. };
            let path = save("lamp", IntegerBounds::from_dimensions((2, 2)), vec![part("", (2, 2), ZIP, vec![("R", one(lamp, 0.)), ("G", one(lamp, 0.)), ("B", one(lamp, 0.)), ("A", one(alpha, rest))])]);
            let read = read(&path, &Request { max_side: 1, ..ask(None) }).unwrap().0;
            assert_eq!((&read.frames[0].0.data[..], read.file_alpha), (&shown[..], file_alpha.map(|a| vec![a])));
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn every_layer_gets_its_thumbnail() {
        let path = uneven("thumbnails", ZIP);
        let mut got = Vec::new();
        thumbnails(&path, 24, 2, None, |i, b| got.push((i, b.width, b.height, b.data.len()))).unwrap();
        got.sort_unstable();
        assert_eq!(got, [0, 1, 2].map(|i| (i, 24, 15, 24 * 15 * 4)));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_picture_given_up_or_not_finished_is_an_error() {
        let path = uneven("unfinished", ZIP);
        let given_up = std::sync::atomic::AtomicBool::new(true);
        let e = read(&path, &Request { cancel: Some(&given_up), ..ask(None) }).err().unwrap();
        assert!(e.is::<Cancelled>());
        assert!(thumbnails(&path, 24, 2, Some(&given_up), |_, _| panic!("nobody wants it")).unwrap_err().is::<Cancelled>());

        // still being written: the end is missing, wherever the writer is just now
        let whole = std::fs::read(&path).unwrap();
        for len in [0, 3, 100, whole.len() / 2, whole.len() - 1] {
            std::fs::write(&path, &whole[..len]).unwrap();
            for threads in [1, 4] {
                assert!(read(&path, &Request { threads, ..ask(None) }).is_err(), "{len} bytes");
            }
        }
        // or the table of the strips' places, which is written last
        let first = (0..whole.len() - 8).find(|&i| u64::from_le_bytes(whole[i..i + 8].try_into().unwrap()) == (i + 4 * 8) as u64).expect("the table");
        let mut empty = whole.clone();
        empty[first + 16..first + 32].fill(0);
        std::fs::write(&path, &empty).unwrap();
        assert!(read(&path, &ask(None)).is_err());
        std::fs::write(&path, &whole).unwrap();
        assert!(read(&path, &ask(None)).is_ok());
        std::fs::remove_file(path).unwrap();
    }
}
