//! Reads OpenVDB files (.vdb): sparse grids of smoke, fire, clouds and surfaces. Written from the layout of the files, versions 220 to
//! 225 and what may follow with the same layout.
//!
//! A grid is a tree: blocks of 8 x 8 x 8 values (leaves), 16 x 16 x 16 of them in a node, 32 x 32 x 32 of those in the next one, and any
//! number of these at the root. A place in a node that has no child holds one value for the whole block: a tile. The file has the shape of
//! the whole tree first and the values of the leaves after it, each leaf packed on its own. So the shape is known early, and one thread
//! can walk over the leaves while others unpack them.
use anyhow::{Context, Result, bail, ensure};
use std::{collections::HashMap, io::{Read, Seek, SeekFrom}, sync::{Mutex, atomic::{AtomicBool, Ordering::Relaxed}, mpsc}};

pub type Cell = [i32; 3];
/// Values in a leaf.
pub const LEAF: usize = 512;
/// The most leaves of a grid: 4 billion voxels.
const LEAVES: usize = 8_000_000;
/// The most tiles that are kept.
const TILES: usize = 4_000_000;
/// The most grids that are listed.
const GRIDS: usize = 256;

/// The reason the window gives, where other errors only say that nothing could be read.
#[derive(Debug)]
pub struct TooLarge;
impl std::fmt::Display for TooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("too large") }
}
impl std::error::Error for TooLarge {}

/// The file, with a window into it.
struct Input<R> { from: R, length: u64, buffer: Vec<u8>, at: usize, end: u64 }

impl<R: Read+Seek> Input<R> {
    fn new(mut from: R) -> Result<Self> {
        let length = from.seek(SeekFrom::End(0))?;
        from.seek(SeekFrom::Start(0))?;
        Ok(Self { from, length, buffer: Vec::new(), at: 0, end: 0 })
    }

    fn place(&self) -> u64 { self.end-(self.buffer.len()-self.at) as u64 }

    fn go(&mut self, to: u64) -> Result<()> {
        ensure!(to <= self.length, "truncated");
        let first = self.end-self.buffer.len() as u64;
        if (first..=self.end).contains(&to) { self.at = (to-first) as usize; return Ok(()); }
        self.from.seek(SeekFrom::Start(to))?;
        self.buffer.clear();
        (self.at, self.end) = (0, to);
        Ok(())
    }

    /// At least `n` bytes from here, without taking them. Never more memory than the file has bytes.
    fn look(&mut self, n: usize) -> Result<&[u8]> {
        if self.buffer.len()-self.at < n {
            ensure!(n as u64 <= self.length.saturating_sub(self.place()), "truncated");
            self.buffer.drain(..self.at);
            self.at = 0;
            let more = (n-self.buffer.len()).max(256<<10);
            let got = self.from.by_ref().take(more as u64).read_to_end(&mut self.buffer)?;
            self.end += got as u64;
            ensure!(self.buffer.len() >= n, "truncated");
        }
        Ok(&self.buffer[self.at..])
    }

    fn take(&mut self, n: usize) -> Result<&[u8]> {
        self.look(n)?;
        self.at += n;
        Ok(&self.buffer[self.at-n..self.at])
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> { Ok(self.take(N)?.try_into()?) }
    fn byte(&mut self) -> Result<u8> { Ok(self.take(1)?[0]) }
    fn u32(&mut self) -> Result<u32> { Ok(u32::from_le_bytes(self.array()?)) }
    fn i64(&mut self) -> Result<i64> { Ok(i64::from_le_bytes(self.array()?)) }
    fn f64(&mut self) -> Result<f64> { Ok(f64::from_le_bytes(self.array()?)) }
    fn three(&mut self) -> Result<[f64; 3]> { Ok([self.f64()?, self.f64()?, self.f64()?]) }
    fn cell(&mut self) -> Result<Cell> { Ok([self.u32()? as i32, self.u32()? as i32, self.u32()? as i32]) }

    fn text(&mut self) -> Result<String> {
        let n = self.u32()? as usize;
        ensure!(n < 1<<20, "text");
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }

    /// Names with a value of any kind; `each` gets the name, the kind and the bytes.
    fn notes(&mut self, mut each: impl FnMut(&str, &str, &[u8])) -> Result<()> {
        for _ in 0..self.u32()? {
            let (name, kind) = (self.text()?, self.text()?);
            let n = self.u32()? as usize;
            each(&name, &kind, self.take(n)?);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Number { Half, Float, Double, Int, Long }

impl Number {
    fn size(self) -> usize { match self { Self::Half => 2, Self::Float | Self::Int => 4, Self::Double | Self::Long => 8 } }

    #[inline(always)]
    fn read(self, b: &[u8]) -> f32 {
        match self {
            Self::Half => half([b[0],b[1]]),
            Self::Float => f32::from_le_bytes([b[0],b[1],b[2],b[3]]),
            Self::Int => i32::from_le_bytes([b[0],b[1],b[2],b[3]]) as f32,
            Self::Double => f64::from_le_bytes(*b.first_chunk().unwrap()) as f32,
            Self::Long => i64::from_le_bytes(*b.first_chunk().unwrap()) as f32,
        }
    }
}

/// A float of 16 bits.
#[inline(always)]
pub(super) fn half(b: [u8; 2]) -> f32 {
    let v = u16::from_le_bytes(b) as u32;
    let sign = (v&0x8000)<<16;
    // (scaled by a multiplication, which gets the numbers right that are too small for a leading 1)
    let size = f32::from_bits((v&0x7fff)<<13)*f32::from_bits(0x7780_0000);
    f32::from_bits(if v&0x7c00 == 0x7c00 { 0x7f80_0000 | (v&0x3ff)<<13 } else { size.to_bits() } | sign)
}

/// What a value is, and how it is written.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Kind { number: Number, parts: usize, stored: Number }

impl Kind {
    fn of(tree: &str) -> Option<Self> {
        let (tree, small) = tree.strip_suffix("_HalfFloat").map_or((tree,false), |t| (t,true));
        let (number, parts) = match tree.strip_prefix("Tree_")?.strip_suffix("_5_4_3")? {
            "float" => (Number::Float,1), "double" => (Number::Double,1), "half" => (Number::Half,1),
            "int32" => (Number::Int,1), "int64" => (Number::Long,1),
            "vec3s" => (Number::Float,3), "vec3d" => (Number::Double,3), "vec3i" => (Number::Int,3), "vec3h" => (Number::Half,3),
            _ => return None,
        };
        let stored = if small && matches!(number, Number::Float | Number::Double) { Number::Half } else { number };
        Some(Self { number, parts, stored })
    }

    /// Bytes of one value where it stands alone, and in a list.
    fn size(self) -> usize { self.number.size()*self.parts }
    fn stored(self) -> usize { self.stored.size()*self.parts }

    /// One number for each value: of a vector its length.
    #[inline(always)]
    fn list(self, bytes: &[u8], out: &mut [f32], number: Number) {
        #[inline(always)]
        fn run(bytes: &[u8], out: &mut [f32], n: Number, parts: usize) {
            let size = n.size();
            if parts == 1 { for (b, o) in bytes.chunks_exact(size).zip(out) { *o = n.read(b); } } else {
                for (b, o) in bytes.chunks_exact(size*parts).zip(out) { *o = b.chunks_exact(size).map(|b| n.read(b).powi(2)).sum::<f32>().sqrt(); }
            }
        }
        // (each with a loop of its own, so that the compiler can make several values at once)
        match number {
            Number::Half => run(bytes, out, Number::Half, self.parts),
            Number::Float => run(bytes, out, Number::Float, self.parts),
            n => run(bytes, out, n, self.parts),
        }
    }

    fn one(self, bytes: &[u8]) -> f32 { let mut v = [0.]; self.list(bytes, &mut v, self.number); v[0] }
}

/// From a voxel's number to its place: along x, y and z, and where the first one is.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Map {
    pub axes: [[f64; 3]; 3],
    pub start: [f64; 3],
    /// The grid widens like the view of a camera; here it is a straight box.
    pub straightened: bool,
}

impl Map {
    fn read<R: Read+Seek>(from: &mut Input<R>, deep: bool) -> Result<Self> {
        let scale = |s: [f64; 3], start| Self { axes: [[s[0],0.,0.],[0.,s[1],0.],[0.,0.,s[2]]], start, straightened: false };
        let name = from.text()?;
        let map = match name.as_str() {
            "UniformScaleMap" | "ScaleMap" => { let s = from.three()?; from.take(4*24)?; scale(s, [0.; 3]) }
            "UniformScaleTranslateMap" | "ScaleTranslateMap" => { let (t, s) = (from.three()?, from.three()?); from.take(4*24)?; scale(s, t) }
            "TranslationMap" => scale([1.; 3], from.three()?),
            "AffineMap" | "UnitaryMap" => {
                let mut m = [[0.; 4]; 4];
                for v in m.iter_mut().flatten() { *v = from.f64()?; }
                Self { axes: [0,1,2].map(|i| [m[i][0],m[i][1],m[i][2]]), start: [m[3][0],m[3][1],m[3][2]], straightened: false }
            }
            "NonlinearFrustumMap" if !deep => {
                let (low, high, _taper, depth) = (from.three()?, from.three()?, from.f64()?, from.f64()?);
                let mut map = Self::read(from, true)?;
                let wide = high[0]-low[0];
                let (own, by) = (map.axes, [1./wide, 1./wide, depth/(high[2]-low[2])]);
                let middle = [(low[0]+high[0])/2., (low[1]+high[1])/2., low[2]];
                for i in 0..3 { for k in 0..3 {
                    map.axes[i][k] = own[i][k]*by[i];
                    map.start[k] -= middle[i]*map.axes[i][k];
                } }
                Self { straightened: true, ..map }
            }
            _ => bail!("transform"),
        };
        ensure!(map.axes.iter().flatten().chain(&map.start).all(|v| v.abs() < 1e15), "transform");
        ensure!(map.back().is_some(), "transform");
        Ok(map)
    }

    pub fn place(&self, p: [f64; 3]) -> [f64; 3] { std::array::from_fn(|k| self.start[k]+(0..3).map(|i| p[i]*self.axes[i][k]).sum::<f64>()) }

    /// The matrix that leads from a place, less the start, to the voxel: its rows.
    pub fn back(&self) -> Option<[[f64; 3]; 3]> {
        let [a,b,c] = self.axes;
        let cross = |a: [f64; 3], b: [f64; 3]| [a[1]*b[2]-a[2]*b[1], a[2]*b[0]-a[0]*b[2], a[0]*b[1]-a[1]*b[0]];
        let rows = [cross(b,c), cross(c,a), cross(a,b)];
        let size: f64 = (0..3).map(|k| a[k]*rows[0][k]).sum();
        let rows = rows.map(|r| r.map(|v| v/size));
        rows.iter().flatten().all(|v| v.is_finite()).then_some(rows)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Class { Fog, Surface, Other }

#[derive(Clone, Debug)]
pub struct Grid {
    pub name: String,
    pub class: Class,
    pub map: Map,
    /// As the program that wrote the file counted them.
    pub voxels: Option<u64>,
    /// None: a kind that is only listed here (points, yes or no).
    kind: Option<Kind>,
    packing: u32,
    /// Where its tree begins. 0: it is that of another grid.
    tree: u64,
}

impl Grid {
    pub fn can_show(&self) -> bool { self.kind.is_some() && self.tree > 0 }
    pub fn is_vector(&self) -> bool { self.kind.is_some_and(|k| k.parts > 1) }
}

/// A block of one value: where it begins, how many voxels long its sides are (as a power of two), the value.
pub struct Tile { pub at: Cell, pub side: u32, pub value: f32 }

/// The shape of a grid.
#[derive(Default)]
pub struct Tree {
    pub leaves: Vec<Cell>,
    /// Where the voxels in use begin, and behind the last one. Nothing is in use while the end is not above the start.
    pub low: [i64; 3],
    pub high: [i64; 3],
    /// Voxels in use, for each leaf.
    pub used: Vec<u16>,
    /// Those that are in use, and not 0.
    pub tiles: Vec<Tile>,
    pub active: u64,
    pub background: f32,
    /// Which places without a child are inside a surface, by node: 16 or 32 to a side.
    inside: [HashMap<Cell, Vec<u64>>; 2],
    /// The values of the leaves begin here.
    values: u64,
}

impl Tree {
    /// Whether a voxel that is in no leaf is inside of the surface.
    pub fn is_inside(&self, at: Cell) -> bool {
        [(7,3,4),(12,7,5)].iter().zip(&self.inside).any(|(&(node, child, bits), map)| {
            let n = at.map(|v| (v>>child) as usize & ((1<<bits)-1));
            let n = (n[0]<<(2*bits)) | n[1]<<bits | n[2];
            map.get(&at.map(|v| v>>node<<node)).is_some_and(|m| m[n/64]>>(n%64) & 1 == 1)
        })
    }

    /// Voxels in use: from `low` up to `high`, counted from `at`.
    fn include(&mut self, at: Cell, low: [i64; 3], high: [i64; 3]) {
        for k in 0..3 {
            self.low[k] = self.low[k].min(at[k] as i64+low[k]);
            self.high[k] = self.high[k].max(at[k] as i64+high[k]);
        }
    }

    fn tile(&mut self, at: Cell, side: u32, value: f32) -> Result<()> {
        self.active = self.active.saturating_add(1u64<<(3*side));
        self.include(at, [0; 3], [1<<side; 3]);
        if value == 0. || !value.is_finite() { return Ok(()); }
        ensure!(self.tiles.len() < TILES, TooLarge);
        self.tiles.push(Tile { at, side, value });
        Ok(())
    }
}

pub struct File<R> {
    input: Input<R>,
    version: u32,
    pub grids: Vec<Grid>,
    /// Files of programs in which z points up.
    pub z_up: bool,
}

/// How the values of one node stand in the file.
struct Layout {
    form: u8,
    /// The values of places that are not in use, then which of the two each has.
    others: usize,
    count: usize,
    packed: bool,
    body: std::ops::Range<usize>,
}

/// ZIP, only the values in use, Blosc.
const ZIP: u32 = 1;
const USED: u32 = 2;
const BLOSC: u32 = 4;

/// What is at the start of `b`. None: it goes on behind the end of it.
fn layout(b: &[u8], places: usize, used: impl Fn() -> usize, kind: Kind, packing: u32, old: bool) -> Result<Option<Layout>> {
    let mut at = 0;
    // (older files have all values)
    let mut form = 6;
    if !old {
        let Some(&f) = b.first() else { return Ok(None) };
        ensure!(f <= 6, "node");
        (form, at) = (f, 1);
    }
    let others = at;
    at += match form { 2 => kind.size(), 3 => places/8, 4 => kind.size()+places/8, 5 => kind.size()*2+places/8, _ => 0 };
    let count = if packing&USED != 0 && form != 6 { used() } else { places };
    let mut long = count*kind.stored();
    let mut packed = false;
    if packing&(ZIP|BLOSC) != 0 && !(kind.stored != kind.number && count == 0) {
        let Some(n) = b.get(at..at+8) else { return Ok(None) };
        let n = i64::from_le_bytes(n.try_into()?);
        at += 8;
        // (0 or less: it would not have become smaller)
        if n > 0 {
            ensure!(n <= (long*2+4096) as i64, "node");
            (long, packed) = (n as usize, true);
        } else { ensure!(n == -(long as i64), "node"); }
    }
    Ok(Some(Layout { form, others, count, packed, body: at..at+long }))
}

/// What a thread needs to unpack nodes.
#[derive(Default)]
struct Unpacker { zip: Option<flate2::Decompress>, bytes: Vec<u8>, blosc: Vec<u8>, list: Vec<f32> }

impl Unpacker {
    /// The values of one node, those that are not in use included.
    fn values(&mut self, b: &[u8], l: &Layout, mask: &[u64], kind: Kind, packing: u32, background: f32, out: &mut [f32]) -> Result<()> {
        let mut body = &b[l.body.clone()];
        let long = l.count*kind.stored();
        if l.packed {
            self.bytes.resize(long, 0);
            if packing&BLOSC != 0 { blosc(body, &mut self.bytes, &mut self.blosc)?; } else {
                let zip = self.zip.get_or_insert_with(|| flate2::Decompress::new(true));
                zip.reset(true);
                zip.decompress(body, &mut self.bytes, flate2::FlushDecompress::Finish)?;
                ensure!(zip.total_out() == long as u64, "zip");
            }
            body = &self.bytes;
        }
        if l.count == out.len() { kind.list(body, out, kind.stored); return Ok(()); }
        self.list.resize(l.count, 0.);
        kind.list(body, &mut self.list, kind.stored);
        let size = kind.size();
        let other = |n: usize| kind.one(&b[l.others+n*size..][..size]);
        let (a, z) = match l.form { 0 => (background,background), 1 => (-background,-background), 2 => (other(0),other(0)), 3 => (-background,background), 4 => (other(0),background), _ => (other(0),other(1)) };
        let which = (l.form >= 3).then(|| &b[l.others+size*match l.form { 3 => 0, 4 => 1, _ => 2 }..][..out.len()/8]);
        let mut next = self.list.iter();
        for (i, o) in out.iter_mut().enumerate() {
            *o = if mask[i/64]>>(i%64) & 1 == 1 { *next.next().context("node")? } else if which.is_some_and(|w| w[i/8]>>(i%8) & 1 == 1) { z } else { a };
        }
        Ok(())
    }
}

fn words(b: &[u8]) -> impl Iterator<Item=u64> { b.chunks_exact(8).map(|b| u64::from_le_bytes(b.try_into().unwrap())) }
fn ones(mask: &[u64]) -> usize { mask.iter().map(|w| w.count_ones() as usize).sum() }

/// The places of the bits that are set.
pub fn each_bit(mask: &[u64], mut each: impl FnMut(usize)) {
    for (i, &w) in mask.iter().enumerate() {
        let mut w = w;
        while w != 0 { each(i*64+w.trailing_zeros() as usize); w &= w-1; }
    }
}

/// Where the voxels in use of a leaf begin and end. Each number is a layer along x, each byte of it a row along z.
fn extent(mask: &[u64; 8]) -> ([i64; 3], [i64; 3]) {
    let x = mask.iter().enumerate().fold(0u8, |m, (i, &w)| m | (((w != 0) as u8) << i));
    let all = mask.iter().fold(0, |m, w| m|w).to_le_bytes();
    let y = all.iter().enumerate().fold(0u8, |m, (i, &b)| m | (((b != 0) as u8) << i));
    let z = all.iter().fold(0, |m, b| m|b);
    ([x,y,z].map(|m| m.trailing_zeros() as i64), [x,y,z].map(|m| 8-m.leading_zeros() as i64))
}

/// Leaves that follow each other in the file, on the way to a thread that unpacks them: the number of the first, and where each begins.
struct Piece { bytes: Vec<u8>, first: usize, starts: Vec<u32> }

impl<R: Read+Seek> File<R> {
    pub fn open(from: R) -> Result<Self> {
        let mut input = Input::new(from)?;
        ensure!(input.i64()? == 0x5644_4220, "vdb");
        let version = input.u32()?;
        ensure!((220..300).contains(&version), "version");
        input.take(8)?;
        let placed = input.byte()? != 0;
        let zip = version < 222 && input.byte()? != 0;
        input.take(36)?;
        let mut z_up = false;
        input.notes(|name, _, value| z_up |= name == "creator" && value.starts_with(b"Blender"))?;
        let count = input.u32()? as usize;
        let mut grids = Vec::new();
        let mut parents = Vec::new();
        for _ in 0..count.min(GRIDS) {
            // (a file that was not copied to the end lists what it has)
            let (grid, parent, end) = match Self::grid(&mut input, version, zip, &mut z_up) {
                Ok(g) => g,
                Err(e) if grids.is_empty() => return Err(e),
                Err(_) => break,
            };
            grids.push(grid);
            parents.push(parent);
            // (without places the next one is behind the tree of this one)
            if !placed || input.go(end).is_err() { break; }
        }
        ensure!(!grids.is_empty(), "no grids");
        for i in 0..grids.len() {
            if parents[i].is_empty() { continue; }
            if let Some(p) = grids.iter().position(|g| g.name == parents[i]) { (grids[i].tree, grids[i].kind, grids[i].packing) = (grids[p].tree, grids[p].kind, grids[p].packing); }
        }
        // (two grids of one name have a number behind a sign that nobody sees)
        for g in &mut grids { if let Some((name, _)) = g.name.split_once('\x1e') { g.name = name.into(); } }
        Ok(Self { input, version, grids, z_up })
    }

    fn grid(input: &mut Input<R>, version: u32, zip: bool, z_up: &mut bool) -> Result<(Grid, String, u64)> {
        let (name, tree, parent) = (input.text()?, input.text()?, input.text()?);
        let (start, _, end) = (input.i64()?, input.i64()?, input.i64()?);
        if start > 0 { input.go(start as u64)?; }
        ensure!(start <= 0 || end > start, "place");
        let packing = if version >= 222 { input.u32()? } else { zip as u32*ZIP };
        ensure!(packing < 8, "compression");
        let (mut class, mut voxels) = (Class::Other, None);
        input.notes(|name, kind, value| match (name, kind) {
            ("class", _) => class = match value { b"fog volume" => Class::Fog, b"level set" => Class::Surface, _ => Class::Other },
            ("file_voxel_count", "int64") => voxels = value.try_into().ok().map(i64::from_le_bytes).and_then(|v| v.try_into().ok()),
            // (only Blender's simulations write the first, and there z points up; EmberGen signs with the second, and z is up in what
            // it writes unless somebody chose otherwise, which the file does not say)
            ("file_base_resolution" | "embergen_version", _) => *z_up = true,
            _ => {}
        })?;
        let map = Map::read(input, false)?;
        let place = if parent.is_empty() { input.place() } else { 0 };
        Ok((Grid { name, class, map, voxels, kind: Kind::of(&tree), packing, tree: place }, parent, end.max(0) as u64))
    }

    /// The shape of a grid. `inside`: also what is inside of a surface.
    pub fn tree(&mut self, grid: &Grid, inside: bool, closed: &AtomicBool) -> Result<Tree> {
        let kind = grid.kind.filter(|_| grid.tree > 0).context("kind")?;
        self.input.go(grid.tree)?;
        ensure!(self.input.u32()? == 1, "buffers");
        let mut tree = Tree { low: [i64::MAX; 3], high: [i64::MIN; 3], background: kind.one(self.input.take(kind.size())?), ..Tree::default() };
        let (tiles, children) = (self.input.u32()?, self.input.u32()?);
        for i in 0..tiles {
            ensure!(i%4096 != 0 || !closed.load(Relaxed), "closed");
            let at = self.input.cell()?;
            let value = kind.one(self.input.take(kind.size())?);
            if self.input.byte()? != 0 { tree.tile(at, 12, value)?; }
        }
        for _ in 0..children {
            let at = self.input.cell()?;
            // (far from where a number would run over)
            ensure!(at.iter().all(|v| (-(1<<30)..1<<30).contains(v) && v%4096 == 0), "place");
            self.node(&mut tree, at, 5, kind, grid.packing, inside, closed)?;
        }
        tree.values = self.input.place();
        Ok(tree)
    }

    fn node(&mut self, tree: &mut Tree, at: Cell, bits: u32, kind: Kind, packing: u32, inside: bool, closed: &AtomicBool) -> Result<()> {
        ensure!(!closed.load(Relaxed), "closed");
        let places = 1usize<<(3*bits);
        let both = self.input.take(places/4)?;
        let children: Vec<u64> = words(&both[..places/8]).collect();
        let used: Vec<u64> = words(&both[places/8..]).collect();
        let old = self.version < 222;
        // (older files leave out the places that have a child)
        let count = if old { places-ones(&children) } else { places };
        let mut need = 1;
        let l = loop {
            let b = self.input.look(need)?;
            match layout(b, count, || ones(&used), kind, packing, old)? {
                Some(l) if l.body.end <= b.len() => break l,
                Some(l) => need = l.body.end,
                None => need = b.len()+1,
            }
        };
        let mut values = vec![0.; count];
        let end = l.body.end;
        Unpacker::default().values(self.input.look(end)?, &l, &used, kind, packing, tree.background, &mut values)?;
        self.input.take(end)?;
        let side = if bits == 5 { 7 } else { 3 };
        let child = |n: usize| -> Cell { let m = (1<<bits)-1; [at[0]+((n>>(2*bits)&m)<<side) as i32, at[1]+((n>>bits&m)<<side) as i32, at[2]+((n&m)<<side) as i32] };
        let mut below = vec![0u64; if inside { places/64 } else { 0 }];
        let mut value = values.iter();
        for n in 0..places {
            let is = |m: &[u64]| m[n/64]>>(n%64) & 1 == 1;
            let has_child = is(&children);
            if has_child && old { continue; }
            let v = *value.next().context("node")?;
            if has_child { continue; }
            if is(&used) { tree.tile(child(n), side, v)?; }
            if inside && v < 0. { below[n/64] |= 1<<(n%64); }
        }
        if below.iter().any(|&w| w != 0) { tree.inside[(bits-4) as usize].insert(at, below); }
        for (i, &w) in children.iter().enumerate() {
            let mut w = w;
            while w != 0 {
                let n = i*64+w.trailing_zeros() as usize;
                w &= w-1;
                if bits == 5 { self.node(tree, child(n), 4, kind, packing, inside, closed)?; continue; }
                ensure!(tree.leaves.len() < LEAVES, TooLarge);
                let mut mask = [0u64; 8];
                for (m, w) in mask.iter_mut().zip(words(self.input.take(LEAF/8)?)) { *m = w; }
                let used = ones(&mask);
                if used > 0 { let (low, high) = extent(&mask); tree.include(child(n), low, high); }
                tree.leaves.push(child(n));
                tree.used.push(used as u16);
                tree.active += used as u64;
            }
        }
        Ok(())
    }

    /// The bytes that the values of the leaves take, at least about.
    pub fn weight(&self, grid: &Grid, tree: &Tree) -> u64 {
        let next = self.grids.iter().map(|g| g.tree).filter(|&t| t > grid.tree).min().unwrap_or(self.input.length);
        next.saturating_sub(tree.values)
    }

    /// Unpacks all leaves with several threads. `each`: the number of the leaf, which voxels are in use, all values. True if some of
    /// them are missing or cannot be read.
    pub fn leaves(&mut self, grid: &Grid, tree: &Tree, closed: &AtomicBool, each: impl Fn(usize, &[u64; 8], &[f32; LEAF]) + Sync) -> Result<bool> {
        let kind = grid.kind.context("kind")?;
        let (packing, old, background) = (grid.packing, self.version < 222, tree.background);
        self.input.go(tree.values)?;
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 12);
        let (send, receive) = mpsc::sync_channel::<Piece>(threads);
        let receive = Mutex::new(receive);
        let broken = AtomicBool::new(false);
        // (used again instead of fresh memory for each piece)
        let spare: Mutex<Vec<Piece>> = Mutex::default();
        let work = || {
            let mut unpacker = Unpacker::default();
            let mut values = [0f32; LEAF];
            loop {
                let Ok(piece) = receive.lock().unwrap().recv() else { break };
                for (i, &start) in piece.starts.iter().enumerate() {
                    let b = &piece.bytes[start as usize..];
                    let mut mask = [0u64; 8];
                    for (m, w) in mask.iter_mut().zip(words(&b[..64])) { *m = w; }
                    let b = &b[if old { 77 } else { 64 }..];
                    let read = layout(b, LEAF, || ones(&mask), kind, packing, old).and_then(|l| unpacker.values(b, &l.context("leaf")?, &mask, kind, packing, background, &mut values));
                    if read.is_ok() { each(piece.first+i, &mask, &values); } else { broken.store(true, Relaxed); }
                }
                spare.lock().unwrap().push(piece);
            }
        };
        std::thread::scope(|s| -> Result<()> {
            for _ in 0..threads { s.spawn(work); }
            // (dropped at the end of this block, which ends the threads)
            let send = send;
            let mut n = 0;
            while n < tree.leaves.len() {
                ensure!(!closed.load(Relaxed), "closed");
                let mut piece = spare.lock().unwrap().pop().unwrap_or_else(|| Piece { bytes: Vec::new(), first: 0, starts: Vec::new() });
                piece.starts.clear();
                piece.bytes.clear();
                piece.first = n;
                if self.piece(tree.leaves.len()-n, kind, packing, old, &mut piece).is_err() { broken.store(true, Relaxed); }
                if piece.starts.is_empty() { break; }
                n += piece.starts.len();
                if send.send(piece).is_err() { break; }
            }
            if n < tree.leaves.len() { broken.store(true, Relaxed); }
            Ok(())
        })?;
        Ok(broken.into_inner())
    }

    /// As many whole leaves as there are in the next megabyte.
    fn piece(&mut self, most: usize, kind: Kind, packing: u32, old: bool, piece: &mut Piece) -> Result<()> {
        let left = self.input.length-self.input.place();
        let mut size = left.min(1<<20) as usize;
        let head = if old { 77 } else { 64 };
        loop {
            let b = self.input.look(size)?;
            let (mut at, mut fail) = (0, None);
            while piece.starts.len() < most {
                let Some(leaf) = b.get(at..).filter(|b| b.len() > head) else { break };
                let used = || words(&leaf[..64]).map(|w| w.count_ones() as usize).sum();
                match layout(&leaf[head..], LEAF, used, kind, packing, old) {
                    Ok(Some(l)) if head+l.body.end <= leaf.len() => { piece.starts.push(at as u32); at += head+l.body.end; }
                    Ok(_) => break,
                    Err(e) => { fail = Some(e); break; }
                }
                // (the window can be longer than what was asked for)
                if at > 4<<20 { break; }
            }
            if at > 0 { piece.bytes.extend_from_slice(self.input.take(at)?); return Ok(()); }
            if let Some(e) = fail { return Err(e); }
            // one leaf that is larger than all of that
            ensure!((size as u64) < left && size < 1<<22, "truncated");
            size = (size as u64*4).min(left) as usize;
        }
    }
}

/// One Blosc chunk: `out` is as long as what is in it.
pub(super) fn blosc(b: &[u8], out: &mut [u8], spare: &mut Vec<u8>) -> Result<()> {
    let head = b.get(..16).context("blosc")?;
    let (flags, size) = (head[2], head[3] as usize);
    let number = |at: usize| -> Result<usize> { Ok(u32::from_le_bytes(*b.get(at..).and_then(|b| b.first_chunk()).context("blosc")?) as usize) };
    let (total, block) = (number(4)?, number(8)?);
    ensure!(total == out.len() && block > 0 && size > 0, "blosc");
    if flags&2 != 0 { out.copy_from_slice(b.get(16..16+total).context("blosc")?); return Ok(()); }
    // (4: single bits are sorted, which these files do not use)
    ensure!(flags&4 == 0, "blosc");
    spare.resize(block.min(total), 0);
    for (n, out) in out.chunks_mut(block).enumerate() {
        let mut at = number(16+n*4)?;
        // the bytes of each value apart from each other, each of them packed alone
        let parts = if flags&16 == 0 && size <= 16 && block/size >= 128 && out.len() == block { size } else { 1 };
        let shuffled = flags&1 != 0 && size > 1;
        let to = if shuffled { &mut spare[..out.len()] } else { &mut *out };
        ensure!(to.len()%parts == 0, "blosc");
        let long = to.len()/parts;
        for part in to.chunks_exact_mut(long) {
            let n = number(at)?;
            let from = b.get(at+4..).and_then(|b| b.get(..n)).context("blosc")?;
            at += 4+n;
            if n == long { part.copy_from_slice(from); continue; }
            let got = match flags>>5 {
                1 => lz4(from, part)?,
                3 => { let mut z = flate2::Decompress::new(true); z.decompress(from, part, flate2::FlushDecompress::Finish)?; z.total_out() as usize }
                4 => zstd::bulk::decompress_to_buffer(from, part)?,
                _ => bail!("blosc"),
            };
            ensure!(got == long, "blosc");
        }
        if shuffled {
            let count = out.len()/size;
            let from = &spare[..out.len()];
            for k in 0..size { for i in 0..count { out[i*size+k] = from[k*count+i]; } }
            out[count*size..].copy_from_slice(&from[count*size..]);
        }
    }
    Ok(())
}

/// A length in LZ4: 15 means that more of it follows, up to a byte that is not 255.
fn length(b: &[u8], at: &mut usize, mut n: usize) -> Result<usize> {
    if n == 15 { loop {
        let v = *b.get(*at).context("lz4")?;
        *at += 1;
        n += v as usize;
        if v != 255 { break; }
    } }
    Ok(n)
}

/// One LZ4 block. Says how much came out.
pub(super) fn lz4(b: &[u8], out: &mut [u8]) -> Result<usize> {
    let (mut at, mut to) = (0, 0);
    loop {
        let token = *b.get(at).context("lz4")? as usize;
        at += 1;
        let n = length(b, &mut at, token>>4)?;
        out.get_mut(to..to+n).context("lz4")?.copy_from_slice(b.get(at..at+n).context("lz4")?);
        at += n;
        to += n;
        if at == b.len() { return Ok(to); }
        let back = u16::from_le_bytes([b[at], *b.get(at+1).context("lz4")?]) as usize;
        at += 2;
        let n = length(b, &mut at, token&15)?+4;
        ensure!(back > 0 && back <= to && n <= out.len()-to, "lz4");
        // (it may repeat what it has just written)
        if back >= n { out.copy_within(to-back..to-back+n, to); } else { for i in to..to+n { out[i] = out[i-back]; } }
        to += n;
    }
}
