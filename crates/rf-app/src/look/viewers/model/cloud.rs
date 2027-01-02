//! Clouds of points: laser scans, photogrammetry, robots' sensors. PLY without faces, PCD, LAS, and plain lists (XYZ, PTS).
//!
//! They can be far larger than the memory, so a file is read in pieces, and of a very large one only every second, third or tenth point is kept.
use super::{read_all, mesh::{Point, TooLarge}, ply::{self, Column, Kind}, raster::{Camera, Canvas, Hollow, Picture, Quality, Turn, near, order}};
use anyhow::{Context, Result, bail, ensure};
use rf_win::thumbs::Bgra;
use std::{fs::File, io::{Read, Seek, SeekFrom}, path::Path, sync::{Mutex, atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed}}};

/// The most points kept: 96 MB. More than a screen has pixels.
const MOST: u64 = if cfg!(test) { 60_000 } else { 6_000_000 };
/// In a text the number of points is a guess from its first lines. Where it was far too low, the rest is counted and not kept.
const LIMIT: u64 = MOST/3*4;
/// Read at a time.
const PIECE: u64 = 4 << 20;
/// A file larger than this shows a part of its points first.
const LARGE: u64 = 1 << 30;

#[derive(Clone, Copy)]
struct Dot { at: Point, /// Blue, green, red, and 255: what the picture has too. 0: no such point.
    color: u32 }

/// What the preview looks at: the numbers in the file less `origin` and `centre`, over `extent`.
#[derive(Clone, Copy)]
struct Frame { origin: [f64; 3], up: Up, centre: Point, extent: f32, reach: [f32; 2] }

#[derive(Clone, Copy, PartialEq)]
enum Up { Y, Z, MinusY }

pub struct Cloud {
    pieces: Vec<Vec<Dot>>,
    frame: Frame,
    /// How far a point is from the next one, about.
    apart: f32,
    pub shown: u64,
    /// How many the file has.
    pub all: u64,
    /// More of them can be read.
    pub partial: bool,
}

/// Where the colour comes from.
enum Paint {
    None,
    /// And what one unit is worth.
    Rgb([Column; 3], f64),
    /// Three bytes in one number.
    Packed(Column),
    /// The brightness, from black to white.
    Grey(Column, f64, f64),
    /// A splat: the first term of its colours, and how solid it is before the curve.
    Splat([Column; 3], Column),
}

struct Table {
    /// Text: numbers stand between spaces or commas. Otherwise the bytes of a record.
    size: Option<usize>,
    start: u64,
    /// In text it is only known at the end.
    count: Option<u64>,
    place: [Column; 3],
    /// LAS: what the whole numbers mean.
    scale: Option<([f64; 3], [f64; 3])>,
    paint: Paint,
    up: Option<Up>,
    /// The records of a file that was packed.
    unpacked: Option<Vec<u8>>,
    /// The colours are fractions: from 0 to 1, unless there is a larger one.
    shares: bool,
}

const fn word(at: usize) -> Column { Column { at, kind: Kind::F64, big: false } }

fn is_space(b: u8) -> bool { matches!(b, b' ' | b'\t' | b',' | b';' | b'\r') }

/// The numbers at the start of a line of text.
fn numbers<'a>(line: &[u8], into: &'a mut [f64; 32]) -> &'a [f64] {
    let mut n = 0;
    for word in line.split(|&b| is_space(b)).filter(|w| !w.is_empty()).take(into.len()) {
        let Some(v) = std::str::from_utf8(word).ok().and_then(|w| w.parse().ok()) else { break };
        into[n] = v;
        n += 1;
    }
    &into[..n]
}

/// Whether the start of a file is a list of points, and not of atoms, dates or anything else with that name.
pub fn is_list(head: &[u8]) -> bool { list(head).is_some() }

fn list(head: &[u8]) -> Option<Table> {
    // (the last line may be cut off)
    let whole = head.iter().rposition(|&b| b == b'\n').map_or(head, |i| &head[..i]);
    let (mut least, mut lines, mut other) = (usize::MAX, 0, 0);
    // whether the three numbers from here on are all whole and fit in a byte, and one is more than 1
    let (mut bytes, mut more) = ([true; 32], [false; 32]);
    for line in whole.split(|&b| b == b'\n').take(500) {
        let mut into = [0.; 32];
        let n = numbers(line, &mut into);
        if n.len() < 3 { if !line.iter().all(|&b| is_space(b)) { other += 1; } continue; }
        lines += 1;
        least = least.min(n.len());
        for (i, &v) in n.iter().enumerate() { bytes[i] &= v.fract() == 0. && (0. ..=255.).contains(&v); more[i] |= v > 1.; }
    }
    // (a number of points and a line of names come first in some)
    if lines == 0 || other > 3 + lines/50 { return None; }
    let color = [least.saturating_sub(3), 3].into_iter().find(|&at| at >= 3 && at+3 <= least && (at..at+3).all(|i| bytes[i]) && (at..at+3).any(|i| more[i]));
    let paint = match color {
        Some(at) => Paint::Rgb([word(at),word(at+1),word(at+2)], 1.),
        None if least == 4 => Paint::Grey(word(3), 0., 0.),
        None => Paint::None,
    };
    Some(Table { size: None, start: 0, count: None, place: [word(0),word(1),word(2)], scale: None, paint, up: Some(Up::Z), unpacked: None, shares: false })
}

fn ply(head: &[u8]) -> Result<Table> {
    let header = ply::Header::read(head)?;
    let (points, start) = header.points().context("points")?;
    let paint = if let (Some(dc), Some(solid)) = (points.three([&["f_dc_0"],&["f_dc_1"],&["f_dc_2"]]), points.column(&["opacity"])) {
        Paint::Splat(dc, solid)
    } else if let Some(c) = points.three([&["red","r","diffuse_red"],&["green","g","diffuse_green"],&["blue","b","diffuse_blue"]]) {
        Paint::Rgb(c, 0.)
    } else if let Some(c) = points.column(&["intensity","scalar_Intensity","scalar_intensity","reflectance"]) { Paint::Grey(c, 0., 0.) } else { Paint::None };
    let up = matches!(paint, Paint::Splat(..)).then_some(Up::MinusY);
    Ok(Table { size: (!header.text).then_some(points.size), start: start as u64, count: Some(points.count), place: points.place().context("x")?, scale: None, paint, up, unpacked: None, shares: false })
}

fn pcd(head: &[u8], file: &mut File, closed: &AtomicBool) -> Result<Table> {
    let (mut names, mut sizes, mut kinds, mut counts) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut start, mut count) = (0, 0);
    for line in head.split_inclusive(|&b| b == b'\n') {
        start += line.len();
        let line = String::from_utf8_lossy(line);
        let mut words = line.split_whitespace();
        let first = words.next().unwrap_or_default();
        let whole = |words: std::str::SplitWhitespace| words.map(|w| w.parse::<usize>()).collect::<Result<Vec<_>,_>>();
        match first {
            "FIELDS" => names = words.map(str::to_string).collect(),
            "SIZE" => sizes = whole(words)?,
            "TYPE" => kinds = words.map(str::to_string).collect(),
            "COUNT" => counts = whole(words)?,
            "POINTS" => count = words.next().context("points")?.parse::<u64>()?,
            "DATA" => {
                let (text, packed) = match words.next() { Some("ascii") => (true, false), Some("binary") => (false, false), Some("binary_compressed") => (false, true), _ => bail!("data") };
                let mut at = 0usize;
                let mut columns = Vec::new();
                for (i, name) in names.iter().enumerate() {
                    let size = *sizes.get(i).context("size")?;
                    let many = counts.get(i).copied().unwrap_or(1);
                    let kind = match (kinds.get(i).context("type")?.as_str(), size) {
                        ("F",4) => Kind::F32, ("F",8) => Kind::F64, ("U",1) => Kind::U8, ("U",2) => Kind::U16, ("U",4) => Kind::U32,
                        ("I",1) => Kind::I8, ("I",2) => Kind::I16, ("I",4) => Kind::I32, _ => Kind::U8,
                    };
                    columns.push((name.as_str(), Column { at, kind, big: false }));
                    at = at.checked_add(if text { many } else { size.checked_mul(many).context("size")? }).context("size")?;
                }
                let find = |name: &str| columns.iter().find(|c| c.0 == name).map(|c| c.1);
                let place = [find("x").context("x")?, find("y").context("y")?, find("z").context("z")?];
                let paint = if let Some(c) = find("rgb").or_else(|| find("rgba")) { Paint::Packed(c) }
                    else if let Some(c) = find("intensity") { Paint::Grey(c, 0., 0.) } else { Paint::None };
                let mut table = Table { size: (!text).then_some(at), start: start as u64, count: Some(count), place, scale: None, paint, up: Some(Up::Z), unpacked: None, shares: false };
                if packed {
                    ensure!(at > 0, "size");
                    // first all x, then all y: brought back into records
                    file.seek(SeekFrom::Start(start as u64))?;
                    let columns = unpack(file, (at as u64).checked_mul(count).context("size")?, closed)?;
                    let mut records = vec![0; columns.len()];
                    let (mut from, mut to) = (0, 0);
                    for (i, size) in sizes.iter().enumerate().take(names.len()) {
                        let size = size*counts.get(i).copied().unwrap_or(1);
                        if size == 0 { continue; }
                        for (value, record) in columns[from..].chunks_exact(size).zip(records.chunks_exact_mut(at)) { record[to..to+size].copy_from_slice(value); }
                        from += size*count as usize;
                        to += size;
                    }
                    (table.start, table.unpacked) = (0, Some(records));
                }
                return Ok(table);
            }
            _ => {}
        }
    }
    bail!("header")
}

/// LZF, as PCD has it: the two lengths, and then pieces that are either new bytes or a copy of earlier ones.
fn unpack(file: &mut File, wanted: u64, closed: &AtomicBool) -> Result<Vec<u8>> {
    let mut lengths = [0; 8];
    file.read_exact(&mut lengths)?;
    let [packed, full] = [0,4].map(|i| u32::from_le_bytes([lengths[i],lengths[i+1],lengths[i+2],lengths[i+3]]) as u64);
    ensure!(full == wanted, "size");
    // (it is whole in the memory twice while its columns become records)
    ensure!(full <= 256 << 20 && packed <= 256 << 20, TooLarge);
    let from = read_all(file, 0, packed, closed)?;
    let mut out: Vec<u8> = Vec::new();
    let mut rest = &from[..];
    let mut next = |n: usize| -> Result<&[u8]> { let (a, b) = rest.split_at_checked(n).context("end")?; rest = b; Ok(a) };
    while out.len() < full as usize {
        ensure!(!closed.load(Relaxed), "closed");
        let first = next(1)?[0] as usize;
        if first < 32 { out.extend(next(first+1)?); continue; }
        let mut long = first >> 5;
        if long == 7 { long += next(1)?[0] as usize; }
        let back = ((first & 31) << 8 | next(1)?[0] as usize) + 1;
        let start = out.len().checked_sub(back).context("back")?;
        for i in 0..long+2 { out.push(out[start+i]); }
    }
    ensure!(out.len() as u64 == full, "size");
    Ok(out)
}

fn las(b: &[u8]) -> Result<Table> {
    ensure!(b.starts_with(b"LASF") && b.len() >= 227);
    let at = |i: usize, kind| Column { at: i, kind, big: false };
    let number = |i: usize, kind: Kind| -> f64 { at(i, kind).get(b) };
    let form = b[104];
    // (a LAZ file with the wrong ending)
    ensure!(form & 0xC0 == 0, "compressed");
    let mut count = number(107, Kind::U32) as u64;
    if b[25] >= 4 && b.len() >= 255 { count = count.max(u64::from_le_bytes(b[247..255].try_into()?)); }
    let paint = match form { 2 => Some(20), 3 | 5 => Some(28), 7 | 8 | 10 => Some(30), _ => None }
        .map_or(Paint::Grey(at(12, Kind::U16), 0., 0.), |c| Paint::Rgb([c,c+2,c+4].map(|i| at(i, Kind::U16)), 0.));
    Ok(Table {
        size: Some(number(105, Kind::U16) as usize), start: number(96, Kind::U32) as u64, count: Some(count),
        place: [0,4,8].map(|i| at(i, Kind::I32)),
        scale: Some(([131,139,147].map(|i| number(i, Kind::F64)), [155,163,171].map(|i| number(i, Kind::F64)))),
        paint, up: Some(Up::Z), unpacked: None, shares: false,
    })
}

impl Table {
    fn open(ext: &str, head: &[u8], file: &mut File, closed: &AtomicBool) -> Result<Self> {
        let mut table = match ext {
            "ply" => ply(head)?, "pcd" => pcd(head, file, closed)?, "las" => las(head)?,
            _ => list(head).context("no list")?,
        };
        table.shares = matches!(&table.paint, Paint::Rgb([c,..],_) if matches!(c.kind, Kind::F32 | Kind::F64)) && ext == "ply";
        if let Some(size) = table.size {
            let ends = |c: &Column| c.at+c.kind.size();
            let colors: &[Column] = match &table.paint { Paint::None => &[], Paint::Rgb(c,_) => c, Paint::Packed(c) | Paint::Grey(c,..) => &[*c], Paint::Splat([a,b,c],d) => &[*a,*b,*c,*d] };
            ensure!((1..=1 << 16).contains(&size) && table.place.iter().chain(colors).all(|c| ends(c) <= size), "record");
            // (four bytes, whatever the file calls them: with an alpha of 255 many are no number as a float, and lose a bit when it is read)
            if let Paint::Packed(c) = &mut table.paint && c.kind == Kind::F32 { c.kind = Kind::U32; }
        } else {
            // (every number of a text is read as the same kind)
            let all = |c: &mut Column| c.kind = Kind::F64;
            table.place.iter_mut().for_each(all);
            match &mut table.paint { Paint::None => {}, Paint::Rgb(c,_) => c.iter_mut().for_each(all), Paint::Packed(c) | Paint::Grey(c,..) => all(c), Paint::Splat(c,d) => { c.iter_mut().for_each(all); all(d) } }
        }
        Ok(table)
    }

    /// Every `step`th record of a piece of the file; how many there were.
    fn each(&self, piece: &[u8], step: usize, mut see: impl FnMut(&dyn Fn(Column) -> f64)) -> u64 {
        if let Some(size) = self.size {
            for record in piece.chunks_exact(size).step_by(step) { see(&|c| c.get(record)); }
            return (piece.len()/size) as u64;
        }
        let mut n = 0;
        let mut into = [0.; 32];
        for line in piece.split(|&b| b == b'\n') {
            if line.is_empty() { continue; }
            // (the lines that are not wanted are not read either)
            if n%step as u64 != 0 { n += 1; continue; }
            let found = numbers(line, &mut into);
            if found.len() < 3 { continue; }
            n += 1;
            see(&|c| found.get(c.at).copied().unwrap_or(0.));
        }
        n
    }

    fn place(&self, get: &dyn Fn(Column) -> f64) -> [f64; 3] {
        let p = self.place.map(get);
        self.scale.map_or(p, |(scale, offset)| std::array::from_fn(|k| p[k]*scale[k]+offset[k]))
    }

    /// Looks at the first points: where they are, and what their colours are worth.
    fn learn(&mut self, piece: &[u8]) -> Result<[f64; 3]> {
        let mut origin = None;
        let mut values = Vec::new();
        self.each(piece, 1, |get| {
            let p = self.place(get);
            if origin.is_none() && p.iter().all(|v| v.is_finite()) { origin = Some(p); }
            if values.len() < 200_000 { match &self.paint {
                Paint::Rgb(c,_) => values.extend(c.map(get)),
                Paint::Grey(c,..) => values.push(get(*c)),
                _ => {}
            } }
        });
        values.retain(|v| v.is_finite());
        values.sort_unstable_by(f64::total_cmp);
        let most = values.last().copied().unwrap_or(0.);
        match &mut self.paint {
            // Written as shares of one, as bytes, or in the 16 bits that LAS has; some programs put bytes there all the same.
            Paint::Rgb(_, unit) => *unit = if self.shares && most <= 1. { 255. } else if most <= 255. { 1. } else { 255./65535. },
            Paint::Grey(_, low, high) if !values.is_empty() => (*low, *high) = (values[values.len()/50], values[values.len()-1-values.len()/50]),
            _ => {}
        }
        if let Paint::Grey(_, low, high) = &self.paint && high <= low { self.paint = Paint::None; }
        origin.context("no point")
    }

    fn color(&self, get: &dyn Fn(Column) -> f64) -> u32 {
        let of = |[r,g,b]: [f64; 3]| u32::from_le_bytes([b as u8, g as u8, r as u8, 255]);
        match &self.paint {
            Paint::None => 255 << 24 | 0x00B8_B2AA,
            Paint::Rgb(c, unit) => of(c.map(|c| get(c)*unit)),
            Paint::Packed(c) => {
                let v = get(*c);
                // (as a float its bits are meant, not its value)
                let bits = match c.kind { Kind::F64 if v.fract() != 0. || v < 1. => (v as f32).to_bits(), _ => v as u32 };
                bits | 255 << 24
            }
            Paint::Grey(c, low, high) => { let v = 50.+((get(*c)-low)/(high-low)).clamp(0.,1.).sqrt()*195.; of([v; 3]) }
            // (what can hardly be seen is left out)
            Paint::Splat(c, solid) => if get(*solid) < -1. { 0 } else { of(c.map(|c| (0.5+0.282_094_8*get(c))*255.)) },
        }
    }
}

impl Cloud {
    /// `before`: the same cloud with fewer points. The new one stands at the same place.
    pub fn open(path: &Path, ext: &str, closed: &AtomicBool, before: Option<&Cloud>) -> Result<Self> {
        let mut file = File::open(path)?;
        let mut length = file.metadata()?.len();
        let mut head = Vec::new();
        file.by_ref().take(1 << 20).read_to_end(&mut head)?;
        let mut table = Table::open(ext, &head, &mut file, closed)?;
        if let Some(bytes) = &table.unpacked {
            length = bytes.len() as u64;
            head = bytes[..bytes.len().min(1 << 20)].to_vec();
        }
        // (a LAS file can have megabytes of notes before its points)
        ensure!(table.start < length, "start");
        if table.start as usize >= head.len() {
            head.clear();
            file.seek(SeekFrom::Start(table.start))?;
            file.by_ref().take(1 << 20).read_to_end(&mut head)?;
        } else { head.drain(..table.start as usize); }
        let origin = table.learn(&head)?;
        // (a file that was not copied to the end shows what it has)
        let mut end = length;
        if let (Some(size), Some(count)) = (table.size, table.count) { end = end.min(table.start.saturating_add(count.saturating_mul(size as u64))); }
        let bytes = end-table.start;
        let guess = table.size.map_or_else(|| bytes/(head.len()/head.iter().filter(|&&b| b == b'\n').count().max(1)).max(1) as u64, |size| bytes/size as u64);
        let step = guess.div_ceil(MOST).max(1) as usize;

        // The pieces: the whole file, or in a large one a few points from everywhere first.
        let partial = before.is_none() && bytes > LARGE;
        let (many, gap, piece) = if partial { (512, bytes/512, 96 << 10) } else { (bytes.div_ceil(PIECE).max(1), PIECE, PIECE) };
        let fit = |v: u64| table.size.map_or(v, |s| v/s as u64*s as u64);
        let (gap, piece) = (fit(gap).max(1), fit(piece).max(1));
        let many = if partial { many } else { bytes.div_ceil(gap).max(1) };
        let step = if partial { 1 } else { step };
        let pieces: Vec<Mutex<Vec<Dot>>> = (0..many).map(|_| Mutex::default()).collect();
        let (next, all, kept) = (AtomicUsize::new(0), AtomicU64::new(0), AtomicU64::new(0));
        let work = || -> Result<()> {
            let mut file = File::open(path)?;
            let mut buffer = Vec::new();
            loop {
                let n = next.fetch_add(1, Relaxed);
                if n as u64 >= many { return Ok(()); }
                ensure!(!closed.load(Relaxed), "closed");
                let from = table.start+n as u64*gap;
                let to = (from+piece).min(end);
                // a line belongs to the piece it begins in: from after the first line break to the first one after the end
                let early = (table.size.is_none() && n > 0) as u64;
                buffer.clear();
                if let Some(bytes) = &table.unpacked { buffer.extend(&bytes[from as usize..to as usize]); }
                else { file.seek(SeekFrom::Start(from-early))?; file.by_ref().take((to+early).saturating_sub(from)).read_to_end(&mut buffer)?; }
                if table.size.is_none() {
                    while to < end && !buffer.ends_with(b"\n") && buffer.len() < 2*PIECE as usize {
                        let was = buffer.len();
                        file.by_ref().take(256).read_to_end(&mut buffer)?;
                        if buffer.len() == was { break; }
                        if let Some(i) = buffer[was..].iter().position(|&b| b == b'\n') { buffer.truncate(was+i+1); }
                    }
                    if early > 0 { let first = buffer.iter().position(|&b| b == b'\n').map_or(buffer.len(), |i| i+1); buffer.drain(..first); }
                }
                let mut dots = Vec::with_capacity(table.size.map_or(0, |s| buffer.len()/s/step+1));
                all.fetch_add(table.each(&buffer, step, |get| {
                    let p = table.place(get);
                    let at = std::array::from_fn(|k| (p[k]-origin[k]) as f32);
                    let color = table.color(get);
                    if color != 0 && kept.load(Relaxed)+(dots.len() as u64) < LIMIT && at.iter().all(|v: &f32| v.is_finite()) { dots.push(Dot { at, color }); }
                }), Relaxed);
                // (the other threads have added theirs in the meantime)
                let before = kept.fetch_add(dots.len() as u64, Relaxed);
                dots.truncate(LIMIT.saturating_sub(before) as usize);
                dots.shrink_to_fit();
                *pieces[n].lock().unwrap() = dots;
            }
        };
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 6);
        std::thread::scope(|s| -> Result<()> {
            let others: Vec<_> = (1..threads).map(|_| s.spawn(work)).collect();
            work()?;
            for other in others { other.join().map_err(|_| anyhow::anyhow!("thread"))??; }
            Ok(())
        })?;
        let pieces: Vec<Vec<Dot>> = pieces.into_iter().map(|p| p.into_inner().unwrap()).filter(|p| !p.is_empty()).collect();
        let shown = pieces.iter().map(|p| p.len() as u64).sum::<u64>();
        ensure!(shown > 0, "no points");
        let mut cloud = Self {
            pieces, apart: 0., shown, partial,
            // (a file that was not copied to the end has fewer than it says)
            all: match table.count { Some(n) => n, None if partial => guess, None => all.into_inner() },
            frame: Frame { origin, up: table.up.unwrap_or(Up::Y), centre: [0.; 3], extent: 1., reach: [1.; 2] },
        };
        cloud.settle(before.map(|b| b.frame), table.up.is_none(), matches!(table.paint, Paint::None));
        Ok(cloud)
    }

    /// Turns the cloud upright and brings it to the size of 1.
    fn settle(&mut self, known: Option<Frame>, guess: bool, plain: bool) {
        let rank = (self.shown/100_000).max(1) as usize;
        let look = |c: &Self| -> Vec<Point> { c.pieces.iter().flatten().step_by(rank).map(|d| d.at).collect() };
        if let Some(known) = known { self.frame = Frame { origin: self.frame.origin, ..known }; } else {
            // Scans have dust far away from everything: most of the points say where the cloud is, and the rest is still drawn.
            let sample = look(self);
            let (mut low, mut high) = ([0f32; 3], [0f32; 3]);
            for k in 0..3 {
                let mut v: Vec<f32> = sample.iter().map(|p| p[k]).collect();
                v.sort_unstable_by(f32::total_cmp);
                let (l, h) = (v[v.len()/100], v[v.len()-1-v.len()/100]);
                let more = (h-l)*0.15;
                (low[k], high[k]) = (v[0].max(l-more), v[v.len()-1].min(h+more));
            }
            // PLY does not say which way is up. A landscape is flat; a statue stands.
            if guess && high[2]-low[2] < (high[1]-low[1]).min(high[0]-low[0])*0.6 { self.frame.up = Up::Z; }
            self.frame.centre = std::array::from_fn(|k| low[k]/2.+high[k]/2.);
            self.frame.extent = (0..3).map(|k| high[k]-low[k]).fold(0., f32::max).max(1e-20);
            let (up, side) = Camera::default().pitch.sin_cos();
            let mut reach = [0.1f32; 2];
            for p in &sample {
                if (0..3).any(|k| p[k] < low[k] || p[k] > high[k]) { continue; }
                let p = self.frame.point(*p);
                let round = p[0].hypot(p[2]);
                reach = [reach[0].max(round), reach[1].max(p[1].abs()*side+round*up)];
            }
            self.frame.reach = reach;
        }
        let frame = self.frame;
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 8);
        let share = self.pieces.len().div_ceil(threads).max(1);
        std::thread::scope(|s| for pieces in self.pieces.chunks_mut(share) {
            s.spawn(move || for d in pieces.iter_mut().flatten() {
                d.at = frame.point(d.at);
                // without colours, the height
                if plain {
                    let t = (d.at[1]+0.5).clamp(0.,1.);
                    let mix = |a: f32, b: f32| (a+(b-a)*t) as u8;
                    d.color = u32::from_le_bytes([mix(168.,178.), mix(132.,214.), mix(104.,232.), 255]);
                }
            });
        });
        // How many boxes of a grid hold a point: a surface fills a few more than its area has, so its points are that much closer. The
        // boxes are made larger until each holds some of them.
        let sample = look(self);
        for side in [96usize, 48, 24, 12] {
            let mut boxes = vec![false; side*side*side];
            let (mut full, mut inside) = (0, 0);
            for p in &sample {
                let [x,y,z] = p.map(|v| (v+0.5)*side as f32);
                if [x,y,z].iter().any(|v| !(0. ..side as f32).contains(v)) { continue; }
                inside += 1;
                let there = &mut boxes[(z as usize*side+y as usize)*side+x as usize];
                if !*there { *there = true; full += 1; }
            }
            let each = inside as f32/(full as f32).max(1.);
            self.apart = 1.25/side as f32/(each*rank as f32).max(1.).sqrt();
            if each >= 4. { break; }
        }
    }

    /// `budget`: how many points may be drawn while the cloud turns.
    pub fn draw(&self, cam: Camera, width: usize, height: usize, still: bool, quality: &Quality, budget: usize, canvas: &mut Canvas) -> Picture {
        let step = if still { 1 } else { (self.shown as usize).div_ceil(budget.max(1)).max(1) };
        // (two by two samples of millions of points take longer than the smooth edges are worth)
        let k = if still && quality.samples >= 4 && self.shown < 3_000_000 { 2 } else { 1 };
        let (width, height) = (width.max(1), height.max(1));
        let (w, h) = (width*k, height*k);
        let turn = Turn::new(cam);
        let scale = 0.46*(width as f32/self.frame.reach[0]).min(height as f32/self.frame.reach[1])*cam.zoom;
        // as large as it takes to meet the next one, and a little more
        let wide = (self.apart*scale*k as f32*(step as f32).sqrt()*1.7).clamp(k as f32, 14.*k as f32);
        let side = wide.round().max(1.) as isize;
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 12);
        let seen = canvas.clean(w*h, threads);
        let gap = self.apart*(step as f32).sqrt()*3.;
        let next = AtomicUsize::new(0);
        let fill = || loop {
            let Some(dots) = self.pieces.get(next.fetch_add(1, Relaxed)) else { break };
            for d in dots.iter().step_by(step) {
                let [x,y,z] = turn.point(d.at);
                let x = w as f32*0.5+x*scale*k as f32;
                let y = h as f32*0.5-y*scale*k as f32;
                let (left, top) = ((x-side as f32*0.5+0.5).floor() as isize, (y-side as f32*0.5+0.5).floor() as isize);
                let value = (order(z) as u64) << 32 | d.color as u64;
                for j in top.max(0)..top.saturating_add(side).min(h as isize) {
                    for i in left.max(0)..left.saturating_add(side).min(w as isize) {
                        // round, once it is large enough to tell
                        if side > 3 { let (a, b) = (i as f32+0.5-x, j as f32+0.5-y); if a*a+b*b > wide*wide*0.27 { continue; } }
                        let pixel = &seen[j as usize*w+i as usize];
                        if value > pixel.load(Relaxed) { pixel.fetch_max(value, Relaxed); }
                    }
                }
            }
        };
        std::thread::scope(|s| { for _ in 1..threads { s.spawn(fill); } fill(); });
        // Between the points of a surface one can see what is far behind it, or nothing. Where at least three of the four neighbours
        // are nearer, the farthest of those is taken. (Twice for the small pixels of a still picture.)
        for _ in 0..k { canvas.copy(threads, |seen, i| {
            let there = seen[i].load(Relaxed);
            let (x, y) = (i%w, i/w);
            if x == 0 || y == 0 || x+1 == w || y+1 == h { return there; }
            let around = [i-1,i+1,i-w,i+w].map(|i| seen[i].load(Relaxed));
            // the third largest, without sorting
            let (a, b) = (around[0].max(around[1]), around[0].min(around[1]));
            let (c, d) = (around[2].max(around[3]), around[2].min(around[3]));
            let third = a.min(c).min(b.max(d));
            if third != 0 && (there == 0 || near(third)-near(there) > gap) { third } else { there }
        }); }
        let seen = canvas.pixels();
        let hollow = Hollow::new(w, h, k, k, scale);
        let mut data = vec![0u8; width*height*4];
        let lines = Mutex::new(data.chunks_mut(width*4).enumerate());
        let paint = || loop {
            let Some((y, line)) = lines.lock().unwrap().next() else { break };
            let mut found = None;
            for (x, px) in line.chunks_exact_mut(4).enumerate() {
                let (mut sum, mut hit, mut at) = ([0u32; 3], 0, None);
                for j in 0..k { for i in 0..k {
                    let (x, y) = (x*k+i, y*k+j);
                    let there = seen[y*w+x].load(Relaxed);
                    if there == 0 { continue; }
                    let c = (there as u32).to_le_bytes();
                    for n in 0..3 { sum[n] += c[n] as u32; }
                    hit += 1;
                    at.get_or_insert((x, y));
                } }
                let Some((i, j)) = at else { continue };
                // the depth of what is around a point is all there is to show its shape
                let shade = if quality.smooth { hollow.at(seen, i, j, &mut found) } else { 1. };
                for n in 0..3 { px[n] = (sum[n] as f32/hit as f32*shade).min(255.) as u8; }
                px[3] = (255*hit/(k*k) as u32) as u8;
            }
        };
        std::thread::scope(|s| { for _ in 1..threads { s.spawn(paint); } paint(); });
        drop(lines);
        Picture { image: Bgra { width: width as u32, height: height as u32, data }, incomplete: false }
    }
}

impl Frame {
    fn point(&self, p: Point) -> Point {
        let [x,y,z] = std::array::from_fn(|k| (p[k]-self.centre[k])/self.extent);
        match self.up { Up::Y => [x,y,z], Up::Z => [x,z,-y], Up::MinusY => [x,-y,-z] }
    }
}

/// Whether a PLY file is a cloud and not a mesh.
pub fn is_cloud(head: &[u8]) -> bool { ply::Header::read(head).is_ok_and(|h| h.points().is_some()) }
