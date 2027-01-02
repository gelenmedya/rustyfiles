//! Frames of an OpenEXR sequence for playing, one thread each: a strip is unpacked, its half floats become the screen's bytes by a table,
//! and the rows go into the size the film is shown in. Everything the ordinary reader ([`exr`]) shows as light looks the same here; what
//! is rarer (tiles, whole numbers, subsampled colours) is left to it.
//!
//! Where every layer is a part of its own, only the part that is shown is read from the disk. Where they share one, only the layer that
//! is shown is unpacked, as far as the way they are packed allows it ([`strip`]).

use std::fs::File;
use std::io::{Error, Read, Seek, SeekFrom};
use std::ops::Range;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

use ::exr::block::chunk::Chunk;
use ::exr::meta::{BlockDescription, MetaData};
use ::exr::prelude::{SampleType, f16};

use super::Pass;
use super::rows::{No, Shrink, Small};
use crate::look::decode::{alpha_byte, cover, srgb_byte};
use crate::look::exr::{self, Kind};
use crate::look::strip::{self, Channel, Strip};

/// Where in a file the bytes in memory are from: all of it, or its beginning and a piece behind a gap.
pub(super) struct Place {
    /// What was left out.
    gap: Range<u64>,
    /// How long the file is.
    len: u64,
}

impl Place {
    pub fn whole(len: usize) -> Place {
        Place { gap: 0..0, len: len as u64 }
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    /// The bytes, to be read like the file they are from.
    pub fn file<'a>(&'a self, bytes: &'a [u8]) -> Pieces<'a> {
        Pieces { bytes, of: self, at: 0 }
    }
}

#[derive(Clone)]
pub(super) struct Pieces<'a> {
    bytes: &'a [u8],
    of: &'a Place,
    at: u64,
}

impl Pieces<'_> {
    pub fn file_len(&self) -> u64 {
        self.of.len()
    }

    /// `len` bytes from `at` on, where they lie. `None`: they are not all here.
    fn bytes_at(&self, at: u64, len: usize) -> Option<&[u8]> {
        let Range { start, end } = self.of.gap;
        let at = if at < start { at } else { at.checked_sub(end - start).filter(|at| *at >= start)? };
        let at = usize::try_from(at).ok()?;
        self.bytes.get(at..at.checked_add(len)?)
    }

    /// The packed bytes of the strip at `at`, if it is the one of this part and this line.
    fn strip_at(&self, at: u64, part: Option<usize>, line: i64) -> Option<&[u8]> {
        let number = |i: u64| self.bytes_at(at.checked_add(i * 4)?, 4)?.first_chunk().map(|b| i32::from_le_bytes(*b));
        // (the number of the part is there only in a file with several)
        let before = u64::from(part.is_some());
        if part.is_some_and(|part| number(0).map(i64::from) != Some(part as i64)) || i64::from(number(before)?) != line {
            return None;
        }
        let len = usize::try_from(number(before + 1)?).ok()?;
        self.bytes_at(at.checked_add((before + 2) * 4)?, len)
    }
}

impl Read for Pieces<'_> {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        let Range { start, end } = self.of.gap;
        let from = match self.at {
            at if at < start => &self.bytes[at as usize..start as usize],
            at if at < end => return Err(Error::other("a piece of the file that was left out")),
            at => self.bytes.get((at - (end - start)) as usize..).unwrap_or(&[]),
        };
        let n = from.len().min(into.len());
        into[..n].copy_from_slice(&from[..n]);
        self.at += n as u64;
        Ok(n)
    }
}

impl Seek for Pieces<'_> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let at = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
            SeekFrom::End(by) => self.of.len.checked_add_signed(by),
        };
        self.at = at.ok_or_else(|| Error::other("before the file"))?;
        Ok(self.at)
    }
}

/// Whether a file that begins so has several parts. (It says so in one bit behind the mark of the format.)
pub(super) fn in_parts(start: &[u8]) -> bool {
    start.starts_with(&[0x76, 0x2F, 0x31, 0x01]) && start.get(5).is_some_and(|b| b & 0x10 != 0)
}

/// Reads of a file in parts only the one with the layer that is shown; `start` is what has been read of it already.
///
/// WHY: a 4K render with twenty layers has 300 MB a frame, and one layer 15 of them. No disk gives 24 such files a second.
///
/// The answer is what has been read by then and no place when the rest is needed too: the header is not understood (all of the file tells
/// what is wrong with it), or it has no such layer.
pub(super) fn read_part(file: &mut File, len: u64, mut start: Vec<u8>, pass: Option<&Pass>) -> std::io::Result<(Vec<u8>, Option<Place>)> {
    /// Enough for the header and the table of a few dozen parts.
    const HEAD: u64 = 1 << 20;
    file.by_ref().take(HEAD.saturating_sub(start.len() as u64)).read_to_end(&mut start)?;
    let all = Place { gap: 0..0, len };
    let found = || -> Option<(u64, Range<u64>)> {
        let mut head = all.file(&start);
        let meta = exr::header_of(&mut head).ok()?;
        let behind = head.stream_position().ok()?;
        let part = layer(&meta, pass)?.part;
        let mut strips = |part: usize| {
            head.seek(SeekFrom::Start(behind)).ok()?;
            exr::table(&meta, part, &mut head, len).ok()
        };
        let mine = strips(part)?;
        let (from, last) = (*mine.iter().min()?, *mine.iter().max()?);
        // (where the last strip ends is where the next one of another part begins)
        let others: Option<Vec<Vec<u64>>> = (0..meta.headers.len()).map(strips).collect();
        let to = others?.into_iter().flatten().filter(|at| *at > last).min().unwrap_or(len);
        let tables = behind + meta.headers.iter().map(|h| h.chunk_count as u64 * 8).sum::<u64>();
        Some((tables, from..to))
    };
    let Some((tables, mine)) = found().filter(|(tables, mine)| *tables <= mine.start && mine.end - mine.start <= super::MAX_FILE) else { return Ok((start, None)) };
    start.truncate(tables as usize);
    start.reserve_exact((mine.end - mine.start) as usize);
    file.seek(SeekFrom::Start(mine.start))?;
    file.by_ref().take(mine.end - mine.start).read_to_end(&mut start)?;
    Ok((start, Some(Place { gap: tables..mine.start, len })))
}

/// All there is to know about a half float, by its bits: there are only 65,536 of them.
struct Halves {
    light: Vec<f32>,
    /// The screen's byte for so much light, and the byte of an alpha.
    screen: Vec<u8>,
    alpha: Vec<u8>,
}

static HALVES: LazyLock<Halves> = LazyLock::new(|| {
    let light: Vec<f32> = (0..=u16::MAX).map(|b| f16::from_bits(b).to_f32()).collect();
    let screen = light.iter().map(|v| srgb_byte(*v)).collect();
    let alpha = light.iter().map(|v| alpha_byte(*v)).collect();
    Halves { light, screen, alpha }
});

/// A channel's samples in one row, as they lie in the unpacked strip.
#[derive(Clone, Copy)]
enum Samples<'a> {
    Half(&'a [[u8; 2]]),
    Float(&'a [[u8; 4]]),
}

impl Samples<'_> {
    fn light(self, x: usize) -> f32 {
        match self {
            Samples::Half(s) => HALVES.light[usize::from(u16::from_ne_bytes(s[x]))],
            Samples::Float(s) => f32::from_ne_bytes(s[x]),
        }
    }

    /// Writes this channel's bytes into place `at` of every pixel.
    fn put(self, to: &mut [[u8; 4]], at: usize, half: &[u8], float: impl Fn(f32) -> u8) {
        match self {
            Samples::Half(s) => {
                let half: &[u8; 1 << 16] = half.try_into().expect("a byte for every half float");
                to.iter_mut().zip(s).for_each(|(p, b)| p[at] = half[usize::from(u16::from_ne_bytes(*b))]);
            }
            Samples::Float(s) => to.iter_mut().zip(s).for_each(|(p, b)| p[at] = float(f32::from_ne_bytes(*b))),
        }
    }
}

/// One row as BGRA; whether no pixel of it is transparent, and whether one has another alpha in the file than it is shown with.
fn row(to: &mut [[u8; 4]], colours: [Samples; 3], alpha: Option<Samples>) -> (bool, bool) {
    let tables = &*HALVES;
    for (at, c) in [2, 1, 0].into_iter().zip(colours) {
        c.put(to, at, &tables.screen, srgb_byte);
    }
    let Some(alpha) = alpha else {
        to.iter_mut().for_each(|p| p[3] = 255);
        return (true, false);
    };
    alpha.put(to, 3, &tables.alpha, alpha_byte);
    if to.iter().fold(255, |least, p| least & p[3]) == 255 {
        return (true, false);
    }
    // The colours in the file are multiplied by the alpha, the ones on the screen are not. (Where nothing is, nothing has to be done, and
    // in most rows with an alpha that is nearly everywhere.)
    let (mut opaque, mut glows) = (true, false);
    for (x, p) in to.iter_mut().enumerate() {
        if *p != [0; 4] && !(alpha.light(x) >= 1.) {
            let [r, g, b] = colours.map(|c| c.light(x));
            let a = cover([r, g, b, alpha.light(x)]);
            let k = if a > 0. { 1. / a } else { 1. };
            let shown = alpha_byte(a);
            glows |= shown != p[3];
            *p = [srgb_byte(b * k), srgb_byte(g * k), srgb_byte(r * k), shown];
        }
        opaque &= p[3] == 255;
    }
    (opaque, glows)
}

/// One row of numbers that are no light, black and white being those of `range`; `half` has the byte of every half float.
fn row_of_numbers(to: &mut [[u8; 4]], numbers: &[Samples], range: (f32, f32), half: &[u8]) {
    // (grey, or red, green and blue; a direction of two numbers has none for the blue)
    let places: &[usize] = if numbers.len() == 1 { &[0] } else { &[2, 1, 0] };
    for (i, &at) in places.iter().enumerate() {
        match numbers.get(i) {
            Some(Samples::Float(s)) => {
                let numbers: Vec<f32> = s.iter().map(|b| f32::from_ne_bytes(*b)).collect();
                let bytes = exr::numbers_to_bytes(range, &numbers, 1);
                to.iter_mut().zip(bytes.as_chunks::<4>().0).for_each(|(p, b)| p[at] = b[0]);
            }
            Some(half_floats) => half_floats.put(to, at, half, |_| 0),
            None => to.iter_mut().for_each(|p| p[at] = half[0]),
        }
    }
    to.iter_mut().for_each(|p| *p = if numbers.len() == 1 { [p[0], p[0], p[0], 255] } else { [p[0], p[1], p[2], 255] });
}

/// One row of a Cryptomatte: two objects' numbers, and how much of the pixel each covers.
fn row_of_objects(to: &mut [[u8; 4]], s: [Samples; 4]) {
    // (an object is many pixels wide: its colour is made once for all of them)
    let mut last = [(0f32, [0f32; 3]); 2];
    for (x, p) in to.iter_mut().enumerate() {
        let mut light = [0f32; 3];
        for (i, last) in last.iter_mut().enumerate() {
            let (id, covers) = (s[i * 2].light(x), s[i * 2 + 1].light(x).clamp(0., 1.));
            if id.to_bits() != last.0.to_bits() {
                *last = (id, exr::object_colour(id));
            }
            light.iter_mut().zip(last.1).for_each(|(sum, c)| *sum += c * covers);
        }
        *p = [srgb_byte(light[2]), srgb_byte(light[1]), srgb_byte(light[0]), 255];
    }
}

/// Which part of a file the picture is in, what it shows, and where in a row its channels are.
struct Plan {
    part: usize,
    kind: Kind,
    /// The bytes before the channel in one pixel, and what it holds.
    picks: Vec<(usize, SampleType)>,
    /// The same channels by their numbers in the part.
    wanted: Vec<usize>,
    bytes_per_pixel: usize,
}

/// The size of the picture, and whether [`read`] can read it. `None`: the file has no such layer.
pub(super) fn facts(mut file: Pieces, pass: Option<&Pass>) -> Result<Option<((u32, u32), bool)>, No> {
    let meta = exr::header_of(&mut file).map_err(|_| No::Broken)?;
    let Some(layer) = layer(&meta, pass) else { return if pass.is_some() { Ok(None) } else { Err(No::Broken) } };
    let size = exr::shown_size(&meta.headers[layer.part]).map_err(|_| No::Broken)?;
    Ok(Some((size, plan(&meta, pass).is_ok())))
}

/// The layer that is asked for, by its name: another frame may have its layers in another order.
fn layer(meta: &MetaData, pass: Option<&Pass>) -> Option<exr::Layer> {
    let mut layers = exr::list(&meta.headers).into_iter();
    match pass {
        Some(pass) => layers.find(|l| l.name == pass.layer),
        // (a file with nothing but named layers is a picture too: the first of them)
        None => layers.next(),
    }
}

fn plan(meta: &MetaData, pass: Option<&Pass>) -> Result<Plan, No> {
    let layer = layer(meta, pass).ok_or(No::Broken)?;
    let part = &meta.headers[layer.part];
    let fits = match layer.kind {
        Kind::Colour => matches!(layer.picks.len(), 1 | 3 | 4),
        Kind::Crypto => layer.picks.len() == 4,
        // (without a range of its own for the whole film it has to be found in every picture)
        Kind::Depth | Kind::Vector | Kind::Grey => pass.is_some_and(|p| p.range.is_some()),
    };
    if !fits || !matches!(part.blocks, BlockDescription::ScanLines) || part.deep {
        return Err(No::NotThisWay);
    }
    let mut before = 0;
    let channels: Vec<(usize, SampleType, bool)> = part
        .channels
        .list
        .iter()
        .map(|c| {
            let at = before;
            before += c.sample_type.bytes_per_sample();
            (at, c.sample_type, (c.sampling.0, c.sampling.1) == (1, 1))
        })
        .collect();
    let picks: Vec<(usize, SampleType)> = layer.picks.iter().map(|&i| (channels[i].0, channels[i].1)).collect();
    let usual = channels.iter().all(|c| c.2) && picks.iter().all(|p| p.1 != SampleType::U32);
    if usual { Ok(Plan { part: layer.part, kind: layer.kind, picks, wanted: layer.picks, bytes_per_pixel: before }) } else { Err(No::NotThisWay) }
}

pub(super) fn read(mut file: Pieces, pass: Option<&Pass>, max_side: u32, unwanted: &AtomicBool) -> Result<Small, No> {
    let len = file.file_len();
    let meta = exr::header_of(&mut file).map_err(|_| No::Broken)?;
    let Plan { part: number, kind, picks, wanted, bytes_per_pixel } = plan(&meta, pass)?;
    let range = pass.and_then(|p| p.range).unwrap_or((0., 1.));
    let numbers: Vec<u8> = match kind {
        Kind::Colour | Kind::Crypto => vec![],
        _ => exr::numbers_to_bytes(range, &HALVES.light, 1).into_iter().step_by(4).collect(),
    };
    let part = &meta.headers[number];
    let (w, h) = exr::shown_size(part).map_err(|_| No::Broken)?;
    exr::block_bytes(part).map_err(|_| No::Broken)?;
    let strips = exr::table(&meta, number, &mut file, len).map_err(|_| No::Broken)?;

    // the file's rows and columns as they lie in the picture: a crop leaves some of it empty, an overscan has more than it
    let (data, shown) = (part.own_attributes.layer_position, part.shared_attributes.display_window.position);
    let (left, top) = (i64::from(data.0) - i64::from(shown.0), i64::from(data.1) - i64::from(shown.1));
    let wide = part.layer_size.0;
    let from = (-left).clamp(0, wide as i64) as usize;
    let to = (i64::from(w) - left).clamp(from as i64, wide as i64) as usize;
    let at = left.clamp(0, i64::from(w)) as usize;
    let nothing = [0, 0, 0, if kind == Kind::Colour && picks.len() == 4 { 0 } else { 255 }];
    let mut empty = vec![nothing; w as usize];
    if !numbers.is_empty() {
        // (a place without numbers has the number 0, as in the usual reader)
        row_of_numbers(&mut empty, &vec![Samples::Half(&vec![[0; 2]; w as usize]); picks.len()], range, &numbers);
    }
    let full = to - from == w as usize;

    let mut small = Shrink::new((w, h), max_side);
    let mut line = empty.clone();
    let mut alphas: Vec<u8> = Vec::new();
    let mut next = 0i64;
    let lines = part.compression.scan_lines_per_block();
    let channels: Vec<Channel> = part.channels.list.iter().map(|c| Channel { name: c.name.to_string(), kind: c.sample_type, quantize_linearly: c.quantize_linearly }).collect();
    let (mut room, mut alone) = (None, Vec::new());
    for (i, strip) in strips.into_iter().enumerate() {
        if unwanted.load(Ordering::Relaxed) {
            return Err(No::Broken);
        }
        let y = top + (i * lines) as i64;
        if y >= i64::from(h) || y + lines as i64 <= 0 {
            continue;
        }
        let high = lines.min(part.layer_size.1.saturating_sub(i * lines));
        let packed = file.strip_at(strip, (meta.headers.len() > 1).then_some(number), i64::from(data.1) + (i * lines) as i64);
        let ask = Strip { compression: part.compression, width: wide, height: high, channels: &channels, wanted: &wanted };
        // the channels that are shown, each by itself, or the whole strip with all of them
        let whole = if packed.and_then(|packed| strip::unpack(packed, &ask, &mut room, &mut alone)).is_some() {
            None
        } else {
            file.seek(SeekFrom::Start(strip)).map_err(|_| No::Broken)?;
            let strip = Chunk::read(&mut file, &meta).map_err(|_| No::Broken)?;
            let strip = crate::look::exr_strips::unpack(strip, &meta).map_err(|_| No::Broken)?;
            if strip.index.layer != number || strip.index.pixel_position.1 != i * lines || strip.index.pixel_size != (wide, high).into() || strip.data.len() != wide * high * bytes_per_pixel {
                return Err(No::NotThisWay);
            }
            Some(strip.data)
        };
        for r in 0..high {
            let y = y + r as i64;
            if y < 0 || y >= i64::from(h) {
                continue;
            }
            while next < y {
                small.row(empty.as_flattened(), nothing[3] == 255);
                next += 1;
            }
            let channel = |i: usize| {
                let (before, kind) = picks[i];
                let len = wide * kind.bytes_per_sample();
                let bytes = match &whole {
                    Some(whole) => &whole[(r * bytes_per_pixel + before) * wide..][..len],
                    None => &alone[i][r * len..][..len],
                };
                match kind {
                    SampleType::F16 => Samples::Half(&bytes.as_chunks().0[from..to]),
                    _ => Samples::Float(&bytes.as_chunks().0[from..to]),
                }
            };
            if kind != Kind::Colour {
                let samples: Vec<Samples> = (0..picks.len()).map(channel).collect();
                let place = &mut line[at..at + (to - from)];
                match samples[..] {
                    [a, b, c, d] if kind == Kind::Crypto => row_of_objects(place, [a, b, c, d]),
                    _ => row_of_numbers(place, &samples, range, &numbers),
                }
                small.row(line.as_flattened(), true);
                next += 1;
                continue;
            }
            let colours = if picks.len() == 1 { [channel(0); 3] } else { [0, 1, 2].map(channel) };
            let alpha = (picks.len() > 3).then(|| channel(3));
            let (opaque, glows) = row(&mut line[at..at + (to - from)], colours, alpha);
            if let Some(alpha) = alpha.filter(|_| glows) {
                // (where the file has no pixels there is no alpha either)
                alphas.resize(w as usize, 0);
                alphas[at..].iter_mut().zip(0..to - from).for_each(|(a, x)| *a = alpha_byte(alpha.light(x)));
            }
            small.row_with(line.as_flattened(), opaque && (full || nothing[3] == 255), glows.then_some(&alphas[..]));
            next += 1;
        }
    }
    while next < i64::from(h) {
        small.row(empty.as_flattened(), nothing[3] == 255);
        next += 1;
    }
    small.finish().ok_or(No::Broken)
}

#[cfg(test)]
mod tests {
    use ::exr::prelude::*;

    use super::*;
    use crate::look::exr::tests::{ZIP, part, save};
    use crate::look::exr::{Request, read_in};

    const SIZE: (usize, usize) = (97, 61);

    /// Values of every kind there is in a render: dark, bright, beyond white, below zero.
    fn noise(seed: u32, most: f32) -> Vec<f32> {
        (0..(SIZE.0 * SIZE.1) as u32).map(|i| ((i * 7919 + seed * 104_729) % 1009) as f32 / 1009. * most - 0.05).collect()
    }

    fn half(v: Vec<f32>) -> FlatSamples {
        FlatSamples::F16(v.into_iter().map(f16::from_f32).collect())
    }

    /// With an alpha the colours are multiplied by it, as in every render.
    fn channels(names: &'static str, kind: fn(Vec<f32>) -> FlatSamples) -> Vec<(&'static str, FlatSamples)> {
        let alpha: Vec<f32> = noise(9, 1.5).into_iter().map(|a| a.clamp(0., 1.)).collect();
        let one = |i: usize| match &names[i..=i] {
            "A" => ("A", kind(alpha.clone())),
            c if names.contains('A') => (["R", "G", "B"]["RGB".find(c).unwrap()], kind(noise(i as u32, 2.).iter().zip(&alpha).map(|(v, a)| v * a).collect())),
            c => (["R", "G", "B", "Y"]["RGBY".find(c).unwrap()], kind(noise(i as u32, 2.))),
        };
        (0..names.len()).map(one).collect()
    }

    fn file(name: &str, shown: IntegerBounds, parts: Vec<Layer<AnyChannels<FlatSamples>>>) -> Vec<u8> {
        let path = save(&format!("film-{name}"), shown, parts);
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        bytes
    }

    fn film(bytes: &[u8], max_side: u32) -> std::result::Result<Small, No> {
        film_of(bytes, None, max_side)
    }

    fn film_of(bytes: &[u8], pass: Option<&Pass>, max_side: u32) -> std::result::Result<Small, No> {
        super::read(Place::whole(bytes.len()).file(bytes), pass, max_side, &AtomicBool::new(false))
    }

    fn facts(bytes: &[u8]) -> std::result::Result<Option<((u32, u32), bool)>, No> {
        super::facts(Place::whole(bytes.len()).file(bytes), None)
    }

    /// The film's picture is, byte for byte, the one that is shown when it stands.
    fn same_as_standing(what: &str, bytes: &[u8]) {
        let still = read_in(bytes, &Request { layer: None, max_side: 4096, threads: 1, range: None, cancel: None }).unwrap().0;
        let film = film(bytes, 4096).unwrap_or_else(|e| panic!("{what}: {e:?}"));
        assert_eq!(film.size, (still.width, still.height), "{what}");
        let (a, b) = (&film.pixels.data, &still.frames[0].0.data);
        let differs = a.chunks(4).zip(b.chunks(4)).position(|(a, b)| a != b && (a[3], b[3]) != (0, 0));
        assert!(a.len() == b.len() && differs.is_none(), "{what}: at {differs:?}");
        assert_eq!(film.see_through, b.chunks(4).any(|p| p[3] < 255), "{what}");
        assert!(film.file_alpha == still.file_alpha, "{what}: the alphas of the file");
        assert_eq!(facts(bytes), Ok(Some((film.size, true))), "{what}");
    }

    /// A strip that says it unpacks to terabytes: before `exr_strips` such a frame ended the program.
    #[test]
    fn a_strip_that_asks_for_terabytes_is_a_damaged_frame() {
        let encoding = Encoding { compression: Compression::DWAA(None), ..ZIP };
        let good = file("terabytes", IntegerBounds::from_dimensions(SIZE), vec![part("", SIZE, encoding, channels("RGB", half))]);
        assert!(film(&good, 64).is_ok());
        let mut head = std::io::Cursor::new(&good[..]);
        let meta = exr::header_of(&mut head).unwrap();
        let first = exr::table(&meta, 0, &mut head, good.len() as u64).unwrap()[0] as usize;
        // (its line and its length come first, then a version and the sizes)
        let mut bad = good;
        bad[first + 16..][..8].copy_from_slice(&(1u64 << 44).to_le_bytes());
        assert!(matches!(film(&bad, 64), Err(No::Broken)));
    }

    /// The width in the header is what a strip is measured by, so it has to be refused before anything is unpacked.
    #[test]
    fn a_header_that_asks_for_terabytes_is_a_damaged_frame() {
        for compression in [Compression::DWAA(None), Compression::DWAB(None), Compression::PIZ] {
            let encoding = Encoding { compression, ..ZIP };
            let mut bytes = file("wide", IntegerBounds::from_dimensions(SIZE), vec![part("", SIZE, encoding, channels("RGB", half))]);
            assert!(film(&bytes, 64).is_ok());
            let name = b"dataWindow\0box2i\0";
            let window = bytes.windows(name.len()).position(|w| w == name).unwrap() + name.len() + 4;
            bytes[window + 8..][..4].copy_from_slice(&(1i32 << 29).to_le_bytes());
            assert!(matches!(film(&bytes, 64), Err(No::Broken)), "{compression:?}");
        }
    }

    #[test]
    fn a_frame_plays_as_it_stands() {
        let whole = IntegerBounds::from_dimensions(SIZE);
        use Compression::*;
        for compression in [Uncompressed, RLE, ZIP1, ZIP16, PIZ, PXR24, B44, B44A, DWAA(None), DWAB(None)] {
            for names in ["RGB", "RGBA", "Y"] {
                let encoding = Encoding { compression, ..ZIP };
                for (kind, make) in [("half", half as fn(_) -> _), ("float", FlatSamples::F32 as fn(_) -> _)] {
                    let bytes = file("kinds", whole, vec![part("", SIZE, encoding, channels(names, make))]);
                    same_as_standing(&format!("{compression:?} {names} {kind}"), &bytes);
                }
            }
        }
        // a glow: colour where the alpha is nothing, or less than the colour
        for alpha in [vec![0.; SIZE.0 * SIZE.1], noise(9, 0.3)] {
            let mut glow = channels("RGB", half);
            glow.push(("A", half(alpha)));
            same_as_standing("a glow", &file("glow", whole, vec![part("", SIZE, ZIP, glow)]));
        }
        // other layers and other channels between the ones that are shown
        let mut many = channels("RGBA", half);
        many.extend([("Z", FlatSamples::F32(noise(20, 50.))), ("N.X", half(noise(21, 1.))), ("AO", half(noise(22, 1.)))]);
        same_as_standing("among other channels", &file("many", whole, vec![part("", SIZE, ZIP, many)]));
        let parts = vec![part("depth", SIZE, ZIP, vec![("Z", FlatSamples::F32(noise(3, 9.)))]), part("beauty", SIZE, ZIP, channels("RGB", half))];
        same_as_standing("the second part", &file("parts", whole, parts));
    }

    #[test]
    fn a_crop_and_an_overscan_play_as_they_stand() {
        for (what, corner, shown) in [
            ("crop", (20, 10), IntegerBounds::new((0, 0), (200, 100))),
            ("overscan", (0, 0), IntegerBounds::new((8, 21), (60, 30))),
            ("half outside", (-30, 40), IntegerBounds::new((-5, 10), (90, 77))),
            ("elsewhere", (0, 0), IntegerBounds::new((500, 500), (40, 40))),
        ] {
            for names in ["RGB", "RGBA"] {
                let mut p = part("", SIZE, ZIP, channels(names, half));
                p.attributes.layer_position = corner.into();
                same_as_standing(&format!("{what} {names}"), &file("windows", shown, vec![p]));
            }
        }
    }

    #[test]
    fn a_bright_point_stays_as_bright_as_the_screen_makes_it() {
        // one sample 50 times as bright as white among black ones, four to a pixel: what is left of it is a quarter of white. The mean
        // of the light would be white four times as wide, and the picture would flash when it stops.
        let spot: Vec<f32> = (0..64).map(|i| if i == 0 { 50. } else { 0. }).collect();
        let channels = ["R", "G", "B"].map(|c| (c, half(spot.clone()))).to_vec();
        let bytes = file("spot", IntegerBounds::from_dimensions((8, 8)), vec![part("", (8, 8), ZIP, channels)]);
        let small = film(&bytes, 4).unwrap().pixels;
        assert_eq!((small.width, &small.data[..8]), (4, &[64, 64, 64, 255, 0, 0, 0, 255][..]));
    }

    #[test]
    fn a_glow_keeps_the_alpha_the_file_has() {
        // above, half of white that covers a half; below, the same light covering nothing but in every fourth column a quarter
        let alpha: Vec<f32> = (0..64).map(|i| if i < 32 { 0.5 } else if i % 4 == 0 { 0.25 } else { 0. }).collect();
        let light = || half(vec![0.5; 64]);
        let picture = |alpha| file("alpha", IntegerBounds::from_dimensions((8, 8)), vec![part("", (8, 8), ZIP, vec![("R", light()), ("G", light()), ("B", light()), ("A", alpha)])]);
        let glow = picture(FlatSamples::F32(alpha));
        let lower = |row: [u8; 8]| [[128; 8].repeat(4), row.repeat(4)].concat();
        assert_eq!(film(&glow, 8).unwrap().file_alpha, Some(lower([64, 0, 0, 0, 64, 0, 0, 0])));
        let small = film(&glow, 4).unwrap();
        assert_eq!(small.file_alpha, Some([[128; 4].repeat(2), [32, 0, 32, 0].repeat(2)].concat()));
        assert!(small.pixels.data.chunks(4).all(|p| p == [255, 255, 255, 128]));
        // most renders have no glow, and nothing is kept for them
        assert_eq!(film(&picture(half(vec![0.5; 64])), 8).unwrap().file_alpha, None);
        assert_eq!(film(&picture(half(vec![0.75; 64])), 4).unwrap().file_alpha, None);
    }

    #[test]
    fn what_it_cannot_read_is_left_to_the_usual_reader() {
        let whole = IntegerBounds::from_dimensions(SIZE);
        let tiles = Encoding { blocks: Blocks::Tiles((16, 16).into()), ..ZIP };
        for (what, p) in [
            ("tiles", part("", SIZE, tiles, channels("RGB", half))),
            ("depth", part("", SIZE, ZIP, vec![("Z", FlatSamples::F32(noise(1, 9.)))])),
        ] {
            let bytes = file("rare", whole, vec![p]);
            assert_eq!(film(&bytes, 64).err(), Some(No::NotThisWay), "{what}");
            assert_eq!(facts(&bytes), Ok(Some(((97, 61), false))), "{what}");
        }
    }

    #[test]
    fn a_frame_not_written_to_its_end_is_broken() {
        let bytes = file("cut", IntegerBounds::from_dimensions(SIZE), vec![part("", SIZE, ZIP, channels("RGBA", half))]);
        for len in [0, 3, 100, bytes.len() / 2, bytes.len() - 1] {
            assert_eq!(film(&bytes[..len], 64).err(), Some(No::Broken), "{len} bytes");
        }
        assert_eq!(super::read(Place::whole(bytes.len()).file(&bytes), None, 64, &AtomicBool::new(true)).err(), Some(No::Broken), "given up");
    }

    /// The passes of a render, as one part or each as its own.
    fn passes(apart: bool, encoding: Encoding) -> Vec<Layer<AnyChannels<FlatSamples>>> {
        let signed = |seed| noise(seed, 2.).into_iter().map(|v| v - 1.).collect::<Vec<f32>>();
        let mut far = noise(30, 40.);
        (far[5], far[400], far[4000]) = (1e10, f32::INFINITY, f32::NAN);
        let ids = |seed| noise(seed, 5.).into_iter().map(|v| v.floor() * 1.37e-9).collect::<Vec<f32>>();
        let list = vec![
            ("", channels("RGBA", half)),
            ("diffuse", channels("RGB", half)),
            ("N", vec![("X", half(signed(21))), ("Y", half(signed(22))), ("Z", half(signed(23)))]),
            ("P", vec![("X", FlatSamples::F32(signed(24))), ("Y", FlatSamples::F32(signed(25))), ("Z", FlatSamples::F32(signed(26)))]),
            // (numbers with a fourth channel: it is no alpha, and nothing of it is shown)
            ("light.N", vec![("R", half(signed(36))), ("G", half(signed(37))), ("B", half(signed(38))), ("A", half(noise(39, 1.)))]),
            ("four", vec![("X", half(signed(40))), ("Y", half(signed(41))), ("Z", half(signed(42))), ("W", half(noise(43, 1.)))]),
            ("motion", vec![("X", half(signed(27))), ("Y", half(signed(28)))]),
            ("depth", vec![("Z", FlatSamples::F32(far))]),
            ("ao", vec![("V", half(noise(31, 1.)))]),
            ("crypto00", vec![("R", FlatSamples::F32(ids(32))), ("G", FlatSamples::F32(noise(33, 1.))), ("B", FlatSamples::F32(ids(34))), ("A", FlatSamples::F32(noise(35, 0.5)))]),
        ];
        let full = |layer: &str, channel: &str| if layer.is_empty() { channel.to_owned() } else { format!("{layer}.{channel}") };
        if apart {
            let one = |(layer, c): (&str, Vec<(&'static str, FlatSamples)>)| {
                let c: Vec<(String, FlatSamples)> = c.into_iter().map(|(n, s)| (full(layer, n), s)).collect();
                part(if layer.is_empty() { "rgba" } else { layer }, SIZE, encoding, c.iter().map(|(n, s)| (n.as_str(), s.clone())).collect())
            };
            return list.into_iter().map(one).collect();
        }
        let all: Vec<(String, FlatSamples)> = list.into_iter().flat_map(|(layer, c)| c.into_iter().map(move |(n, s)| (full(layer, n), s))).collect();
        vec![part("", SIZE, encoding, all.iter().map(|(n, s)| (n.as_str(), s.clone())).collect())]
    }

    #[test]
    fn every_pass_plays_as_it_stands() {
        for apart in [false, true] {
            let bytes = file("passes", IntegerBounds::from_dimensions(SIZE), passes(apart, ZIP));
            for layer in ["rgba", "diffuse", "N", "P", "light.N", "four", "motion", "depth", "ao", "crypto00"] {
                let ask = |range| Request { layer: Some(layer), max_side: 4096, threads: 1, range, cancel: None };
                let (still, range) = read_in(&bytes, &ask(None)).unwrap();
                let pass = Pass { layer: layer.into(), range };
                let film = film_of(&bytes, Some(&pass), 4096).unwrap_or_else(|e| panic!("{layer}, apart {apart}: {e:?}"));
                assert_eq!(film.size, (still.width, still.height), "{layer}");
                let differs = film.pixels.data.chunks(4).zip(still.frames[0].0.data.chunks(4)).position(|(a, b)| a != b && (a[3], b[3]) != (0, 0));
                assert_eq!(differs, None, "{layer}, apart {apart}");
            }
            let none = Pass { layer: "volume".into(), range: None };
            assert_eq!(super::facts(Place::whole(bytes.len()).file(&bytes), Some(&none)), Ok(None), "a frame without the pass says so");
        }
    }

    #[test]
    fn a_crop_of_numbers_plays_as_it_stands() {
        let mut parts = passes(false, ZIP);
        parts[0].attributes.layer_position = (20, 10).into();
        let bytes = file("crop-numbers", IntegerBounds::new((0, 0), (200, 100)), parts);
        for layer in ["N", "motion", "ao", "crypto00"] {
            let (still, range) = read_in(&bytes, &Request { layer: Some(layer), max_side: 4096, threads: 1, range: None, cancel: None }).unwrap();
            let film = film_of(&bytes, Some(&Pass { layer: layer.into(), range }), 4096).unwrap();
            assert!(film.pixels.data == still.frames[0].0.data, "{layer}");
        }
    }

    #[test]
    fn of_a_file_in_parts_only_the_one_that_is_shown_is_read() {
        let whole = IntegerBounds::from_dimensions(SIZE);
        let path = save("film-one-part", whole, passes(true, ZIP));
        let bytes = std::fs::read(&path).unwrap();
        assert!(in_parts(&bytes) && !in_parts(&file("film-no-parts", whole, passes(false, ZIP))));
        let of_part = |layer: Option<&Pass>| {
            let mut from = File::open(&path).unwrap();
            let mut start = vec![0; 8];
            from.read_exact(&mut start).unwrap();
            read_part(&mut from, bytes.len() as u64, start, layer).unwrap()
        };
        for layer in [None, Some("diffuse"), Some("N"), Some("crypto00")] {
            let pass = layer.map(|l| Pass { layer: l.into(), range: Some((-1., 1.)) });
            let (piece, place) = of_part(pass.as_ref());
            let place = place.unwrap();
            assert!(piece.len() < bytes.len() / 2, "{layer:?}: {} of {} bytes", piece.len(), bytes.len());
            let got = super::read(place.file(&piece), pass.as_ref(), 4096, &AtomicBool::new(false)).unwrap();
            assert!(got.pixels.data == film_of(&bytes, pass.as_ref(), 4096).unwrap().pixels.data, "{layer:?}");
            // (and what stands is read from the same bytes)
            let ask = Request { layer, max_side: 4096, threads: 2, range: Some((-1., 1.)), cancel: None };
            let still = exr::read_from(place.file(&piece), place.len(), &ask).unwrap().0;
            assert!(still.frames[0].0.data == read_in(&bytes, &ask).unwrap().0.frames[0].0.data, "{layer:?} standing");
        }
        let (all, place) = of_part(Some(&Pass { layer: "volume".into(), range: None }));
        assert!(place.is_none() && bytes.starts_with(&all), "no such layer: what was read is kept for the usual way");
        std::fs::remove_file(path).unwrap();
    }
}
