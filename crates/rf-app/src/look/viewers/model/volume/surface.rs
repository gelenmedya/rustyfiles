//! Surfaces: grids that hold the distance to the nearest one, below 0 inside. Every cell the surface goes through gets one point in
//! it, and every edge that crosses it a square between the points of the four cells around it.
use super::vdb::{Cell, File, Grid, LEAF, TooLarge, Tree};
use anyhow::{Result, ensure};
use std::{collections::HashMap, hash::{BuildHasherDefault, Hasher}, io::{Read, Seek}, sync::{Mutex, atomic::{AtomicBool, AtomicI16, AtomicUsize, Ordering::Relaxed}}};

type Point = [f32; 3];

pub struct Surface {
    /// In the file's own unit, but from the first leaf on: far from the origin a small number has no digits left for the shape.
    pub triangles: Vec<[Point; 3]>,
    /// Where it faces at each corner, of any length.
    pub normals: Vec<[Point; 3]>,
    /// Every so many voxels are looked at, as a power of two.
    pub shift: u32,
    pub broken: bool,
}

/// Quick, and good enough for places that lie next to each other.
#[derive(Default)]
struct Quick(u64);
impl Hasher for Quick {
    fn finish(&self) -> u64 { self.0^self.0>>29 }
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes.chunks(4) {
            let mut v = [0; 4];
            v[..b.len()].copy_from_slice(b);
            self.0 = (self.0.rotate_left(23)^u32::from_le_bytes(v) as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
    }
}
type Places = HashMap<Cell, u32, BuildHasherDefault<Quick>>;

/// The values that are looked at, a small block for each leaf, as shares of the farthest distance the grid knows.
struct Blocks { shift: u32, side: usize, values: Vec<AtomicI16> }

/// The most values kept: 256 MB.
const VALUES: usize = 128<<20;
/// Outside, far away.
const OUT: i16 = i16::MAX;

impl Blocks {
    fn new(leaves: usize, shift: u32) -> Self {
        let side = 8>>shift;
        Self { shift, side, values: (0..leaves*side*side*side).map(|_| AtomicI16::new(OUT)).collect() }
    }

    fn get(&self, leaf: usize, x: usize, y: usize, z: usize) -> i16 { self.values[((leaf*self.side+x)*self.side+y)*self.side+z].load(Relaxed) }

    /// Every other value.
    fn half(&self) -> Self {
        let leaves = self.values.len()/self.side.pow(3);
        let to = Self::new(leaves, self.shift+1);
        let s = to.side;
        for leaf in 0..leaves { for x in 0..s { for y in 0..s { for z in 0..s {
            to.values[((leaf*s+x)*s+y)*s+z].store(self.get(leaf,x*2,y*2,z*2), Relaxed);
        } } } }
        to
    }
}

/// Reads a surface with `most` triangles or fewer. `tree`: its shape, with what is inside.
pub fn read<R: Read+Seek>(file: &mut File<R>, grid: &Grid, tree: Tree, most: usize, closed: &AtomicBool) -> Result<Surface> {
    ensure!(!tree.leaves.is_empty(), "empty");
    // Voxels in use lie in about six layers around it, and each of the surface's own cells makes two triangles and a bit.
    let mut shift = 0;
    while shift < 3 && ((tree.active as f64*0.4/4f64.powi(shift as i32)) > most as f64 || tree.leaves.len()*(LEAF>>(3*shift)) > VALUES) { shift += 1; }
    let mut blocks = Blocks::new(tree.leaves.len(), shift as u32);
    let far = tree.background.abs();
    let far = if far > 0. && far.is_finite() { far } else { grid.map.axes.iter().map(|a| a.iter().map(|v| v*v).sum::<f64>().sqrt()).fold(0., f64::max) as f32*3. };
    let broken = {
        let (step, side, values) = (1<<shift, blocks.side, &blocks.values);
        file.leaves(grid, &tree, closed, |i, _, from| {
            for x in 0..side { for y in 0..side { for z in 0..side {
                let v = from[(x*step)<<6 | (y*step)<<3 | (z*step)]/far;
                let v = if v.is_nan() { OUT } else { (v.clamp(-1.,1.)*OUT as f32) as i16 };
                values[((i*side+x)*side+y)*side+z].store(v, Relaxed);
            } } }
        })?
    };
    let places: Places = tree.leaves.iter().enumerate().map(|(i,&at)| (at,i as u32)).collect();
    loop {
        ensure!(!closed.load(Relaxed), "closed");
        if let Some((triangles, normals)) = build(&blocks, &tree, &places, grid, most, closed) {
            ensure!(!closed.load(Relaxed), "closed");
            ensure!(!triangles.is_empty(), "empty");
            return Ok(Surface { triangles, normals, shift: blocks.shift, broken });
        }
        // more of them than was guessed
        ensure!(blocks.shift < 3, TooLarge);
        blocks = blocks.half();
    }
}

type Built = (Vec<[Point; 3]>, Vec<[Point; 3]>);

/// None: there are more than `most`.
fn build(blocks: &Blocks, tree: &Tree, places: &Places, grid: &Grid, most: usize, closed: &AtomicBool) -> Option<Built> {
    // A leaf makes the squares of the edges that begin in it. With wide steps such an edge can begin where there is no leaf any more,
    // only a block that is all inside or all outside.
    let mut more: Vec<Cell> = Vec::new();
    if blocks.shift >= 2 {
        for at in &tree.leaves { for k in 0..3 {
            let mut next = *at;
            next[k] -= 8;
            if !places.contains_key(&next) { more.push(next); }
        } }
        more.sort_unstable();
        more.dedup();
    }
    let all = tree.leaves.len()+more.len();
    const SHARE: usize = 256;
    let (next, count) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let done: Mutex<Vec<(usize, Built)>> = Mutex::default();
    let maker = Maker::new(blocks, tree, places, grid);
    let work = || {
        let mut room = Room::default();
        loop {
            let from = next.fetch_add(SHARE, Relaxed);
            if from >= all || count.load(Relaxed) > most || closed.load(Relaxed) { break; }
            let mut out: Built = Default::default();
            for i in from..all.min(from+SHARE) {
                match tree.leaves.get(i) { Some(&at) => maker.leaf(at, Some(i), &mut room, &mut out), None => maker.leaf(more[i-tree.leaves.len()], None, &mut room, &mut out) }
            }
            count.fetch_add(out.0.len(), Relaxed);
            if !out.0.is_empty() { done.lock().unwrap().push((from, out)); }
        }
    };
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 12);
    std::thread::scope(|s| { for _ in 1..threads { s.spawn(work); } work(); });
    let count = count.into_inner();
    if count > most { return None; }
    // (always in the same order, whichever thread was first)
    let mut done = done.into_inner().unwrap();
    done.sort_unstable_by_key(|d| d.0);
    let mut out: Built = (Vec::with_capacity(count), Vec::with_capacity(count));
    for (_, (triangles, normals)) in done { out.0.extend(triangles); out.1.extend(normals); }
    Some(out)
}

/// The values of a block and one more on every side, and the point of each cell once it is known.
#[derive(Default)]
struct Room { values: Vec<f32>, points: Vec<Option<(Point, Point)>> }

struct Maker<'a> { blocks: &'a Blocks, tree: &'a Tree, places: &'a Places, first: Cell, axes: [Point; 3], back: [Point; 3] }

impl<'a> Maker<'a> {
    fn new(blocks: &'a Blocks, tree: &'a Tree, places: &'a Places, grid: &Grid) -> Self {
        // (the normals do not need their length: scaled, so that a tiny unit does not make them run over)
        let back = grid.map.back().unwrap_or_default();
        let size = back.iter().flatten().fold(1e-300f64, |m, v| m.max(v.abs()));
        Self { blocks, tree, places, first: tree.leaves[0], axes: grid.map.axes.map(|a| a.map(|v| v as f32)), back: back.map(|r| r.map(|v| (v/size) as f32)) }
    }

    /// `own`: its number, if there is a leaf at that place.
    fn leaf(&self, at: Cell, own: Option<usize>, room: &mut Room, out: &mut Built) {
        let b = self.blocks.side;
        let wide = b+2;
        // the leaves around it: a number, or on which side of the surface that place is
        let mut around = [Err(OUT); 27];
        for (i, a) in around.iter_mut().enumerate() {
            let way = [i/9, i/3%3, i%3];
            if i == 13 && let Some(own) = own { *a = Ok(own); continue; }
            let there: Cell = std::array::from_fn(|k| at[k]+(way[k] as i32-1)*8);
            *a = match self.places.get(&there) { Some(&n) => Ok(n as usize), None => Err(if self.tree.is_inside(there) { -OUT } else { OUT }) };
        }
        room.values.clear();
        let (mut below, mut above) = (false, false);
        // (before the block, in it, behind it)
        let part = |v: usize| if v == 0 { (0,b-1) } else if v > b { (2,0) } else { (1,v-1) };
        for x in 0..wide { for y in 0..wide { for z in 0..wide {
            let ((i,x), (j,y), (k,z)) = (part(x), part(y), part(z));
            let v = match around[i*9+j*3+k] { Ok(leaf) => self.blocks.get(leaf,x,y,z), Err(v) => v };
            if v < 0 { below = true; } else { above = true; }
            room.values.push(v as f32);
        } } }
        if !(below && above) { return; }
        let cells = b+1;
        room.points.clear();
        room.points.resize(cells*cells*cells, None);
        let steps = [wide*wide, wide, 1];
        let (values, points) = (&room.values, &mut room.points);
        for x in 1..=b { for y in 1..=b { for z in 1..=b {
            let node = [x,y,z];
            let i = (x*wide+y)*wide+z;
            for a in 0..3 {
                if (values[i] < 0.) == (values[i+steps[a]] < 0.) { continue; }
                let (u, v) = ((a+1)%3, (a+2)%3);
                let corners = [(1,1),(0,1),(0,0),(1,0)].map(|(du,dv)| {
                    let mut cell = node;
                    cell[u] -= du;
                    cell[v] -= dv;
                    *points[(cell[0]*cells+cell[1])*cells+cell[2]].get_or_insert_with(|| self.point(at, cell, values, wide))
                });
                let [p,q,r,s] = corners;
                for [a,b,c] in [[p,q,r],[p,r,s]] { out.0.push([a.0,b.0,c.0]); out.1.push([a.1,b.1,c.1]); }
            }
        } } }
    }

    /// The place of the surface in a cell, in the middle of where it crosses the edges, and where it faces.
    fn point(&self, at: Cell, cell: [usize; 3], values: &[f32], wide: usize) -> (Point, Point) {
        let v: [f32; 8] = std::array::from_fn(|i| values[((cell[0]+(i>>2))*wide+cell[1]+(i>>1&1))*wide+cell[2]+(i&1)]);
        let (mut sum, mut count, mut slope) = ([0f32; 3], 0f32, [0f32; 3]);
        for i in 0..8 { for k in 0..3 {
            let other = i | 4>>k;
            if other == i { continue; }
            slope[k] += v[other]-v[i];
            if (v[i] < 0.) == (v[other] < 0.) { continue; }
            for (j, s) in sum.iter_mut().enumerate() { *s += if j == k { v[i]/(v[i]-v[other]) } else { (i>>(2-j)&1) as f32 }; }
            count += 1.;
        } }
        let step = (1<<self.blocks.shift) as f32;
        // (the first value of the block is the second in the list; whole numbers first, so that two leaves get the very same place)
        let p: Point = std::array::from_fn(|k| (at[k] as i64-self.first[k] as i64+((cell[k] as i64-1)<<self.blocks.shift)) as f32+sum[k]/count.max(1.)*step);
        let mix = |rows: &[Point; 3], v: Point| -> Point { std::array::from_fn(|k| (0..3).map(|i| rows[i][k]*v[i]).sum()) };
        (mix(&self.axes,p), mix(&self.back,slope.map(|v| v/OUT as f32)))
    }
}
