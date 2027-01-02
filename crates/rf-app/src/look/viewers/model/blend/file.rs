//! Reads the blocks of a .blend file. Written from what the files themselves say: each one carries a list of all its structures, with
//! the names, kinds and places of their fields (the block `DNA1`), so nothing here depends on the version of Blender that wrote it.
//!
//! A file is a row of blocks. Each is one piece of Blender's memory, with the address it had there, and pointers are such addresses. The
//! large things (objects, meshes, materials) have blocks with a code of their own; what belongs to one of them follows it as `DATA`, and
//! only there its addresses mean something: another object can have the same ones.
use anyhow::{Context, Result, ensure};
use std::{borrow::Cow, cell::Cell, collections::{HashMap, VecDeque}, fs::File, io::{self, BufReader, Read, Seek, SeekFrom}, ops::Deref, path::Path, rc::Rc, sync::{Arc, Mutex, atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed}}};
use super::super::{FILE, mesh::TooLarge, read_all, room::Room};

/// How much may be read of small things (all but the lists of a mesh and the pictures), counted each time and with a little for each: a
/// list that goes round in a circle, or thousands that name the same block, end here.
const SMALL: usize = 1 << 30;
/// The largest block that is read as a structure or a list of them.
const ONE: usize = 16 << 20;
/// The longest list whose parts point to each other.
const LIST: usize = 200_000;
/// A file of this size is read at once, or one that has four times as much when it is unpacked; of a larger one only the blocks that are
/// looked at. (Most of a large scene are its pictures.)
const WHOLE: u64 = 64 << 20;
/// How much of a packed file stays unpacked, and how much is unpacked at all: some of it more than once.
const KEPT: usize = 128 << 20;
const UNPACKED: u64 = 16 << 30;

pub(super) enum Bytes { Memory(Vec<u8>), Disk(Mutex<File>, u64), Packed(Mutex<Packed>, u64) }

impl Bytes {
    /// `whole`: a file up to this size is read at once.
    pub(super) fn open(path: &Path, whole: u64, closed: &AtomicBool) -> Result<Self> {
        let mut file = File::open(path)?;
        let size = file.metadata()?.len();
        let mut head = [0; 4];
        file.read_exact(&mut head)?;
        file.seek(SeekFrom::Start(0))?;
        if head == [0x28,0xb5,0x2f,0xfd] {
            let list = frames(&mut file, size)?;
            let all = list.last().map_or(0, |f| f.place+f.open as u64);
            if all > whole.saturating_mul(4) { return Ok(Self::Packed(Mutex::new(Packed { file, list, kept: VecDeque::new(), left: UNPACKED, decoder: zstd::bulk::Decompressor::new()? }), all)); }
            ensure!(size <= FILE, TooLarge);
            file.seek(SeekFrom::Start(0))?;
            let packed = read_all(file, size, FILE, closed)?;
            return Ok(Self::Memory(if list.is_empty() { one_by_one(&packed, closed)? } else { side_by_side(&packed, &list, closed)? }));
        }
        if head[..2] == [0x1f,0x8b] {
            // (its last bytes say how much comes out of it; what does is counted all the same)
            file.seek(SeekFrom::End(-4))?;
            let mut all = [0; 4];
            file.read_exact(&mut all)?;
            ensure!(u32::from_le_bytes(all) as u64 <= FILE, TooLarge);
            file.seek(SeekFrom::Start(0))?;
            return Ok(Self::Memory(limited(flate2::read::GzDecoder::new(BufReader::new(file)), FILE, closed)?));
        }
        if size > whole { return Ok(Self::Disk(Mutex::new(file), size)); }
        Ok(Self::Memory(read_all(file, size, whole, closed)?))
    }

    fn len(&self) -> u64 { match self { Self::Memory(b) => b.len() as u64, Self::Disk(_, n) | Self::Packed(_, n) => *n } }

    fn at(&self, from: u64, n: usize) -> Result<Cow<'_, [u8]>> {
        ensure!(from.checked_add(n as u64).is_some_and(|end| end <= self.len()), "truncated");
        match self {
            Self::Memory(b) => Ok(Cow::Borrowed(&b[from as usize..][..n])),
            Self::Disk(file, _) => {
                let mut file = file.lock().unwrap_or_else(|e| e.into_inner());
                file.seek(SeekFrom::Start(from))?;
                let mut bytes = Vec::new();
                bytes.try_reserve_exact(n).map_err(|_| TooLarge)?;
                ensure!(file.by_ref().take(n as u64).read_to_end(&mut bytes)? == n, "truncated");
                Ok(Cow::Owned(bytes))
            }
            Self::Packed(packed, _) => Ok(Cow::Owned(packed.lock().unwrap_or_else(|e| e.into_inner()).at(from, n)?)),
        }
    }
}

/// Goes through the bytes from one place to the next.
struct Walk<'a> { bytes: &'a Bytes, at: u64 }

impl Read for Walk<'_> {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        let n = (self.bytes.len().saturating_sub(self.at)).min(to.len() as u64) as usize;
        to[..n].copy_from_slice(&self.bytes.at(self.at, n).map_err(io::Error::other)?);
        self.at += n as u64;
        Ok(n)
    }
}

impl Seek for Walk<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let to = match to { SeekFrom::Start(n) => Some(n), SeekFrom::Current(n) => self.at.checked_add_signed(n), SeekFrom::End(n) => self.bytes.len().checked_add_signed(n) };
        self.at = to.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

/// A piece that was packed alone: where it is in the file and how long, and the same for what comes out of it.
struct Frame { from: u64, packed: usize, place: u64, open: usize }

/// A file of which only the pieces are unpacked that are looked at.
pub(super) struct Packed { file: File, list: Vec<Frame>, kept: VecDeque<(usize, Vec<u8>)>, left: u64, decoder: zstd::bulk::Decompressor<'static> }

impl Packed {
    fn at(&mut self, from: u64, n: usize) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        out.try_reserve_exact(n).map_err(|_| TooLarge)?;
        let mut i = self.list.partition_point(|f| f.place+f.open as u64 <= from);
        while out.len() < n {
            let skip = (from+out.len() as u64-self.list.get(i).context("frame")?.place) as usize;
            let open = self.open(i)?;
            out.extend_from_slice(&open[skip..(skip+n-out.len()).min(open.len())]);
            i += 1;
        }
        Ok(out)
    }

    fn open(&mut self, i: usize) -> Result<&[u8]> {
        // (the one that was used last stands at the end)
        if let Some(k) = self.kept.iter().rposition(|k| k.0 == i) {
            if k+1 < self.kept.len() && let Some(one) = self.kept.remove(k) { self.kept.push_back(one); }
        } else {
            let f = &self.list[i];
            self.left = self.left.checked_sub(f.open as u64).ok_or(TooLarge)?;
            let (mut packed, mut open) = (vec![0; f.packed], vec![0; f.open]);
            self.file.seek(SeekFrom::Start(f.from))?;
            self.file.read_exact(&mut packed)?;
            ensure!(self.decoder.decompress_to_buffer(&packed, &mut open[..])? == f.open, "frame");
            while self.kept.iter().map(|k| k.1.len()).sum::<usize>()+f.open > KEPT && self.kept.pop_front().is_some() {}
            self.kept.push_back((i, open));
        }
        Ok(self.kept.back().map_or(&[], |k| &k.1))
    }
}

/// What comes out counts, not what the file says about it: a few kilobytes can be unpacked to gigabytes.
pub(super) fn limited(mut from: impl Read, most: u64, closed: &AtomicBool) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    loop {
        ensure!(!closed.load(Relaxed), "closed");
        let left = (most+1).saturating_sub(bytes.len() as u64) as usize;
        ensure!(left > 0, TooLarge);
        let piece = left.min(4<<20);
        // (twice as long each time, but never longer than what may come)
        if bytes.capacity()-bytes.len() < piece { bytes.try_reserve_exact(piece.max(bytes.len().min(left))+64).map_err(|_| TooLarge)?; }
        if from.by_ref().take(piece as u64).read_to_end(&mut bytes)? == 0 { return Ok(bytes); }
    }
}

fn one_by_one(packed: &[u8], closed: &AtomicBool) -> Result<Vec<u8>> {
    let mut decoder = zstd::stream::read::Decoder::with_buffer(packed)?;
    decoder.window_log_max(26)?;
    limited(decoder, FILE, closed)
}

/// The pieces of a packed file, which Blender lists at its end. None if there is no such list, or one that cannot be right.
fn frames(file: &mut File, size: u64) -> Result<Vec<Frame>> {
    let mut last = [0; 9];
    if size < 32 { return Ok(Vec::new()); }
    file.seek(SeekFrom::Start(size-9))?;
    file.read_exact(&mut last)?;
    let u32_at = |b: &[u8], at: usize| u32::from_le_bytes([b[at],b[at+1],b[at+2],b[at+3]]);
    let (n, wide) = (u32_at(&last, 0) as usize, if last[4]&128 > 0 { 12 } else { 8 });
    if u32_at(&last, 5) != 0x8F92_EAB1 || n > 1<<20 || (n*wide) as u64 > size-9 { return Ok(Vec::new()); }
    let first = size-9-(n*wide) as u64;
    let mut table = vec![0; n*wide];
    file.seek(SeekFrom::Start(first))?;
    file.read_exact(&mut table)?;
    let (mut list, mut from, mut place) = (Vec::with_capacity(n), 0, 0);
    for f in table.chunks_exact(wide) {
        let (packed, open) = (u32_at(f, 0) as usize, u32_at(f, 4) as usize);
        // (the largest that Blender writes has 2 MB)
        if packed.max(open) > 16<<20 { return Ok(Vec::new()); }
        list.push(Frame { from, packed, place, open });
        from += packed as u64;
        place += open as u64;
    }
    Ok(if from <= first { list } else { Vec::new() })
}

/// Each frame into its own place, so none can bring out more than was counted for it.
fn side_by_side(packed: &[u8], list: &[Frame], closed: &AtomicBool) -> Result<Vec<u8>> {
    let mut out = vec![0u8; list.iter().map(|f| f.open).sum()];
    let mut rest = out.as_mut_slice();
    let places: Vec<_> = list.iter().map(|f| {
        let (place, after) = std::mem::take(&mut rest).split_at_mut(f.open);
        rest = after;
        Mutex::new((&packed[f.from as usize..][..f.packed], place))
    }).collect();
    let (next, failed) = (AtomicUsize::new(0), AtomicBool::new(false));
    let work = || {
        let Ok(mut decoder) = zstd::bulk::Decompressor::new() else { failed.store(true, Relaxed); return };
        while let Some(place) = places.get(next.fetch_add(1, Relaxed)) {
            if failed.load(Relaxed) || closed.load(Relaxed) { return; }
            let mut place = place.lock().unwrap_or_else(|e| e.into_inner());
            let (from, to) = &mut *place;
            if decoder.decompress_to_buffer(from, &mut **to).ok() != Some(to.len()) { failed.store(true, Relaxed); }
        }
    };
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 8).min(list.len().max(1));
    std::thread::scope(|s| { for _ in 1..threads { s.spawn(work); } work(); });
    drop(places);
    ensure!(!closed.load(Relaxed), "closed");
    ensure!(!failed.into_inner(), "frame");
    Ok(out)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind { Pointer, Float, Double, Int, Short, Char, Byte, Long, Struct(usize), Other }

#[derive(Debug)]
struct Field { kind: Kind, at: usize, count: usize }

pub struct Struct { pub name: String, size: usize, fields: HashMap<String, Field> }

/// The list of structures.
fn structures(b: &[u8]) -> Result<Vec<Struct>> {
    let mut at = 0usize;
    fn take<'a>(b: &'a [u8], at: &mut usize, n: usize) -> Result<&'a [u8]> {
        let part = b.get(*at..).and_then(|b| b.get(..n)).context("dna")?;
        *at += n;
        Ok(part)
    }
    fn count(b: &[u8], at: &mut usize, code: &[u8], most: usize) -> Result<usize> {
        *at = at.next_multiple_of(4);
        ensure!(take(b, at, 4)? == code, "dna");
        let n = u32::from_le_bytes(*take(b, at, 4)?.first_chunk().unwrap()) as usize;
        ensure!(n <= most, "dna");
        Ok(n)
    }
    fn names<'a>(b: &'a [u8], at: &mut usize, n: usize) -> Result<Vec<Cow<'a, str>>> {
        (0..n).map(|_| {
            let rest = b.get(*at..).context("dna")?;
            let end = rest.iter().position(|&c| c == 0).context("dna")?;
            *at += end+1;
            Ok(String::from_utf8_lossy(&rest[..end]))
        }).collect()
    }
    ensure!(take(b, &mut at, 4)? == b"SDNA", "dna");
    let n = count(b, &mut at, b"NAME", 100_000)?;
    let fields = names(b, &mut at, n)?;
    let n = count(b, &mut at, b"TYPE", 20_000)?;
    let types = names(b, &mut at, n)?;
    at = at.next_multiple_of(4);
    ensure!(take(b, &mut at, 4)? == b"TLEN", "dna");
    let short = |b: &[u8]| u16::from_le_bytes([b[0],b[1]]) as usize;
    let sizes: Vec<usize> = take(b, &mut at, types.len()*2)?.chunks_exact(2).map(short).collect();
    let n = count(b, &mut at, b"STRC", 20_000)?;
    let mut listed = Vec::with_capacity(n);
    let mut number = HashMap::new();
    let mut left = 200_000usize;
    for i in 0..n {
        let head = take(b, &mut at, 4)?;
        let (kind, n) = (short(head), short(&head[2..]));
        left = left.checked_sub(n).context("dna")?;
        number.insert(kind, i);
        listed.push((kind, take(b, &mut at, n*4)?));
    }
    listed.into_iter().map(|(kind, list)| {
        let (mut place, mut all) = (0usize, HashMap::new());
        for f in list.chunks_exact(4) {
            let (of, name) = (short(f), fields.get(short(&f[2..])).context("dna")?);
            // `mat[4][4]`, `*next`, `(*call)()`
            let mut parts = name.split('[');
            let plain = parts.next().unwrap_or_default();
            let count = parts.try_fold(1usize, |n, p| n.checked_mul(p.trim_end_matches(']').parse().ok()?)).filter(|&n| n < 1<<24).context("dna")?;
            let pointer = plain.starts_with(['*','(']);
            let kind = if pointer { Kind::Pointer } else { match types.get(of).context("dna")?.as_ref() {
                "float" => Kind::Float, "double" => Kind::Double, "int" => Kind::Int, "short" => Kind::Short,
                "char" | "int8_t" => Kind::Char, "uchar" | "uint8_t" => Kind::Byte, "int64_t" => Kind::Long,
                _ => number.get(&of).map_or(Kind::Other, |&i| Kind::Struct(i)),
            } };
            all.insert(plain.trim_matches(['*','(',')']).to_string(), Field { kind, at: place, count });
            place = count.checked_mul(if pointer { 8 } else { sizes[of] }).and_then(|n| place.checked_add(n)).context("dna")?;
        }
        Ok(Struct { name: types.get(kind).context("dna")?.to_string(), size: sizes[kind], fields: all })
    }).collect()
}

#[derive(Clone, Copy)]
struct Block { code: [u8; 4], kind: u32, count: u32, owner: u32, address: u64, at: u64, size: u64 }

pub struct Blend {
    bytes: Bytes,
    blocks: Vec<Block>,
    structs: Vec<Struct>,
    /// The large things by their address.
    large: HashMap<u64, u32>,
    /// What belongs to each, by its owner and its address.
    small: Vec<(u32, u64, u32)>,
    /// 293 is Blender 2.93, 402 is 4.2.
    pub version: u32,
    left: Cell<usize>,
    closed: Arc<AtomicBool>,
}

impl Blend {
    pub fn open(path: &Path, room: &mut Room, closed: &Arc<AtomicBool>) -> Result<Self> { Self::of(Bytes::open(path, WHOLE, closed)?, room, closed) }

    pub(super) fn of(bytes: Bytes, room: &mut Room, closed: &Arc<AtomicBool>) -> Result<Self> {
        let (version, mut blocks) = blocks(BufReader::new(Walk { bytes: &bytes, at: 0 }), bytes.len(), room, closed)?;
        let dna = blocks.iter().find(|b| &b.code == b"DNA1").context("dna")?;
        ensure!(dna.size <= 4<<20, "dna");
        let structs = structures(&bytes.at(dna.at, dna.size as usize)?)?;
        room.take(blocks.len()*48)?;
        let (mut large, mut small, mut owner) = (HashMap::new(), Vec::new(), 0);
        for (i, b) in blocks.iter_mut().enumerate() {
            if &b.code == b"DATA" { small.push((owner, b.address, i as u32)); } else { owner = i as u32; large.insert(b.address, owner); }
            b.owner = owner;
        }
        small.sort_unstable();
        Ok(Self { bytes, blocks, structs, large, small, version, left: Cell::new(SMALL), closed: closed.clone() })
    }

    /// The first block with that code.
    pub fn first(&self, code: &[u8; 4]) -> Option<Item<'_>> { self.item(self.blocks.iter().position(|b| &b.code == code)?) }

    fn find(&self, owner: u32, address: u64) -> Option<usize> {
        if address == 0 { return None; }
        let i = self.small.partition_point(|s| (s.0, s.1) < (owner, address));
        if let Some(s) = self.small.get(i).filter(|s| (s.0, s.1) == (owner, address)) { return Some(s.2 as usize); }
        self.large.get(&address).map(|&i| i as usize)
    }

    fn item(&self, block: usize) -> Option<Item<'_>> {
        let b = self.blocks.get(block)?;
        let kind = self.structs.get(b.kind as usize)?;
        if b.size > ONE as u64 || b.size < kind.size as u64 || self.closed.load(Relaxed) { return None; }
        let copied = if matches!(self.bytes, Bytes::Memory(_)) { 0 } else { b.size as usize };
        self.count(copied)?;
        let data = match self.bytes.at(b.at, b.size as usize).ok()? { Cow::Borrowed(b) => Data::Here(b), Cow::Owned(b) => Data::Copy(b.into()) };
        Some(Item { file: self, block, kind, at: 0, data })
    }

    fn count(&self, bytes: usize) -> Option<()> {
        let left = self.left.get().checked_sub(bytes+size_of::<Item>());
        self.left.set(left.unwrap_or(0));
        left.map(|_| ())
    }

    /// More was asked for than one file may have, so something is missing.
    pub fn spent(&self) -> bool { self.left.get() == 0 }
}

/// The version and the blocks. The heads of the blocks stand between them, so the whole file is walked through once.
fn blocks(mut from: BufReader<Walk>, length: u64, room: &mut Room, closed: &AtomicBool) -> Result<(u32, Vec<Block>)> {
    let mut head = [0; 12];
    from.read_exact(&mut head)?;
    ensure!(head.starts_with(b"BLENDER"), "header");
    let number = |b: &[u8]| -> Result<u32> { Ok(std::str::from_utf8(b)?.parse()?) };
    // `BLENDER-v405`: addresses of 64 bits, the small end first. `BLENDER17-01v0502` since 5.0; the first number is its length.
    let (wide, version, mut at) = if head[7] == b'-' {
        ensure!(head[8] == b'v', "header");
        (false, number(&head[9..12])?, 12)
    } else {
        ensure!(&head[7..12] == b"17-01", "header");
        let mut rest = [0; 5];
        from.read_exact(&mut rest)?;
        ensure!(rest[0] == b'v', "header");
        (true, number(&rest[1..])?, 17)
    };
    let mut blocks = Vec::new();
    loop {
        if blocks.len()%1024 == 0 {
            ensure!(!closed.load(Relaxed), "closed");
            // (a list twice as long is made before the one that has become too short is gone)
            room.take(1024*3*size_of::<Block>())?;
        }
        let mut b = [0; 32];
        let n = if wide { 32 } else { 24 };
        from.read_exact(&mut b[..n]).context("truncated")?;
        let four = |at: usize| u32::from_le_bytes([b[at],b[at+1],b[at+2],b[at+3]]);
        let eight = |at: usize| four(at) as u64 | (four(at+4) as u64)<<32;
        let code = [b[0],b[1],b[2],b[3]];
        if &code == b"ENDB" { return Ok((version, blocks)); }
        at += n as u64;
        let (size, address, kind, count) = if wide { (eight(16), eight(8), four(4), eight(24).min(u32::MAX as u64) as u32) } else { (four(4) as u64, eight(8), four(16), four(20)) };
        ensure!(at.checked_add(size).is_some_and(|end| end <= length), "truncated");
        blocks.push(Block { code, kind, count, owner: 0, address, at, size });
        from.seek_relative(size as i64)?;
        at += size;
    }
}

/// A block: where it is in memory, or a copy from the disk that all its parts share.
#[derive(Clone)]
enum Data<'a> { Here(&'a [u8]), Copy(Rc<[u8]>) }

impl Deref for Data<'_> {
    type Target = [u8];
    fn deref(&self) -> &[u8] { match self { Self::Here(b) => b, Self::Copy(b) => b } }
}

/// A structure somewhere in the file.
#[derive(Clone)]
pub struct Item<'a> { file: &'a Blend, block: usize, pub kind: &'a Struct, at: usize, data: Data<'a> }

impl<'a> Item<'a> {
    /// The address it had: what points to it has the same number.
    pub fn address(&self) -> u64 { self.file.blocks[self.block].address+self.at as u64 }
    /// For a large thing: which one.
    pub fn number(&self) -> usize { self.block }
    pub fn code(&self) -> [u8; 4] { self.file.blocks[self.block].code }
    pub fn has(&self, name: &str) -> bool { self.kind.fields.contains_key(name) }

    fn field(&self, name: &str) -> Option<&'a Field> { self.kind.fields.get(name) }

    fn values<const N: usize>(&self, name: &str) -> Option<(Kind, impl Iterator<Item = [u8; N]> + '_)> {
        let f = self.field(name)?;
        let bytes = self.data.get(self.at.checked_add(f.at)?..)?.get(..f.count.checked_mul(N)?)?;
        Some((f.kind, bytes.chunks_exact(N).map(|b| *b.first_chunk().unwrap())))
    }

    /// A whole number of any size; 0 if there is no such field.
    pub fn int(&self, name: &str) -> i64 {
        let Some(f) = self.field(name) else { return 0 };
        match f.kind {
            Kind::Int => self.values::<4>(name).and_then(|(_, mut v)| v.next()).map_or(0, |b| i32::from_le_bytes(b) as i64),
            Kind::Short => self.values::<2>(name).and_then(|(_, mut v)| v.next()).map_or(0, |b| i16::from_le_bytes(b) as i64),
            Kind::Char => self.values::<1>(name).and_then(|(_, mut v)| v.next()).map_or(0, |b| b[0] as i8 as i64),
            Kind::Byte => self.values::<1>(name).and_then(|(_, mut v)| v.next()).map_or(0, |b| b[0] as i64),
            Kind::Long => self.values::<8>(name).and_then(|(_, mut v)| v.next()).map_or(0, i64::from_le_bytes),
            _ => 0,
        }
    }

    pub fn floats<const N: usize>(&self, name: &str) -> Option<[f64; N]> {
        let (kind, mut v) = self.values::<4>(name)?;
        if kind != Kind::Float { return None; }
        let mut out = [0.; N];
        for o in &mut out { *o = f32::from_le_bytes(v.next()?) as f64; }
        out.iter().all(|v| v.is_finite()).then_some(out)
    }

    pub fn float(&self, name: &str) -> Option<f64> { self.floats::<1>(name).map(|[v]| v) }

    pub fn pointer(&self, name: &str) -> u64 {
        match self.values::<8>(name) { Some((Kind::Pointer, mut v)) => v.next().map_or(0, u64::from_le_bytes), _ => 0 }
    }

    /// Letters that stand in the structure itself.
    pub fn text(&self, name: &str) -> String {
        let Some((Kind::Char, v)) = self.values::<1>(name) else { return String::new() };
        String::from_utf8_lossy(&v.map(|[b]| b).take_while(|&b| b != 0).collect::<Vec<_>>()).into_owned()
    }

    /// A structure in this one.
    pub fn part(&self, name: &str) -> Option<Item<'a>> {
        let f = self.field(name)?;
        let Kind::Struct(kind) = f.kind else { return None };
        let kind = &self.file.structs[kind];
        let at = self.at+f.at;
        (at.checked_add(kind.size)? <= self.data.len()).then(|| Item { at, kind, ..self.clone() })
    }

    fn there(&self, address: u64) -> Option<usize> { self.file.find(self.file.blocks[self.block].owner, address) }

    /// The structure that a pointer leads to.
    pub fn to(&self, name: &str) -> Option<Item<'a>> { self.file.item(self.there(self.pointer(name))?) }

    /// The structures that stand one after the other where a pointer leads, `most` of them at most.
    pub fn row(&self, name: &str, most: usize) -> Vec<Item<'a>> {
        let Some(first) = self.to(name) else { return Vec::new() };
        let size = first.kind.size.max(1);
        let n = (first.data.len()/size).min(self.file.blocks[first.block].count as usize).min(most);
        (0..n).map(|i| Item { at: i*size, ..first.clone() }).collect()
    }

    /// The things in a list. Each begins with the address of the next one, whatever its structure calls that.
    pub fn list(&self, name: &str) -> Vec<Item<'a>> {
        let mut out = Vec::new();
        let mut next = self.part(name).and_then(|l| l.to("first"));
        // (one that comes again, however late: the list goes round)
        let mut met = None;
        while let Some(item) = next.filter(|i| out.len() < LIST && Some(i.block) != met) {
            if out.len().is_power_of_two() { met = Some(item.block); }
            let address = item.data.first_chunk().map_or(0, |b| u64::from_le_bytes(*b));
            next = item.there(address).and_then(|b| self.file.item(b));
            out.push(item);
        }
        out
    }

    /// Pointers to large things that stand one after the other where this one leads.
    pub fn pointers(&self, name: &str, most: usize) -> Vec<Option<Item<'a>>> {
        let Some(bytes) = self.whole(name, ONE) else { return Vec::new() };
        bytes.chunks_exact(8).take(most).map(|b| self.file.item(self.there(u64::from_le_bytes(*b.first_chunk().unwrap()))?)).collect()
    }

    /// The first `n` bytes where a pointer leads: numbers of a mesh, a picture. None if there are fewer.
    pub fn bytes(&self, name: &str, n: usize) -> Option<Cow<'a, [u8]>> {
        let b = self.file.blocks[self.there(self.pointer(name))?];
        if b.size < n as u64 || self.file.closed.load(Relaxed) { return None; }
        self.file.count(0)?;
        self.file.bytes.at(b.at, n).ok()
    }

    /// All bytes there, unless they are more than `most`.
    pub fn whole(&self, name: &str, most: usize) -> Option<Cow<'a, [u8]>> {
        let size = self.file.blocks[self.there(self.pointer(name))?].size;
        if size > most as u64 { return None; }
        self.bytes(name, size as usize)
    }

    pub fn string(&self, name: &str) -> String {
        self.whole(name, 4096).map_or_else(String::new, |b| String::from_utf8_lossy(b.split(|&c| c == 0).next().unwrap_or_default()).into_owned())
    }

    /// Where a field of the structures in a list stands, and how large each of them is.
    pub fn layout(&self, structure: &str, field: &str) -> Option<(usize, usize)> {
        let s = self.file.structs.iter().find(|s| s.name == structure)?;
        Some((s.fields.get(field)?.at, s.size))
    }

    pub fn version(&self) -> u32 { self.file.version }
}
