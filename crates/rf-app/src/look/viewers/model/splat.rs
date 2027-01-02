//! Gaussian splats: a place photographed from many sides, kept as millions of soft coloured ellipses. Drawn on the processor: they are
//! blended from the nearest to the farthest, one square of the picture at a time, and a square that is covered is left early.
//!
//! PLY as the training programs write it, the packed PLY of SuperSplat, SPLAT, and SPZ. The colours are those seen from straight ahead:
//! how they change with the angle (the spherical harmonics) is not read.
use super::{FILE, mesh::Point, ply::{self, Column, Header}, raster::{Camera, Picture}};
use anyhow::{Context, Result, ensure};
use rf_win::thumbs::Bgra;
use std::{fs::File, io::{BufReader, Read, Seek, SeekFrom}, path::Path, sync::{Mutex, OnceLock, atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed}}};

/// The most splats kept: 120 MB.
const MOST: usize = 3_000_000;

#[derive(Clone, Copy)]
struct Splat {
    at: Point,
    /// How it spreads: xx, xy, xz, yy, yz, zz.
    spread: [f32; 6],
    /// Red, green, blue, and how solid it is.
    color: [u8; 4],
}

/// The usual first term of the colours, as a share of full light.
fn first(v: f32) -> f32 { 0.5+0.282_094_8*v }

fn byte(v: f32) -> u8 { (v*255.+0.5) as u8 }

impl Splat {
    /// `scale`: along its own axes. `turn`: a quaternion, w first.
    fn new(at: Point, scale: Point, turn: [f32; 4], color: [u8; 4]) -> Option<Self> {
        let long = turn.iter().map(|v| v*v).sum::<f32>().sqrt();
        let [w,x,y,z] = turn.map(|v| v/long);
        let r = [[1.-2.*(y*y+z*z), 2.*(x*y-z*w), 2.*(x*z+y*w)], [2.*(x*y+z*w), 1.-2.*(x*x+z*z), 2.*(y*z-x*w)], [2.*(x*z-y*w), 2.*(y*z+x*w), 1.-2.*(x*x+y*y)]];
        let s = scale.map(|v| v*v);
        let of = |i: usize, j: usize| (0..3).map(|k| r[i][k]*r[j][k]*s[k]).sum::<f32>();
        let spread = [of(0,0),of(0,1),of(0,2),of(1,1),of(1,2),of(2,2)];
        // (what nobody can see is not kept)
        (color[3] > 2 && at.iter().chain(&spread).all(|v| v.abs() < 1e12)).then_some(Self { at, spread, color })
    }

    /// From files where y points down and z away, as the cameras of the training programs have it.
    fn upright(mut self) -> Self {
        self.at = [self.at[0],-self.at[1],-self.at[2]];
        (self.spread[1], self.spread[2]) = (-self.spread[1], -self.spread[2]);
        self
    }

    fn area(&self) -> f32 {
        let [a,b,c,d,e,f] = self.spread;
        (a*d-b*b+a*f-c*c+d*f-e*e).max(0.).sqrt()
    }
}

pub struct Splats {
    /// Brought to the size of 1 around what the picture shows, and those that are seen most come first.
    splats: Vec<Splat>,
    pub all: u64,
}

/// Whether a PLY file holds splats that are read here.
pub fn is_splat(head: &[u8]) -> bool { Header::read(head).is_ok_and(|h| !h.text && (usual(&h).is_some() || packed(&h).is_some())) }

struct Usual { place: [Column; 3], scale: [Column; 3], turn: [Column; 4], color: [Column; 3], solid: Column }

/// The columns, the size of a record, how many there are, and where the first stands.
fn usual(h: &Header) -> Option<(Usual, usize, u64, usize)> {
    let (v, start) = h.points()?;
    let [a,b,c] = v.three([&["rot_0"],&["rot_1"],&["rot_2"]])?;
    Some((Usual {
        place: v.place()?, scale: v.three([&["scale_0"],&["scale_1"],&["scale_2"]])?, turn: [a,b,c,v.column(&["rot_3"])?],
        color: v.three([&["f_dc_0"],&["f_dc_1"],&["f_dc_2"]])?, solid: v.column(&["opacity"])?,
    }, v.size, v.count, start))
}

/// SuperSplat's: each 256 splats have a box, and say in 11 or 10 bits where in it they are.
struct Packed { low: [[Column; 3]; 2], high: [[Column; 3]; 2], colors: Option<[[Column; 3]; 2]>, chunk: usize, chunks: u64, words: [Column; 4], size: usize, count: u64 }

fn packed(h: &Header) -> Option<Packed> {
    let [c, v, ..] = &h.elements[..] else { return None };
    if c.name != "chunk" || v.name != "vertex" || c.size == 0 || v.size == 0 { return None; }
    let three = |a, b, d| c.three([&[a],&[b],&[d]]);
    let [p,r,s] = v.three([&["packed_position"],&["packed_rotation"],&["packed_scale"]])?;
    Some(Packed {
        low: [three("min_x","min_y","min_z")?, three("min_scale_x","min_scale_y","min_scale_z")?],
        high: [three("max_x","max_y","max_z")?, three("max_scale_x","max_scale_y","max_scale_z")?],
        colors: three("min_r","min_g","min_b").zip(three("max_r","max_g","max_b")).map(|(a,b)| [a,b]),
        chunk: c.size, chunks: c.count, words: [p,r,s,v.column(&["packed_color"])?], size: v.size, count: v.count,
    })
}

/// Reads records of one size with several threads, every `step`th of them.
fn records(path: &Path, start: u64, size: usize, count: u64, closed: &AtomicBool, make: impl Fn(u64, &[u8]) -> Option<Splat> + Sync) -> Result<(Vec<Splat>, u64)> {
    let length = File::open(path)?.metadata()?.len();
    // (a file that was not copied to the end shows what it has)
    let count = count.min(length.saturating_sub(start)/size as u64);
    let step = count.div_ceil(MOST as u64).max(1) as usize;
    // a whole number of steps, so that each piece begins with one that is kept
    let each = ((4 << 20)/size/step).max(1) as u64*step as u64;
    let pieces: Vec<Mutex<Vec<Splat>>> = (0..count.div_ceil(each)).map(|_| Mutex::default()).collect();
    let next = AtomicUsize::new(0);
    let work = || -> Result<()> {
        let mut file = File::open(path)?;
        let mut buffer = Vec::new();
        loop {
            let n = next.fetch_add(1, Relaxed);
            let Some(piece) = pieces.get(n) else { return Ok(()) };
            ensure!(!closed.load(Relaxed), "closed");
            let from = n as u64*each;
            file.seek(SeekFrom::Start(start+from*size as u64))?;
            buffer.clear();
            file.by_ref().take(each.min(count-from)*size as u64).read_to_end(&mut buffer)?;
            let mut out = Vec::with_capacity(buffer.len()/size/step+1);
            for (i, record) in buffer.chunks_exact(size).enumerate().step_by(step) { out.extend(make(from+i as u64, record)); }
            // those that are left cover for the others
            if step > 1 { for s in &mut out { s.spread = s.spread.map(|v| v*step as f32); } }
            *piece.lock().unwrap() = out;
        }
    };
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 6);
    std::thread::scope(|s| -> Result<()> {
        let others: Vec<_> = (1..threads).map(|_| s.spawn(work)).collect();
        work()?;
        for other in others { other.join().map_err(|_| anyhow::anyhow!("thread"))??; }
        Ok(())
    })?;
    let mut splats = Vec::new();
    for piece in pieces { splats.append(&mut piece.into_inner().unwrap()); }
    Ok((splats, count))
}

/// `bits` of a number from `at` up, as a share of the most they can say.
fn share(v: u32, at: u32, bits: u32) -> f32 { let most = (1u32 << bits)-1; (v>>at & most) as f32/most as f32 }

/// Three parts of a quaternion; the fourth, the largest, is what is missing to 1. `which`: its place among the four.
fn turn([a,b,c]: [f32; 3], which: u32) -> [f32; 4] {
    let m = (1.-a*a-b*b-c*c).max(0.).sqrt();
    match which { 0 => [m,a,b,c], 1 => [a,m,b,c], 2 => [a,b,m,c], _ => [a,b,c,m] }
}

fn ply(path: &Path, head: &[u8], closed: &AtomicBool) -> Result<(Vec<Splat>, u64)> {
    let header = Header::read(head)?;
    if let Some((c, size, count, start)) = usual(&header) {
        return records(path, start as u64, size, count, closed, |_, r| {
            let three = |c: [Column; 3]| c.map(|c| c.get(r) as f32);
            let [red,green,blue] = three(c.color).map(|v| byte(first(v)));
            let solid = byte(1./(1.+(-c.solid.get(r) as f32).exp()));
            Splat::new(three(c.place), three(c.scale).map(f32::exp), c.turn.map(|c| c.get(r) as f32), [red,green,blue,solid]).map(Splat::upright)
        });
    }
    let p = packed(&header).context("splats")?;
    let boxes = p.chunks.checked_mul(p.chunk as u64).filter(|&n| n <= 64 << 20).context("chunks")?;
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(header.end as u64))?;
    let mut chunks = Vec::new();
    file.take(boxes).read_to_end(&mut chunks)?;
    records(path, header.end as u64+boxes, p.size, p.count, closed, |i, r| {
        let at = usize::try_from(i/256).ok()?.checked_mul(p.chunk)?;
        let own = chunks.get(at..)?.get(..p.chunk)?;
        let [place, spin, scale, color] = p.words.map(|c| c.get(r) as u32);
        let within = |v: [f32; 3], low: [Column; 3], high: [Column; 3]| -> Point { std::array::from_fn(|k| {
            let (l, h) = (low[k].get(own) as f32, high[k].get(own) as f32);
            l+(h-l)*v[k]
        }) };
        let three = |v| [share(v,21,11),share(v,11,10),share(v,0,11)];
        let mut light = [24,16,8].map(|at| share(color,at,8));
        if let Some([low,high]) = p.colors { light = within(light,low,high); }
        let [red,green,blue] = light.map(byte);
        let q = turn([20,10,0].map(|at| (share(spin,at,10)-0.5)*std::f32::consts::SQRT_2), spin>>30);
        Splat::new(within(three(place),p.low[0],p.high[0]), within(three(scale),p.low[1],p.high[1]).map(f32::exp), q, [red,green,blue,color as u8]).map(Splat::upright)
    })
}

/// 32 bytes each: the place, the size, the colour, and the turn in four bytes.
fn splat(path: &Path, closed: &AtomicBool) -> Result<(Vec<Splat>, u64)> {
    records(path, 0, 32, u64::MAX, closed, |_, r| {
        let three = |at: usize| [at,at+4,at+8].map(|i| f32::from_le_bytes([r[i],r[i+1],r[i+2],r[i+3]]));
        Splat::new(three(0), three(12), [28,29,30,31].map(|i| (r[i] as f32-128.)/128.), [r[24],r[25],r[26],r[27]]).map(Splat::upright)
    })
}

/// Every `step`th of `count` records of a packed stream. The others are thrown away as they come, so that a file of 20 million does not
/// need the memory for all of them.
pub(super) fn thinned(mut stream: impl Read, size: usize, count: usize, step: usize, closed: &AtomicBool) -> Result<Vec<u8>> {
    // a whole number of steps, so that each piece begins with one that is kept
    let each = ((64 << 10)/size/step).max(1)*step;
    let (mut piece, mut out) = (vec![0; each.min(count)*size], Vec::new());
    let mut left = count;
    while left > 0 {
        ensure!(!closed.load(Relaxed), "closed");
        let piece = &mut piece[..each.min(left)*size];
        stream.read_exact(piece)?;
        if step == 1 { out.extend_from_slice(piece); } else { for record in piece.chunks_exact(size).step_by(step) { out.extend_from_slice(record); } }
        left -= each.min(left);
    }
    Ok(out)
}

/// Niantic's: all places, then all alphas, colours, sizes and turns, packed as one stream (up to version 3) or one each.
fn spz(path: &Path, closed: &AtomicBool) -> Result<(Vec<Splat>, u64)> {
    let mut file = File::open(path)?;
    ensure!(file.metadata()?.len() <= FILE, super::mesh::TooLarge);
    let number = |b: &[u8], at: usize| -> Result<u32> { super::mesh::u32_at(b, at) };
    // (the last four bytes are there from version 4: where the list of the parts is)
    let mut head = [0; 20];
    file.read_exact(&mut head)?;
    let split = head.starts_with(b"NGSP");
    let mut stream = flate2::read::GzDecoder::new(BufReader::new(File::open(path)?));
    if !split { stream.read_exact(&mut head[..16])?; }
    ensure!(head.starts_with(b"NGSP"), "spz");
    let (version, count) = (number(&head,4)?, number(&head,8)? as usize);
    ensure!((2..=4).contains(&version) && split == (version == 4), "version");
    // (without the colours of other angles, which come last, a splat takes 20 bytes at most)
    ensure!(count <= 20_000_000, super::mesh::TooLarge);
    let step = count.div_ceil(MOST).max(1);
    let sizes = [9, 1, 3, 3, if version == 2 { 3 } else { 4 }];
    let mut parts: [Vec<u8>; 5] = Default::default();
    let (mut list, mut from) = ([0; 80], 0);
    if split {
        let at = number(&head,16)? as u64;
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(&mut list)?;
        // (the places begin after the list, which counts the parts that are there)
        from = at+head[15] as u64*16;
    }
    for (i, (part, size)) in parts.iter_mut().zip(sizes).enumerate() {
        *part = if split {
            let long = u64::from_le_bytes(*list[i*16..].first_chunk().context("list")?);
            file.seek(SeekFrom::Start(from))?;
            from = from.checked_add(long).context("list")?;
            thinned(zstd::stream::read::Decoder::new((&file).take(long))?, size, count, step, closed)?
        } else { thinned(&mut stream, size, count, step, closed)? };
    }
    let [places, solid, colors, scales, turns] = parts;
    let unit = 1./(1u32 << head[13].min(23)) as f32;
    let splats = (0..solid.len()).filter_map(|i| {
        let at = std::array::from_fn(|k| { let b = &places[i*9+k*3..]; (i32::from_le_bytes([0,b[0],b[1],b[2]]) >> 8) as f32*unit });
        let scale = std::array::from_fn(|k| (scales[i*3+k] as f32/16.-10.).exp()*(step as f32).sqrt());
        let [r,g,b] = std::array::from_fn(|k| byte(first((colors[i*3+k] as f32/255.-0.5)/0.15)));
        // x, y, z and w here
        let [x,y,z,w] = if version == 2 {
            let [x,y,z] = std::array::from_fn(|k| turns[i*3+k] as f32/127.5-1.);
            turn([x,y,z],3)
        } else {
            let v = u32::from_le_bytes([turns[i*4],turns[i*4+1],turns[i*4+2],turns[i*4+3]]);
            // a sign and nine bits each
            turn([20,10,0].map(|at| share(v,at,9)*std::f32::consts::FRAC_1_SQRT_2*if v>>(at+9) & 1 == 1 { -1. } else { 1. }), v>>30)
        };
        Splat::new(at, scale, [w,x,y,z], [r,g,b,solid[i]])
    }).collect();
    Ok((splats, count as u64))
}

/// On the screen: the middle, the inverse of the spread, how far it reaches, its colour.
struct Flat { x: f32, y: f32, a: f32, b: f32, c: f32, wide: f32, high: f32, solid: f32, color: [f32; 3] }

/// The side of a square.
const SIDE: usize = 32;
/// Splats a thread takes at a time.
const SHARE: usize = 1 << 14;
/// The most entries in the lists of all squares together, 8 bytes each. A splat stands in every square it touches; an ordinary place
/// needs a few for each, and one made of splats that all fill the window would take gigabytes.
const ENTRIES: usize = if cfg!(test) { 400_000 } else { 40_000_000 };
/// How far away the eye is, in the size of what is looked at. What is much nearer than that is left out: the wall behind one's back.
const FAR: f32 = 1.9;

impl Splats {
    pub fn open(path: &Path, ext: &str, closed: &AtomicBool) -> Result<Self> {
        let (mut splats, all) = match ext {
            "splat" => splat(path, closed)?,
            "spz" => spz(path, closed)?,
            _ => {
                let mut head = Vec::new();
                File::open(path)?.take(ply::HEAD as u64).read_to_end(&mut head)?;
                ply(path, &head, closed)?
            }
        };
        ensure!(!splats.is_empty(), "no splats");
        let (centre, size) = looked_at(&splats);
        for s in &mut splats {
            s.at = std::array::from_fn(|k| (s.at[k]-centre[k])/size);
            s.spread = s.spread.map(|v| v/size/size);
        }
        // How much of the picture each has, from where the eye is at first.
        let weight = |s: &Splat| s.color[3] as f32*s.area().sqrt()/(FAR*FAR+s.at.iter().map(|v| v*v).sum::<f32>());
        // Somewhat by chance: of splats that are all alike the outer ones would be last, and the edge of the scene was gone while it turned.
        let luck = |i: u32| { let n = i.wrapping_mul(0x9E37_79B1); 1.-((n^n>>15).wrapping_mul(0x85EB_CA77)>>8) as f32/(1u32<<25) as f32 };
        let mut order: Vec<(u32, u32)> = splats.iter().enumerate().map(|(i,s)| (!(weight(s)*luck(i as u32)).to_bits(), i as u32)).collect();
        order.sort_unstable();
        Ok(Self { splats: order.iter().map(|&(_,i)| splats[i as usize]).collect(), all })
    }

    pub fn shown(&self) -> u64 { self.splats.len() as u64 }

    /// `part`: how many of them, the most visible ones, 0 to 1.
    pub fn draw(&self, cam: Camera, w: usize, h: usize, part: f32, closed: &AtomicBool) -> Picture {
        let (w, h) = (w.max(1), h.max(1));
        let splats = &self.splats[..((self.splats.len() as f64*part as f64) as usize).clamp(1,self.splats.len())];
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 12);
        // the picture's axes in the model
        let ((s,c),(t,d)) = (cam.yaw.sin_cos(), cam.pitch.sin_cos());
        let (ex, ey, ez) = ([c,0.,s], [s*t,d,-c*t], [-s*d,t,c*d]);
        // enlarging is walking up to it
        let far = FAR/cam.zoom;
        let near = far*0.35;
        let focal = 1.55*w.min(h) as f32;
        let (across, down) = (w.div_ceil(SIDE), h.div_ceil(SIDE));
        let dot = |a: Point, b: Point| a[0]*b[0]+a[1]*b[1]+a[2]*b[2];

        // First where each one is, and which squares it touches: its distance in the upper half of a number, its own number below.
        type Share = (Vec<Flat>, Vec<Vec<u64>>);
        let shares: Vec<OnceLock<Share>> = (0..splats.len().div_ceil(SHARE)).map(|_| OnceLock::new()).collect();
        let (next, taken, incomplete) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicBool::new(false));
        let place = || loop {
            let n = next.fetch_add(1, Relaxed);
            let Some(to) = shares.get(n) else { break };
            let own = &splats[n*SHARE..splats.len().min((n+1)*SHARE)];
            let mut flats: Vec<Flat> = Vec::with_capacity(own.len());
            let mut squares = vec![Vec::new(); across*down];
            // (counted in larger steps: a number that all threads change is slow)
            let mut mine = 0;
            for s in own {
                if mine > ENTRIES/1000 { taken.fetch_add(std::mem::take(&mut mine), Relaxed); }
                // (those that are seen most come first, so it is the least important ones that are missing then)
                if taken.load(Relaxed) > ENTRIES { incomplete.store(true, Relaxed); break; }
                if closed.load(Relaxed) { break; }
                let away = far-dot(s.at,ez);
                if away <= near { continue; }
                let (vx, vy) = (dot(s.at,ex)/away, dot(s.at,ey)/away);
                let (x, y) = (w as f32*0.5+vx*focal, h as f32*0.5-vy*focal);
                // how the place on the screen changes with the place in the model
                let k = focal/away;
                let right: Point = std::array::from_fn(|i| (ex[i]+vx*ez[i])*k);
                let up: Point = std::array::from_fn(|i| (ey[i]+vy*ez[i])*k);
                let [xx,xy,xz,yy,yz,zz] = s.spread;
                // one that reaches past the eye has no picture: flattened like the others it would cover everything
                let deep = xx*ez[0]*ez[0]+yy*ez[1]*ez[1]+zz*ez[2]*ez[2]+2.*(xy*ez[0]*ez[1]+xz*ez[0]*ez[2]+yz*ez[1]*ez[2]);
                if deep*9. > away*away { continue; }
                let times = |r: Point| [xx*r[0]+xy*r[1]+xz*r[2], xy*r[0]+yy*r[1]+yz*r[2], xz*r[0]+yz*r[1]+zz*r[2]];
                let (p, q) = (times(right), times(up));
                let (a, b, c) = (dot(p,right), -dot(p,up), dot(q,up));
                let own = (a*c-b*b).max(0.);
                // one that is smaller than a pixel is spread over it, and is as much weaker
                const PIXEL: f32 = 0.2;
                let (a, c) = (a+PIXEL, c+PIXEL);
                let det = a*c-b*b;
                // (and it fades away before it comes too close)
                let solid = s.color[3] as f32/255.*(own/det).sqrt().max(0.1)*((away-near)/(near*0.3)).min(1.);
                if !(solid > 0.008 && det.is_finite()) { continue; }
                let reach = (2.*(solid*200.).ln()).clamp(1.,9.);
                let (wide, high) = ((reach*a).sqrt(), (reach*c).sqrt());
                if !(x+wide > 0. && y+high > 0. && x-wide < w as f32 && y-high < h as f32) { continue; }
                let key = (away.to_bits() as u64) << 32 | (n*SHARE+flats.len()) as u64;
                let [red,green,blue,_] = s.color.map(|v| v as f32);
                flats.push(Flat { x, y, a: c/det, b: -b/det, c: a/det, wide, high, solid, color: [blue,green,red] });
                for ty in ((y-high).max(0.) as usize/SIDE)..=(((y+high) as usize).min(h-1)/SIDE) {
                    for tx in ((x-wide).max(0.) as usize/SIDE)..=(((x+wide) as usize).min(w-1)/SIDE) { squares[ty*across+tx].push(key); mine += 1; }
                }
            }
            taken.fetch_add(mine, Relaxed);
            let _ = to.set((flats, squares));
        };
        std::thread::scope(|s| { for _ in 1..threads { s.spawn(place); } place(); });
        let shares: Vec<Share> = shares.into_iter().filter_map(OnceLock::into_inner).collect();

        let painted: Vec<OnceLock<Vec<u8>>> = (0..across*down).map(|_| OnceLock::new()).collect();
        let next = AtomicUsize::new(0);
        let paint = || {
            let mut layers: Vec<Vec<u64>> = vec![Vec::new(); 128];
            loop {
                let n = next.fetch_add(1, Relaxed);
                let Some(to) = painted.get(n).filter(|_| !closed.load(Relaxed)) else { break };
                let (left, top) = (n%across*SIDE, n/across*SIDE);
                if let Some(square) = square(&shares, n, [left as f32,top as f32], [SIDE.min(w-left),SIDE.min(h-top)], &mut layers) { let _ = to.set(square); }
            }
        };
        std::thread::scope(|s| { for _ in 1..threads { s.spawn(paint); } paint(); });
        let mut data = vec![0u8; w*h*4];
        for (n, square) in painted.iter().enumerate() {
            let Some(square) = square.get() else { continue };
            let (left, top) = (n%across*SIDE, n/across*SIDE);
            let wide = SIDE.min(w-left);
            for (j, line) in square.chunks_exact(wide*4).enumerate() { data[((top+j)*w+left)*4..][..wide*4].copy_from_slice(line); }
        }
        Picture { image: Bgra { width: w as u32, height: h as u32, data }, incomplete: incomplete.into_inner() }
    }
}

fn square(shares: &[(Vec<Flat>, Vec<Vec<u64>>)], n: usize, [left,top]: [f32; 2], [wide,tall]: [usize; 2], layers: &mut [Vec<u64>]) -> Option<Vec<u8>> {
    // Sorted roughly first: what is behind the first solid layers does not have to be looked at, let alone sorted.
    let all = || shares.iter().flat_map(|s| &s.1[n]).copied();
    let (low, high) = all().fold((u32::MAX,0), |(l,h),k| (l.min((k>>32) as u32),h.max((k>>32) as u32)));
    if low > high { return None; }
    let span = (high-low) as u64+1;
    for l in &mut *layers { l.clear(); }
    let many = layers.len() as u64;
    for k in all() { layers[(((k>>32)-low as u64)*many/span) as usize].push(k); }
    let mut sum = [[[0f32; SIDE]; SIDE]; 3];
    // how much of the light from behind still comes through
    let mut through = [[1f32; SIDE]; SIDE];
    let mut done = 0;
    'all: for layer in layers {
        layer.sort_unstable();
        for &key in layer.iter() {
            let id = key as u32 as usize;
            let f = &shares[id/SHARE].0[id%SHARE];
            let (x, y) = (f.x-left-0.5, f.y-top-0.5);
            let (x0, x1) = ((x-f.wide).ceil().max(0.) as usize, ((x+f.wide).floor()+1.).clamp(0.,wide as f32) as usize);
            let (y0, y1) = ((y-f.high).ceil().max(0.) as usize, ((y+f.high).floor()+1.).clamp(0.,tall as f32) as usize);
            if x0 >= x1 { continue; }
            let [blue,green,red] = &mut sum;
            for j in y0..y1 {
                let dy = j as f32-y;
                let (n, m) = (f.c*dy*dy, 2.*f.b*dy);
                let (t, b, g, r) = (&mut through[j][x0..x1], &mut blue[j][x0..x1], &mut green[j][x0..x1], &mut red[j][x0..x1]);
                for i in 0..t.len() {
                    let dx = (x0+i) as i32 as f32-x;
                    // e^(-q/2), near enough, in five multiplications, which the processor does for four or eight pixels at once
                    let e = (1.-(f.a*dx*dx+m*dx+n)*(1./32.)).max(0.);
                    let e = e*e; let e = e*e; let e = e*e; let e = e*e;
                    let share = f.solid*e*t[i];
                    b[i] += share*f.color[0];
                    g[i] += share*f.color[1];
                    r[i] += share*f.color[2];
                    t[i] -= share;
                }
            }
            done += 1;
            if done%32 == 0 && through[..tall].iter().all(|l| l[..wide].iter().fold(0f32,|a,&b| a.max(b)) < 0.02) { break 'all; }
        }
    }
    let mut out = vec![0; wide*tall*4];
    for (i, px) in out.chunks_exact_mut(4).enumerate() {
        let (i, j) = (i%wide, i/wide);
        let there = 1.-through[j][i];
        if there < 0.004 { continue; }
        for k in 0..3 { px[k] = (sum[k][j][i]/there+0.5) as u8; }
        px[3] = byte(there);
    }
    Some(out)
}

/// The middle and the size of what the picture shows at first.
fn looked_at(splats: &[Splat]) -> (Point, f32) {
    let mut sample: Vec<(f32, Point)> = splats.iter().step_by((splats.len()/50_000).max(1)).map(|s| (s.area(),s.at)).collect();
    sample.sort_unstable_by(|a,b| a.0.total_cmp(&b.0));
    let at = |mut v: Vec<f32>, part: f32| { v.sort_unstable_by(f32::total_cmp); v[((v.len()-1) as f32*part).round() as usize] };
    let middle = |s: &[(f32, Point)]| -> Point { std::array::from_fn(|k| at(s.iter().map(|p| p.1[k]).collect(),0.5)) };
    let far = |s: &[(f32, Point)], from: Point, part: f32| at(s.iter().map(|p| (0..3).map(|k| (p.1[k]-from[k]).powi(2)).sum::<f32>().sqrt()).collect(),part);
    // What was photographed from all sides is made of the smallest splats, the room around it of large ones. Seen as a whole such a
    // place is only a heap of walls from behind; so the eye stands inside, in front of what it is about.
    let small = &sample[..(sample.len()/10).max(1)];
    let centre = middle(small);
    let close = far(small,centre,0.8);
    if close > 0. && close < far(&sample,centre,0.98)*0.35 { return (centre, close*3.); }
    let (low, high): (Point, Point) = (std::array::from_fn(|k| at(sample.iter().map(|p| p.1[k]).collect(),0.01)), std::array::from_fn(|k| at(sample.iter().map(|p| p.1[k]).collect(),0.99)));
    let centre = std::array::from_fn(|k| (low[k]+high[k])*0.5);
    (centre, (far(&sample,centre,0.98)*2.).max(1e-9))
}
