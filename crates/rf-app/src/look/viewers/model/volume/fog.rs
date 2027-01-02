//! Smoke, clouds and fire, drawn on the processor. The sparse grid of the file becomes a full one of a limited size, and every pixel
//! looks through it from the front to the back, past what is empty and until nothing more shines through.
use super::vdb::{Cell, File, Grid, LEAF, Map, Tree, each_bit};
use anyhow::{Context, Result, ensure};
use std::{io::{Read, Seek}, sync::{Mutex, atomic::{AtomicBool, AtomicU16, Ordering::Relaxed}}};

type Point = [f32; 3];

/// The full grid over the part of the file that is looked at: the first cell, how many voxels a cell is wide (as a power of two), and
/// how many cells there are along x, y and z.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Lattice { low: [i64; 3], shift: u32, n: [usize; 3] }

impl Lattice {
    /// Over the voxels from `low` up to `high`, with `most` cells or fewer. Always halved, so that a leaf fills whole cells of its own
    /// and the threads do not meet.
    fn over(low: [i64; 3], high: [i64; 3], from: u32, most: usize) -> Result<Self> {
        ensure!((0..3).all(|k| low[k] < high[k]), "empty");
        for shift in from..40 {
            let n: [usize; 3] = std::array::from_fn(|k| (((high[k]-1)>>shift)-(low[k]>>shift)+1) as usize);
            if n.iter().all(|&n| n <= 2048) && n[0]*n[1]*n[2] <= most.max(1) { return Ok(Self { low: low.map(|v| v>>shift), shift, n }); }
        }
        anyhow::bail!("size")
    }

    fn cells(&self) -> usize { self.n[0]*self.n[1]*self.n[2] }
}

/// The upper half of a float: enough to add up and compare, in half the memory.
fn small(v: f32) -> u16 { (v.clamp(0.,1e30).to_bits()>>16) as u16 }
fn large(v: u16) -> f32 { f32::from_bits((v as u32)<<16) }

struct Dense { on: Lattice, cells: Vec<AtomicU16> }

impl Dense {
    fn new(on: Lattice) -> Self { Self { on, cells: (0..on.cells()).map(|_| AtomicU16::new(0)).collect() } }

    #[inline(always)]
    fn index(&self, at: [i64; 3]) -> Option<usize> {
        let [x,y,z] = at;
        let [a,b,c] = self.on.n;
        ((0..a as i64).contains(&x) && (0..b as i64).contains(&y) && (0..c as i64).contains(&z)).then(|| (x as usize*b+y as usize)*c+z as usize)
    }

    fn get(&self, at: [i64; 3]) -> f32 { self.index(at).map_or(0., |i| large(self.cells[i].load(Relaxed))) }

    fn add(&self, at: [i64; 3], v: f32) {
        let Some(i) = self.index(at) else { return };
        let _ = self.cells[i].try_update(Relaxed, Relaxed, |old| Some(small(large(old)+v)));
    }

    fn first(&self, at: Cell) -> [i64; 3] { std::array::from_fn(|k| (at[k] as i64>>self.on.shift)-self.on.low[k]) }

    /// The voxels of a leaf that are in use; those of a cell are averaged.
    fn leaf(&self, at: Cell, mask: &[u64; 8], values: &[f32; LEAF], background: f32) {
        let first = self.first(at);
        // (a broken value counts as nothing)
        let value = |i: usize| { let v = values[i]-background; if v > 0. && v < 1e30 { v } else { 0. } };
        let s = self.on.shift;
        if s >= 3 {
            let mut sum = 0.;
            each_bit(mask, |i| sum += value(i));
            if sum > 0. { self.add(first, sum/LEAF as f32*0.125f32.powi(s as i32-3)); }
            return;
        }
        let mut sums = [0f32; LEAF];
        let side = 3-s;
        each_bit(mask, |i| {
            let (x, y, z) = (i>>6, i>>3&7, i&7);
            sums[(x>>s)<<(2*side) | (y>>s)<<side | z>>s] += value(i);
        });
        let part = 0.125f32.powi(s as i32);
        let wide = 1usize<<side;
        for x in 0..wide { for y in 0..wide {
            let row = &sums[(x<<side | y)<<side..][..wide];
            if row.iter().all(|&v| v == 0.) { continue; }
            for (z, &v) in row.iter().enumerate() {
                if let Some(i) = self.index([first[0]+x as i64, first[1]+y as i64, first[2]+z as i64]) { self.cells[i].store(small(v*part), Relaxed); }
            }
        } }
    }

    /// Whole blocks of one value. False if there was too much of them: a file can put millions of large ones on the same place.
    fn tiles(&self, tree: &Tree, value: impl Fn(f32) -> f32, closed: &AtomicBool) -> Result<bool> {
        let mut left = self.cells.len().saturating_mul(4);
        for (i, t) in tree.tiles.iter().enumerate() {
            ensure!(i%1024 != 0 || !closed.load(Relaxed), "closed");
            let v = value(t.value);
            if v.is_nan() || v <= 0. { continue; }
            let (first, s) = (self.first(t.at), self.on.shift);
            if t.side < s { self.add(first, v*0.125f32.powi((s-t.side) as i32)); continue; }
            let wide = 1i64<<(t.side-s);
            let (from, to): ([i64; 3], [i64; 3]) = (first.map(|v| v.max(0)), std::array::from_fn(|k| (first[k]+wide).min(self.on.n[k] as i64)));
            if (0..3).any(|k| from[k] >= to[k]) { continue; }
            let count = (0..3).map(|k| (to[k]-from[k]) as usize).product::<usize>();
            let Some(rest) = left.checked_sub(count) else { return Ok(false) };
            left = rest;
            let v = small(v);
            for x in from[0]..to[0] { for y in from[1]..to[1] {
                let Some(at) = self.index([x,y,from[2]]) else { continue };
                for c in &self.cells[at..at+(to[2]-from[2]) as usize] { c.store(v, Relaxed); }
            } }
        }
        Ok(true)
    }

    /// The value that only one cell of a few hundred is above. 0: there is nothing.
    fn top(&self) -> f32 {
        let mut count = vec![0u32; 1<<16];
        // (a prime number, so that it does not follow the rows)
        let step = if self.cells.len() > 1<<22 { 7 } else { 1 };
        for c in self.cells.iter().step_by(step) { count[c.load(Relaxed) as usize] += 1; }
        count[0] = 0;
        let mut above = count.iter().map(|&n| n as u64).sum::<u64>()/250;
        for (v, &n) in count.iter().enumerate().rev() {
            if n as u64 > above { return large(v as u16); }
            above -= n as u64;
        }
        0.
    }
}

/// Runs `each` for all of `data`, `size` values at a time, on several threads.
fn shares<T: Send>(data: &mut [T], size: usize, threads: usize, closed: &AtomicBool, each: impl Fn(usize, &mut [T]) + Sync) {
    let next = Mutex::new(data.chunks_mut(size.max(1)).enumerate());
    let work = || loop {
        if closed.load(Relaxed) { break; }
        let Some((n, share)) = next.lock().unwrap().next() else { break };
        each(n, share);
    };
    std::thread::scope(|s| { for _ in 1..threads { s.spawn(work); } work(); });
}

fn threads() -> usize { std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 12) }

/// The grid that is looked through, in bytes: the root of the density, so that thin smoke keeps its steps. There is an empty cell all
/// around it, and a list of the blocks of 8 x 8 x 8 cells in which there is anything.
struct Level { n: [usize; 3], smoke: Vec<u8>, fire: Vec<u8>, filled: Vec<bool>, blocks: [usize; 3] }

impl Level {
    fn new(n: [usize; 3], smoke: Vec<u8>, fire: Vec<u8>) -> Self {
        let wide = n.map(|n| n+2);
        let blocks = wide.map(|n| n.div_ceil(8));
        let mut filled = vec![false; blocks[0]*blocks[1]*blocks[2]];
        // (closing has nothing to stop here: it takes a few milliseconds)
        shares(&mut filled, blocks[1]*blocks[2], threads(), &AtomicBool::new(false), |x, layer| {
            for (i, filled) in layer.iter_mut().enumerate() {
                let (y, z) = (i/blocks[2], i%blocks[2]);
                // one cell more: a place between two cells needs both
                let end = |b: usize, k: usize| (b*8+9).min(wide[k]);
                *filled = (x*8..end(x,0)).any(|x| (y*8..end(y,1)).any(|y| {
                    let row = (x*wide[1]+y)*wide[2];
                    let some = |v: &Vec<u8>| v.get(row+z*8..row+end(z,2)).is_some_and(|r| r.iter().any(|&v| v != 0));
                    some(&smoke) || some(&fire)
                }));
            }
        });
        Self { n, smoke, fire, filled, blocks }
    }

    /// The same with cells twice as wide.
    fn half(&self) -> Self {
        let n = self.n.map(|n| n.div_ceil(2));
        let make = |from: &Vec<u8>| {
            if from.is_empty() { return Vec::new(); }
            let mut out = vec![0u8; (n[0]+2)*(n[1]+2)*(n[2]+2)];
            let (row, wide) = (n[2]+2, self.n.map(|n| n+2));
            shares(&mut out, (n[1]+2)*row, threads(), &AtomicBool::new(false), |x, layer| {
                if x == 0 || x > n[0] { return; }
                for y in 1..=n[1] { for z in 1..=n[2] {
                    let mut sum = 0;
                    for i in 0..8 {
                        let at = [x*2-1+(i>>2), y*2-1+(i>>1&1), z*2-1+(i&1)];
                        if (0..3).all(|k| at[k] < wide[k]) { sum += (from[(at[0]*wide[1]+at[1])*wide[2]+at[2]] as u32).pow(2); }
                    }
                    layer[y*row+z] = (sum as f32/8.).sqrt().round() as u8;
                } }
            });
            out
        };
        Self::new(n, make(&self.smoke), make(&self.fire))
    }
}

/// A few thousand cells for the light: how it falls into the smoke changes slowly.
struct Coarse {
    n: [usize; 3],
    /// Cells of the finest level in one of these.
    wide: usize,
    smoke: Vec<f32>,
    /// Light from all around that reaches a cell, and the shine of the fire near it.
    around: Vec<[f32; 2]>,
}

/// Brought to the size of 1.
pub struct Fog {
    /// The second one has half as many cells along each side, for while it turns. Small ones have only the first.
    levels: Vec<Level>,
    coarse: Coarse,
    /// From a place to the cell: rows.
    back: [Point; 3],
    /// How far it comes from the middle of the picture while it turns once around, to the side and up or down.
    reach: [f32; 2],
    /// How quickly smoke of full density covers what is behind it, and fire.
    thick: [f32; 2],
    /// The fire is a temperature: only what is really hot shines.
    hot: bool,
    /// A cell is so many voxels wide, as a power of two.
    pub shift: u32,
    /// Something in the file could not be read.
    pub broken: bool,
}

/// What is read for a picture.
pub struct Plan<'a> {
    pub smoke: Option<&'a Grid>,
    pub fire: Option<&'a Grid>,
    pub hot: bool,
    /// Files of programs in which z points up.
    pub z_up: bool,
    /// The most cells.
    pub cells: usize,
    /// Only the shape: where voxels are in use, and not what is in them.
    pub quick: bool,
}

/// What is looked at: without the few leaves that stand far away from all others, which would turn the rest into a dot.
fn looked_at(tree: &Tree) -> ([i64; 3], [i64; 3]) {
    let (mut low, mut high) = (tree.low, tree.high);
    if tree.leaves.len() < 1000 || !tree.tiles.is_empty() { return (low, high); }
    let few = tree.leaves.len()/1000;
    let mut line = Vec::with_capacity(tree.leaves.len());
    for k in 0..3 {
        line.clear();
        line.extend(tree.leaves.iter().map(|l| l[k]));
        let last = line.len()-1-few;
        let from = *line.select_nth_unstable(few).1 as i64;
        let to = *line.select_nth_unstable(last).1 as i64+8;
        let more = (to-from)/4;
        if (high[k]-low[k]) > (to-from)*4 { (low[k], high[k]) = (low[k].max(from-more), high[k].min(to+more)); }
    }
    (low, high)
}

fn same(a: &Map, b: &Map) -> bool {
    let size = a.axes.iter().flatten().fold(0f64, |m, v| m.max(v.abs()));
    a.axes.iter().flatten().zip(b.axes.iter().flatten()).all(|(a,b)| (a-b).abs() < size*1e-6) && a.start.iter().zip(&b.start).all(|(a,b)| (a-b).abs() < size*1e-3)
}

/// The voxel of `to` at the place of a voxel of `from`.
fn across(from: &Map, to: &Map, p: [f64; 3]) -> Option<[f64; 3]> {
    let (place, back) = (from.place(p), to.back()?);
    Some(back.map(|r| (0..3).map(|k| r[k]*(place[k]-to.start[k])).sum()))
}

fn dot(a: Point, b: Point) -> f32 { a[0]*b[0]+a[1]*b[1]+a[2]*b[2] }

/// e^-x, near enough for light, and never below 0.
#[inline(always)]
fn fade(x: f32) -> f32 { 1./(1.+x*(1.+x*(0.5+x*(1./6.+x*(1./24.))))) }

/// Three blurs along each axis: about as soft as a lens.
fn blur(data: &mut Vec<f32>, n: [usize; 3], reach: usize) {
    let mut other = vec![0.; data.len()];
    for step in 0..9 {
        let k = step%3;
        let stride = [n[1]*n[2], n[2], 1][k];
        for i in 0..data.len() {
            // (each line once, from its first cell)
            if i/stride%n[k] != 0 { continue; }
            let value = |j: usize| data[i+j*stride];
            let mut sum: f32 = (0..reach.min(n[k])).map(value).sum();
            for j in 0..n[k] {
                if j+reach < n[k] { sum += value(j+reach); }
                other[i+j*stride] = sum/(2*reach+1) as f32;
                if j >= reach { sum -= value(j-reach); }
            }
        }
        std::mem::swap(data, &mut other);
    }
    // (what is left of the sums can be a little below nothing)
    for v in data { *v = v.max(0.); }
}

impl Fog {
    /// `own`: the shape of the smoke, or of the fire if there is no smoke, which is known by now.
    pub fn read<R: Read+Seek>(file: &mut File<R>, plan: &Plan, own: Tree, closed: &AtomicBool) -> Result<Self> {
        let main = plan.smoke.or(plan.fire).context("grid")?;
        let mut own = Some(own);
        let (mut trees, mut broken) = (Vec::new(), false);
        for (grid, fire) in [(plan.smoke,false),(plan.fire,true)] {
            // (in the quick picture there is no fire: where it is hot is only in the values)
            let Some(grid) = grid.filter(|_| !(fire && plan.quick && plan.smoke.is_some())) else { continue };
            match own.take().map_or_else(|| file.tree(grid, false, closed), Ok) {
                Ok(tree) if tree.low[0] < tree.high[0] => trees.push((grid, fire, tree)),
                // (the smoke is shown without its fire, or the fire without its smoke)
                Ok(_) => {}
                Err(e) if closed.load(Relaxed) || plan.smoke.is_none() || plan.fire.is_none() => return Err(e),
                Err(_) => broken = true,
            }
        }
        ensure!(!trees.is_empty(), "empty");
        // the part of the main grid in which both are
        let (mut low, mut high) = ([i64::MAX; 3], [i64::MIN; 3]);
        for (grid, _, tree) in &trees {
            let (l, h) = looked_at(tree);
            if same(&main.map, &grid.map) { for k in 0..3 { low[k] = low[k].min(l[k]); high[k] = high[k].max(h[k]); } continue; }
            for corner in 0..8 {
                let p = std::array::from_fn(|k| (if corner>>k & 1 == 0 { l[k] } else { h[k] }) as f64);
                let p = across(&grid.map, &main.map, p).context("transform")?;
                ensure!(p.iter().all(|v| v.abs() < 1e12), "transform");
                for k in 0..3 { low[k] = low[k].min(p[k].floor() as i64); high[k] = high[k].max(p[k].ceil() as i64); }
            }
        }
        let on = Lattice::over(low, high, if plan.quick { 3 } else { 0 }, plan.cells)?;
        let (mut smoke, mut fire) = (None, None);
        for (grid, is_fire, tree) in &trees {
            let own = same(&main.map, &grid.map);
            let on = if own { on } else { let (l, h) = looked_at(tree); Lattice::over(l, h, 0, plan.cells)? };
            let dense = Dense::new(on);
            if plan.quick {
                let whole = [u64::MAX; 8];
                for (&at, &used) in tree.leaves.iter().zip(&tree.used) { dense.leaf(at, &whole, &[used as f32/LEAF as f32; LEAF], 0.); }
                dense.tiles(tree, |_| 1., closed)?;
            } else {
                // (a temperature begins at that of the air)
                let air = if tree.background.is_finite() { tree.background } else { 0. };
                broken |= !dense.tiles(tree, |v| v-air, closed)?;
                broken |= file.leaves(grid, tree, closed, |i, mask, values| dense.leaf(tree.leaves[i], mask, values, air))?;
            }
            *(if *is_fire { &mut fire } else { &mut smoke }) = Some((dense, own, grid.map));
        }
        drop(trees);
        ensure!(!closed.load(Relaxed), "closed");
        // a grid with voxels of another size is brought onto the cells of the main one
        let [smoke, fire] = [smoke, fire].map(|d| d.map(|(dense, own, map)| if own { dense } else { moved(&dense, &map, on, &main.map, closed) }));
        let mut fog = Self::of(smoke, fire, &main.map, plan, closed)?;
        fog.broken = broken;
        Ok(fog)
    }

    fn of(smoke: Option<Dense>, fire: Option<Dense>, map: &Map, plan: &Plan, closed: &AtomicBool) -> Result<Self> {
        let on = smoke.as_ref().or(fire.as_ref()).context("grid")?.on;
        let tops = [&smoke, &fire].map(|d| d.as_ref().map_or(0., Dense::top));
        ensure!(tops.iter().any(|&t| t > 0.), "empty");
        let [a,b,c] = on.n;
        // where there is something to see: the rest is cut off
        let mut layers = vec![None::<[usize; 4]>; a];
        shares(&mut layers, 1, threads(), closed, |x, out| {
            for (dense, top) in [&smoke, &fire].into_iter().zip(tops) {
                let Some(dense) = dense.as_ref().filter(|_| top > 0.) else { continue };
                let least = small(top*0.0005).max(1);
                for (y, row) in dense.cells[x*b*c..][..b*c].chunks_exact(c).enumerate() {
                    let seen = |c: &AtomicU16| c.load(Relaxed) >= least;
                    let Some(z) = row.iter().position(seen) else { continue };
                    let end = row.iter().rposition(seen).unwrap_or(z);
                    let was = out[0].unwrap_or([y,y,z,end]);
                    out[0] = Some([was[0].min(y), was[1].max(y), was[2].min(z), was[3].max(end)]);
                }
            }
        });
        ensure!(!closed.load(Relaxed), "closed");
        let first = layers.iter().position(Option::is_some).context("empty")?;
        let last = layers.iter().rposition(Option::is_some).context("empty")?;
        let [y0,y1,z0,z1] = layers.iter().flatten().fold([usize::MAX,0,usize::MAX,0], |m, l| [m[0].min(l[0]), m[1].max(l[1]), m[2].min(l[2]), m[3].max(l[3])]);
        let from = [first,y0,z0];
        let n = [last-first+1, y1-y0+1, z1-z0+1];
        let bytes = |dense: Option<Dense>, top: f32| {
            let Some(dense) = dense.filter(|_| top > 0.) else { return Vec::new() };
            let row = n[2]+2;
            let mut out = vec![0u8; (n[0]+2)*(n[1]+2)*row];
            shares(&mut out, (n[1]+2)*row, threads(), closed, |x, layer| {
                if x == 0 || x > n[0] { return; }
                for y in 0..n[1] {
                    let cells = &dense.cells[((from[0]+x-1)*b+from[1]+y)*c+from[2]..][..n[2]];
                    for (o, v) in layer[(y+1)*row+1..].iter_mut().zip(cells) { *o = ((large(v.load(Relaxed))/top).min(1.).sqrt()*255.+0.5) as u8; }
                }
            });
            out
        };
        let mut levels = vec![Level::new(n, bytes(smoke, tops[0]), bytes(fire, tops[1]))];
        ensure!(!closed.load(Relaxed), "closed");

        // to the size of 1, whatever unit the file has
        let wide = 2f64.powi(on.shift as i32);
        let axes = map.axes.map(|[x,y,z]| (if plan.z_up { [x,z,-y] } else { [x,y,z] }).map(|v| v*wide));
        let size = (0..3).map(|k| (0..3).map(|i| (axes[i][k]*n[i] as f64).abs()).sum::<f64>()).fold(0., f64::max);
        ensure!(size > 0. && size.is_finite(), "size");
        let axes = axes.map(|a| a.map(|v| v/size));
        let back = Map { axes, start: [0.; 3], straightened: false }.back().context("transform")?.map(|r| r.map(|v| v as f32));
        let axes = axes.map(|a| a.map(|v| v as f32));
        ensure!(back.iter().flatten().chain(axes.iter().flatten()).all(|v| v.is_finite()), "transform");

        let hot = plan.hot;
        let (coarse, thick, reach) = Coarse::of(&levels[0], &axes, hot);
        if n.iter().any(|&n| n > 96) { let half = levels[0].half(); levels.push(half); }
        Ok(Self { levels, coarse, back, reach, thick, hot, shift: on.shift, broken: false })
    }

    /// The memory it takes.
    #[cfg(test)]
    pub fn bytes(&self) -> usize { self.levels.iter().map(|l| l.smoke.len()+l.fire.len()+l.filled.len()).sum::<usize>()+self.coarse.smoke.len()*12 }

    /// The light in each coarse cell, for a lamp that stands beside the viewer: where it comes from changes with every turn.
    fn light(&self, lamp: Point) -> Vec<[f32; 4]> {
        let Coarse { n, wide, smoke, around } = &self.coarse;
        // the way to the lamp in cells: one layer further, and a little to the side
        let way = self.back.map(|r| dot(r, lamp)/ *wide as f32);
        let a = (0..3).fold(0, |m, k| if way[k].abs() > way[m].abs() { k } else { m });
        let (u, v) = ((a+1)%3, (a+2)%3);
        let stride = [n[1]*n[2], n[2], 1];
        let one = way[a].abs().max(1e-9);
        let (du, dv) = (way[u]/one, way[v]/one);
        let deep = self.thick[0]/one;
        // what comes out of the layer before
        // (with a lit border: the way to the side is never more than one cell)
        let row = n[v]+3;
        let mut lit = vec![1f32; (n[u]+3)*row];
        let mut next = lit.clone();
        // every cell of a layer looks at the same place between four others
        let (iu, iv) = (du.floor(), dv.floor());
        let (fu, fv) = (du-iu, dv-iv);
        let shares = [(1.-fu)*(1.-fv), (1.-fu)*fv, fu*(1.-fv), fu*fv];
        let from = (1+iu as isize)*row as isize+1+iv as isize;
        let mut out = vec![[0f32; 4]; smoke.len()];
        let fiery = !self.levels[0].fire.is_empty();
        // (soot is darker than steam)
        let (own, sky) = if fiery { (0.6, [0.055,0.063,0.075]) } else { (0.95, [0.12,0.145,0.185]) };
        for step in 0..n[a] {
            let layer = if way[a] > 0. { n[a]-1-step } else { step };
            for i in 0..n[u] {
                let start = (from+(i*row) as isize) as usize;
                let (near, far) = (&lit[start..start+n[v]+1], &lit[start+row..start+row+n[v]+1]);
                let to = &mut next[(i+1)*row+1..][..n[v]];
                for (j, to) in to.iter_mut().enumerate() {
                let comes = near[j]*shares[0]+near[j+1]*shares[1]+far[j]*shares[2]+far[j+1]*shares[3];
                let cell = layer*stride[a]+i*stride[u]+j*stride[v];
                let here = smoke[cell]*deep;
                // (light that is scattered on the way goes further than what comes straight)
                let direct = comes*fade(here*0.5);
                let lamp = own*(0.84*direct+0.16*direct.sqrt().sqrt());
                let [open, glow] = around[cell];
                out[cell] = [lamp*1.02+sky[0]*open+glow*1.3, lamp*0.99+sky[1]*open+glow*0.42, lamp*0.95+sky[2]*open+glow*0.09, 0.];
                *to = comes*fade(here);
                }
            }
            std::mem::swap(&mut lit, &mut next);
        }
        out
    }

    /// Blue, green, red and how solid, `w` times `h` of them. `still`: the full picture; without it a quicker one with wider cells.
    /// `steps`: about how many it takes from the front to the back when the picture stands still.
    pub fn draw(&self, (yaw, pitch, zoom): (f32, f32, f32), w: usize, h: usize, still: bool, steps: f32, closed: &AtomicBool) -> Vec<u8> {
        let (w, h) = (w.max(1), h.max(1));
        let level = if still { &self.levels[0] } else { self.levels.last().unwrap_or(&self.levels[0]) };
        // (an odd number of cells is rounded up when it is halved, so the size of a cell is known and not the size of all)
        let halved = if std::ptr::eq(level, &self.levels[0]) { 1. } else { 2. };
        // the picture's axes in the model
        let ((s,c),(t,d)) = (yaw.sin_cos(), pitch.sin_cos());
        let (ex, ey, ez): (Point, Point, Point) = ([c,0.,s], [s*t,d,-c*t], [-s*d,t,c*d]);
        let lamp: Point = std::array::from_fn(|k| ex[k]*-0.45+ey[k]*0.62+ez[k]*0.643);
        let light = self.light(lamp);
        let scale = 0.46*(w as f32/self.reach[0].max(0.01)).min(h as f32/self.reach[1].max(0.01))*zoom;
        let cells = |p: Point| self.back.map(|r| dot(r,p)/halved);
        // the way through the cells: to the right, up, and away from the viewer
        let (right, up, away) = (cells(ex), cells(ey), cells(ez).map(|v| -v));
        let middle = self.levels[0].n.map(|n| n as f32/2./halved);
        let end = self.levels[0].n.map(|n| n as f32/halved);
        let longest = end.iter().fold(1f32, |m, &v| m.max(v));
        // one cell at a time, or more if there are many
        let long = (longest/if still { steps } else { 90. }).max(1.)/away.iter().fold(1e-9f32, |m, v| m.max(v.abs()));
        let covers = |thick: f32, v: f32| 1.-(-thick*long*v).exp();
        const FINE: usize = 1024;
        let smoke: Vec<f32> = (0..=FINE).map(|i| covers(self.thick[0], (i as f32/FINE as f32).powi(2))).collect();
        let fire: Vec<[f32; 4]> = (0..=FINE).map(|i| {
            let heat = shine((i as f32/FINE as f32).powi(2), self.hot);
            let [r,g,b] = flame(heat);
            [r,g,b,covers(self.thick[1], heat)]
        }).collect();
        let narrow = halved/self.coarse.wide as f32;
        // (the light is looked up again when the line has gone most of the way through a coarse cell)
        let often = (0.75/(narrow*long*away.iter().fold(1e-9f32, |m, v| m.max(v.abs())))).clamp(1.,16.) as usize;
        let view = View { level, light: &light, coarse: self.coarse.n, narrow, often, away, long, end, smoke: &smoke, fire: &fire };
        let mut data = vec![0u8; w*h*4];
        const LINES: usize = 8;
        shares(&mut data, w*4*LINES, threads(), closed, |n, lines| {
            for (j, line) in lines.chunks_exact_mut(w*4).enumerate() {
                let y = n*LINES+j;
                for (x, px) in line.chunks_exact_mut(4).enumerate() {
                    let (vx, vy) = ((x as f32+0.5-w as f32*0.5)/scale, (h as f32*0.5-y as f32-0.5)/scale);
                    let start = std::array::from_fn(|k| middle[k]+right[k]*vx+up[k]*vy);
                    // Each pixel begins a little later than its neighbours: layers that all lie at the same depth would be seen as rings.
                    let late = (52.982_918*(0.067_110_56*x as f32+0.005_837_15*y as f32).fract()).fract();
                    if let Some(color) = view.look(start, late) { px.copy_from_slice(&color); }
                }
            }
        });
        data
    }
}

/// How much of a temperature or a flame is seen as light.
fn shine(v: f32, hot: bool) -> f32 { if hot { ((v-0.25)/0.75).max(0.).powi(2) } else { v } }

/// The colour of a flame, from dark red to nearly white; linear light.
fn flame(heat: f32) -> [f32; 3] {
    let h = heat.clamp(0.,1.).sqrt();
    [(h*1.7).min(1.), (h*1.02-0.2).clamp(0.,1.).powf(1.5), ((h-0.7)*1.3).clamp(0.,1.).powi(2)]
}

/// Everything one line of sight needs.
struct View<'a> {
    level: &'a Level,
    light: &'a [[f32; 4]],
    coarse: [usize; 3],
    /// Coarse cells in one of the level.
    narrow: f32,
    /// The light is the same for so many steps.
    often: usize,
    away: Point,
    /// The way of one step, in the size of the model.
    long: f32,
    end: Point,
    smoke: &'a [f32],
    fire: &'a [[f32; 4]],
}

impl View<'_> {
    fn look(&self, start: Point, late: f32) -> Option<[u8; 4]> {
        // where the line enters and leaves
        let (mut from, mut to) = (f32::MIN, f32::MAX);
        for k in 0..3 {
            if self.away[k].abs() < 1e-6 {
                if start[k] < 0. || start[k] > self.end[k] { return None; }
                continue;
            }
            let (a, b) = (-start[k]/self.away[k], (self.end[k]-start[k])/self.away[k]);
            (from, to) = (from.max(a.min(b)), to.min(a.max(b)));
        }
        if from.is_nan() || to.is_nan() || from >= to || to-from > 1e6 { return None; }
        let Level { n, smoke, fire, filled, blocks } = self.level;
        let (sy, sz) = (n[1]+2, n[2]+2);
        let step = self.away.map(|v| v*self.long);
        // (a cell's value stands for its middle, and the empty border is the first cell)
        let first: Point = std::array::from_fn(|k| start[k]+self.away[k]*(from+late*self.long)+0.5);
        let count = ((to-from)/self.long-late).ceil().max(0.) as usize;
        let mut sum = [0f32; 3];
        let mut through = 1f32;
        let (mut i, mut lit, mut until) = (0, [0f32; 4], 0);
        while i < count {
            let p: Point = std::array::from_fn(|k| first[k]+step[k]*i as f32);
            let at: [usize; 3] = std::array::from_fn(|k| (p[k] as usize).min(n[k]));
            let block = at.map(|v| v/8);
            if !filled[(block[0]*blocks[1]+block[1])*blocks[2]+block[2]] {
                // to the end of the empty block
                let mut steps = f32::MAX;
                for k in 0..3 {
                    let edge = if step[k] > 0. { (block[k]*8+8) as f32 } else { (block[k]*8) as f32 };
                    if step[k].abs() > 1e-9 { steps = steps.min((edge-p[k])/step[k]); }
                }
                i += (steps.max(0.) as usize).min(count)+1;
                continue;
            }
            i += 1;
            let f: Point = std::array::from_fn(|k| p[k]-at[k] as f32);
            let index = (at[0]*sy+at[1])*sz+at[2];
            // (0 to 255, as a place in the lists)
            let sample = |data: &[u8]| {
                let row = |i: usize| { let r = &data[i..i+2]; r[0] as f32+(r[1] as f32-r[0] as f32)*f[2] };
                let (a, b) = (row(index), row(index+sz));
                let (c, d) = (row(index+sy*sz), row(index+sy*sz+sz));
                let (a, c) = (a+(b-a)*f[1], c+(d-c)*f[1]);
                ((a+(c-a)*f[0])*(1024./255.)) as usize
            };
            let grey = if smoke.is_empty() { 0. } else { self.smoke[sample(smoke).min(1024)] };
            let [r,g,b,bright] = if fire.is_empty() { [0.; 4] } else { self.fire[sample(fire).min(1024)] };
            let both = grey+bright;
            if both < 0.0005 { continue; }
            let share = through*(1.-(1.-grey)*(1.-bright))/both;
            if grey > 0.0005 && i > until { (lit, until) = (self.lit(p), i+self.often-1); }
            // (a flame is brighter than any paper)
            for (s, (l, f)) in sum.iter_mut().zip(lit.into_iter().zip([r,g,b])) { *s += share*(grey*l+bright*f*1.6); }
            through *= (1.-grey)*(1.-bright);
            if through < 0.01 { through = 0.; break; }
        }
        let there = 1.-through;
        if there < 0.004 { return None; }
        let [r,g,b] = sum.map(|v| srgb(v/there));
        Some([b,g,r,(there*255.+0.5) as u8])
    }

    /// The light at a place, between the coarse cells.
    #[inline(always)]
    fn lit(&self, p: Point) -> [f32; 4] {
        let n = self.coarse;
        let q: Point = std::array::from_fn(|k| ((p[k]-0.5)*self.narrow-0.5).clamp(0.,(n[k]-1) as f32));
        let at = q.map(|v| v as usize);
        let more: [usize; 3] = std::array::from_fn(|k| (at[k]+1 < n[k]) as usize);
        let f: Point = std::array::from_fn(|k| q[k]-at[k] as f32);
        let index = (at[0]*n[1]+at[1])*n[2]+at[2];
        let mix = |a: [f32; 4], b: [f32; 4], f: f32| -> [f32; 4] { std::array::from_fn(|k| a[k]+(b[k]-a[k])*f) };
        let row = |i: usize| mix(self.light[i], self.light[i+more[2]], f[2]);
        let (y, x) = (more[1]*n[2], more[0]*n[1]*n[2]);
        mix(mix(row(index), row(index+y), f[1]), mix(row(index+x), row(index+x+y), f[1]), f[0])
    }
}

/// Linear light to the screen's bytes. A table, as `powf` for every pixel would cost more.
fn srgb(v: f32) -> u8 {
    static TABLE: std::sync::LazyLock<Vec<u8>> = std::sync::LazyLock::new(|| (0..4096).map(|i| {
        let v = i as f32/4095.;
        ((if v <= 0.0031308 { v*12.92 } else { 1.055*v.powf(1./2.4)-0.055 })*255.+0.5) as u8
    }).collect());
    TABLE[(v.clamp(0.,1.)*4095.+0.5) as usize]
}

impl Coarse {
    /// With it how thick the smoke and the fire are, and how far the whole reaches.
    fn of(level: &Level, axes: &[Point; 3], hot: bool) -> (Self, [f32; 2], [f32; 2]) {
        let wide = level.n.iter().max().map_or(1, |n| n.div_ceil(64)).max(1);
        let n = level.n.map(|n| n.div_ceil(wide));
        let mean = |from: &Vec<u8>, value: &(dyn Fn(f32) -> f32 + Sync)| {
            let mut out = vec![0f32; n[0]*n[1]*n[2]];
            if from.is_empty() { return out; }
            let table: Vec<f32> = (0..256).map(|v| value((v as f32/255.).powi(2))).collect();
            shares(&mut out, n[1]*n[2], threads(), &AtomicBool::new(false), |x, layer| {
                for i in x*wide..((x+1)*wide).min(level.n[0]) { for j in 0..level.n[1] {
                    let row = &from[((i+1)*(level.n[1]+2)+j+1)*(level.n[2]+2)+1..][..level.n[2]];
                    for (cells, o) in row.chunks(wide).zip(&mut layer[j/wide*n[2]..]) { *o += cells.iter().map(|&v| table[v as usize]).sum::<f32>(); }
                } }
                for v in layer { *v /= (wide*wide*wide) as f32; }
            });
            out
        };
        let smoke = mean(&level.smoke, &|v| v);
        let mut fire = mean(&level.fire, &|v| shine(v, hot));
        // Files say how dense something is in any unit. So it is as thick as it has to be for most of it to be seen well: the smoke
        // hides nearly everything behind it, the fire about half.
        let long = axes.map(|a| dot(a,a).sqrt()*wide as f32);
        let thick = [(&smoke,6f32),(&fire,1.6)].map(|(data, wanted)| {
            let mut columns = Vec::new();
            for k in 0..3 {
                let stride = [n[1]*n[2], n[2], 1][k];
                for i in (0..data.len()).filter(|i| i/stride%n[k] == 0) {
                    let sum = (0..n[k]).map(|j| data[i+j*stride]).sum::<f32>()*long[k];
                    if sum > 1e-6 { columns.push(sum); }
                }
            }
            if columns.is_empty() { return 0.; }
            let at = columns.len()*3/4;
            wanted / *columns.select_nth_unstable_by(at, f32::total_cmp).1
        });
        // how far it comes, from the middles of the cells in which there is something
        let middle = level.n.map(|n| n as f32/2./wide as f32);
        let (up, side) = 0.32f32.sin_cos();
        let mut reach = [0f32; 2];
        for i in 0..smoke.len() {
            if smoke[i]*thick[0]+fire[i]*thick[1] < 0.02 { continue; }
            let c = [i/(n[1]*n[2]), i/n[2]%n[1], i%n[2]];
            let p: Point = std::array::from_fn(|k| (0..3).map(|a| (c[a] as f32+0.5-middle[a])*axes[a][k]*wide as f32).sum());
            let round = p[0].hypot(p[2]);
            reach = [reach[0].max(round), reach[1].max(p[1].abs()*side+round*up)];
        }
        // (thin all over: its box)
        if reach[0].max(reach[1]) < 0.02 { reach = [0.87,0.8]; }
        let far = n.iter().max().map_or(1, |n| n/12).max(1);
        let mut near = smoke.clone();
        blur(&mut near, n, far);
        if !level.fire.is_empty() { blur(&mut fire, n, (far/2).max(1)); }
        let cell = long.iter().sum::<f32>()/3.;
        let around = near.iter().zip(&fire).map(|(&s, &f)| [fade(s*thick[0]*cell*far as f32*2.), (f*thick[1]*0.12).min(1.2)]).collect();
        (Self { n, wide, smoke, around }, thick, reach)
    }
}

/// The same values on the cells of another grid.
fn moved(from: &Dense, own: &Map, on: Lattice, map: &Map, closed: &AtomicBool) -> Dense {
    let mut to = Dense::new(on);
    let [_,b,c] = on.n;
    let (size, own_size) = (2f64.powi(on.shift as i32), 2f64.powi(from.on.shift as i32));
    // (a cell of the one in cells of the other: a start and three steps)
    let at = |x: usize, y: usize, z: usize| {
        let i = [x,y,z];
        let p = std::array::from_fn(|k| (on.low[k] as f64+i[k] as f64+0.5)*size-0.5);
        across(map, own, p).map(|p| -> [f64; 3] { std::array::from_fn(|k| (p[k]+0.5)/own_size-0.5-from.on.low[k] as f64) })
    };
    let (Some(start), Some(x1), Some(y1), Some(z1)) = (at(0,0,0), at(1,0,0), at(0,1,0), at(0,0,1)) else { return to };
    shares(&mut to.cells, b*c, threads(), closed, |x, layer| {
        for (i, cell) in layer.iter_mut().enumerate() {
            let (y, z) = (i/c, i%c);
            let p: [f64; 3] = std::array::from_fn(|k| start[k]+(x1[k]-start[k])*x as f64+(y1[k]-start[k])*y as f64+(z1[k]-start[k])*z as f64);
            if (0..3).any(|k| p[k] < -1. || p[k] > from.on.n[k] as f64) { continue; }
            let low = p.map(f64::floor);
            let mut sum = 0.;
            for corner in 0..8 {
                let step: [i64; 3] = std::array::from_fn(|k| (corner>>k & 1) as i64);
                let share: f64 = (0..3).map(|k| { let f = p[k]-low[k]; if step[k] == 1 { f } else { 1.-f } }).product();
                sum += share as f32*from.get(std::array::from_fn(|k| low[k] as i64+step[k]));
            }
            *cell.get_mut() = small(sum);
        }
    });
    to
}
