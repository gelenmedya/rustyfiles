//! Where a QR code is: the three squares at its corners, whose dark and light parts stand 1:1:3:1:1 along every line through them.

use super::Grid;
use super::decode;
use crate::thumbs::Bgra;

/// The picture in dark (true) and light.
pub(super) struct Bits {
    w: usize,
    h: usize,
    dark: Vec<bool>,
}

fn shades(img: &Bgra) -> Vec<u8> {
    // (see-through is white)
    let shade = |px: &[u8]| {
        let v = (u32::from(px[0]) * 29 + u32::from(px[1]) * 150 + u32::from(px[2]) * 77) >> 8;
        let a = u32::from(px[3]);
        ((v * a + 255 * (255 - a)) / 255) as u8
    };
    img.data.chunks_exact(4).map(shade).collect()
}

impl Bits {
    /// One line between dark and light for all of it, where the two groups of shades are farthest apart (Otsu).
    pub(super) fn by_picture(img: &Bgra) -> Bits {
        let shades = shades(img);
        let mut count = [0u64; 256];
        shades.iter().for_each(|&s| count[s as usize] += 1);
        let all = shades.len() as f64;
        let total: f64 = count.iter().enumerate().map(|(i, &n)| i as f64 * n as f64).sum();
        let (mut below, mut sum, mut best, mut from, mut to) = (0.0, 0.0, -1.0, 0, 0);
        for (i, &n) in count.iter().enumerate() {
            below += n as f64;
            sum += i as f64 * n as f64;
            if below == 0.0 || below == all {
                continue;
            }
            let apart = (sum / below - (total - sum) / (all - below)).powi(2) * below * (all - below);
            if apart > best * 1.000001 {
                (best, from, to) = (apart, i, i);
            } else if apart > best * 0.999999 {
                to = i;
            }
        }
        let line = (from + to) / 2;
        Bits { w: img.width as usize, h: img.height as usize, dark: shades.iter().map(|&s| s as usize <= line).collect() }
    }

    /// Dark is what is darker than the picture is around it.
    pub(super) fn by_place(img: &Bgra) -> Bits {
        let shades = shades(img);
        let (w, h) = (img.width as usize, img.height as usize);
        let mut sums = vec![0u32; (w + 1) * (h + 1)];
        for y in 0..h {
            let mut row = 0;
            for x in 0..w {
                row += u32::from(shades[y * w + x]);
                sums[(y + 1) * (w + 1) + x + 1] = sums[y * (w + 1) + x + 1].wrapping_add(row);
            }
        }
        let r = (w.min(h) / 10).clamp(12, 120);
        let mut dark = vec![false; w * h];
        for y in 0..h {
            let (t, b) = (y.saturating_sub(r), (y + r + 1).min(h));
            for x in 0..w {
                let (l, e) = (x.saturating_sub(r), (x + r + 1).min(w));
                let sum = sums[b * (w + 1) + e].wrapping_sub(sums[t * (w + 1) + e]).wrapping_sub(sums[b * (w + 1) + l]).wrapping_add(sums[t * (w + 1) + l]);
                let mean = sum / ((b - t) * (e - l)) as u32;
                dark[y * w + x] = u32::from(shades[y * w + x]) + 5 < mean;
            }
        }
        Bits { w, h, dark }
    }

    /// Light for dark: a white code on a dark page.
    pub(super) fn turned(&self) -> Bits {
        Bits { w: self.w, h: self.h, dark: self.dark.iter().map(|d| !d).collect() }
    }

    fn at(&self, x: isize, y: isize) -> Option<bool> {
        (x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h).then(|| self.dark[y as usize * self.w + x as usize])
    }
}

/// A square of a corner: its middle and how wide a module is.
#[derive(Clone, Copy, Debug)]
struct Corner {
    x: f32,
    y: f32,
    module: f32,
    times: u32,
}

fn is_square(runs: &[usize; 5]) -> bool {
    let all: usize = runs.iter().sum();
    let one = all as f32 / 7.0;
    let near = |i: usize, n: f32| (runs[i] as f32 - n * one).abs() <= (0.5 * n * one).max(0.9).min(n * one * 0.7);
    all >= 7 && near(0, 1.0) && near(1, 1.0) && near(2, 3.0) && near(3, 1.0) && near(4, 1.0)
}

/// The five runs through a dark point along a direction, and where their middle lies from the point (in steps).
fn runs_through(bits: &Bits, x: isize, y: isize, (dx, dy): (isize, isize), most: usize) -> Option<([usize; 5], f32)> {
    let mut runs = [0usize; 5];
    let count = |sign: isize, runs: &mut [usize; 5]| {
        let (mut i, mut part) = (if sign > 0 { 1 } else { 0 }, 2usize);
        loop {
            let dark = bits.at(x + sign * i * dx, y + sign * i * dy);
            let wanted = part % 2 == 0;
            if dark != Some(wanted) {
                // (the outer ring ends at the edge of the picture or at the light around it)
                let next = if sign > 0 { part + 1 } else { part.wrapping_sub(1) };
                if next > 4 {
                    return true;
                }
                if dark.is_none() {
                    return false;
                }
                part = next;
                continue;
            }
            runs[part] += 1;
            if runs[part] > most {
                return false;
            }
            i += 1;
        }
    };
    if bits.at(x, y) != Some(true) || !count(-1, &mut runs) {
        return None;
    }
    let before = runs[2];
    if !count(1, &mut runs) {
        return None;
    }
    let middle = (runs[2] as f32 - 1.0) / 2.0 - (before as f32 - 1.0);
    Some((runs, middle))
}

fn corners(bits: &Bits) -> Vec<Corner> {
    let mut out: Vec<Corner> = Vec::new();
    let step = if bits.h > 1400 { 2 } else { 1 };
    for y in (0..bits.h).step_by(step) {
        let row = &bits.dark[y * bits.w..(y + 1) * bits.w];
        // the ends of the runs of this row
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut x = 0;
        while x < bits.w {
            let from = x;
            while x < bits.w && row[x] == row[from] {
                x += 1;
            }
            runs.push((from, x));
        }
        let first = usize::from(!row[0]);
        for five in runs[first.min(runs.len())..].windows(5).step_by(2) {
            let lengths: [usize; 5] = std::array::from_fn(|i| five[i].1 - five[i].0);
            if !is_square(&lengths) {
                continue;
            }
            let all: usize = lengths.iter().sum();
            // (outside it is light, also at the edge of the picture)
            let cx = (five[2].0 + five[2].1) / 2;
            if out.iter().any(|c| (c.x - cx as f32).abs() < c.module && (c.y - y as f32).abs() < c.module) {
                continue;
            }
            let Some((down, off)) = runs_through(bits, cx as isize, y as isize, (0, 1), all).filter(|(r, _)| is_square(r)) else { continue };
            let cy = y as f32 + off;
            let Some((across, off)) = runs_through(bits, cx as isize, cy.round() as isize, (1, 0), all).filter(|(r, _)| is_square(r)) else { continue };
            let (wide, high) = (across.iter().sum::<usize>() as f32, down.iter().sum::<usize>() as f32);
            if wide.max(high) > 1.5 * wide.min(high) {
                continue;
            }
            let new = Corner { x: cx as f32 + off + 0.5, y: cy + 0.5, module: (wide + high) / 14.0, times: 1 };
            match out.iter_mut().find(|c| (c.x - new.x).abs() < 2.0 * c.module && (c.y - new.y).abs() < 2.0 * c.module) {
                Some(c) => c.times += 1,
                None => out.push(new),
            }
        }
    }
    out
}

/// From a place on the grid (modules) to one on the picture.
struct Plane([f32; 8]);

impl Plane {
    /// The one that takes four places to four others.
    fn new(from: [(f32, f32); 4], to: [(f32, f32); 4]) -> Option<Plane> {
        let mut m = [[0f64; 9]; 8];
        for i in 0..4 {
            let ((u, v), (x, y)) = (from[i], to[i]);
            let [u, v, x, y] = [u, v, x, y].map(f64::from);
            m[2 * i] = [u, v, 1.0, 0.0, 0.0, 0.0, -u * x, -v * x, x];
            m[2 * i + 1] = [0.0, 0.0, 0.0, u, v, 1.0, -u * y, -v * y, y];
        }
        for c in 0..8 {
            let p = (c..8).max_by(|&a, &b| m[a][c].abs().total_cmp(&m[b][c].abs()))?;
            m.swap(c, p);
            if m[c][c].abs() < 1e-9 {
                return None;
            }
            let row = m[c];
            for (r, other) in m.iter_mut().enumerate().filter(|(r, _)| *r != c) {
                let _ = r;
                let by = other[c] / row[c];
                other.iter_mut().zip(row).for_each(|(o, p)| *o -= by * p);
            }
        }
        Some(Plane(std::array::from_fn(|i| (m[i][8] / m[i][i]) as f32)))
    }

    fn at(&self, u: f32, v: f32) -> (f32, f32) {
        let m = &self.0;
        let d = m[6] * u + m[7] * v + 1.0;
        ((m[0] * u + m[1] * v + m[2]) / d, (m[3] * u + m[4] * v + m[5]) / d)
    }

    /// Whether the module at (x, y) is dark: its middle and four places around it have a say.
    fn dark(&self, bits: &Bits, x: f32, y: f32) -> Option<bool> {
        let mut dark = 0;
        for (dx, dy) in [(0.0, 0.0), (0.0, 0.0), (0.0, 0.0), (-0.2, -0.2), (0.2, -0.2), (-0.2, 0.2), (0.2, 0.2)] {
            let (px, py) = self.at(x + 0.5 + dx, y + 0.5 + dy);
            dark += i32::from(bits.at(px.floor() as isize, py.floor() as isize)?);
        }
        Some(dark >= 4)
    }
}

/// How much of the two dotted lines between the squares is there (0 to 1).
fn dotted(bits: &Bits, plane: &Plane, size: usize) -> f32 {
    let (mut good, mut all) = (0, 0);
    for i in 8..size - 8 {
        for (x, y) in [(i, 6), (6, i)] {
            all += 1;
            good += i32::from(plane.dark(bits, x as f32, y as f32) == Some(i % 2 == 0));
        }
    }
    good as f32 / all as f32
}

/// The last small square moves the fourth corner to where it is, for a code that is seen from the side.
fn with_small_square(bits: &Bits, plane: Plane, version: usize, size: usize, from: [(f32, f32); 4], to: [(f32, f32); 4]) -> Plane {
    if version < 2 {
        return plane;
    }
    let at = size as f32 - 7.0;
    let mut best = (0, 0.0f32, (0.0, 0.0));
    for dy in -12..=12 {
        for dx in -12..=12 {
            let (dx, dy) = (dx as f32 / 3.0, dy as f32 / 3.0);
            let mut good = 0;
            for y in -2i32..=2 {
                for x in -2i32..=2 {
                    let ring = x.abs().max(y.abs());
                    good += i32::from(plane.dark(bits, at + dx + x as f32, at + dy + y as f32) == Some(ring != 1));
                }
            }
            let far = dx * dx + dy * dy;
            if good > best.0 || (good == best.0 && far < best.1) {
                best = (good, far, (dx, dy));
            }
        }
    }
    // (its middle among the places that are as good would be better still; the nearest one is near enough)
    if best.0 < 23 || best.1 < 0.12 {
        return plane;
    }
    let (dx, dy) = best.2;
    let (mut from, mut to) = (from, to);
    to[3] = plane.at(at + dx + 0.5, at + dy + 0.5);
    from[3] = (at + 0.5, at + 0.5);
    Plane::new(from, to).unwrap_or(plane)
}

/// The box around a code: left, top, right, bottom.
type Place = (f32, f32, f32, f32);

/// The grids of the codes that seem to be there, the likeliest first.
pub(super) fn grids(bits: &Bits) -> Vec<(Grid, Place)> {
    let mut corners = corners(bits);
    corners.sort_by_key(|c| std::cmp::Reverse(c.times));
    corners.truncate(48);
    // three squares of a size at a right angle, as far from the one in the middle as each other
    let mut threes: Vec<(f32, [Corner; 3])> = Vec::new();
    for (i, a) in corners.iter().enumerate() {
        for (j, b) in corners.iter().enumerate().filter(|(j, _)| *j != i) {
            for (_, c) in corners.iter().enumerate().skip(j + 1).filter(|(k, _)| *k != i) {
                let (small, large) = [a, b, c].iter().fold((f32::INFINITY, 0.0f32), |(s, l), c| (s.min(c.module), l.max(c.module)));
                if large > 1.5 * small {
                    continue;
                }
                let ((bx, by), (cx, cy)) = ((b.x - a.x, b.y - a.y), (c.x - a.x, c.y - a.y));
                let (ab, ac) = (bx.hypot(by), cx.hypot(cy));
                let off = (ab - ac).abs() / ab.max(ac) + ((bx * cx + by * cy) / (ab * ac)).abs();
                // (14 modules at least; one is measured up to 1.41 times too wide on a turned code)
                if off > 0.5 || ab.min(ac) < 9.0 * small || ab.max(ac) > 175.0 * large {
                    continue;
                }
                // (right and down of the middle one, seen from it)
                let (right, down) = if bx * cy - by * cx > 0.0 { (b, c) } else { (c, b) };
                threes.push((off + (large / small - 1.0), [*a, *right, *down]));
            }
        }
    }
    threes.sort_by(|a, b| a.0.total_cmp(&b.0));
    threes.truncate(300);
    let mut out: Vec<(f32, Grid, Place)> = Vec::new();
    for (_, [a, right, down]) in threes {
        let module = (a.module + right.module + down.module) / 3.0;
        let sides = ((right.x - a.x).hypot(right.y - a.y) + (down.x - a.x).hypot(down.y - a.y)) / 2.0;
        let guess = sides / module + 7.0;
        let to = [(a.x, a.y), (right.x, right.y), (down.x, down.y), (right.x + down.x - a.x, right.y + down.y - a.y)];
        // the sizes whose dotted lines fit (a small code has short ones: a neighbour may fit as well)
        let mut fitting: Vec<(f32, usize)> = Vec::new();
        for version in 1..=40usize {
            let size = version * 4 + 17;
            // (a module's width across a turned square is up to 1.41 times its own)
            if !(0.85 * guess - 3.0..1.5 * guess + 3.0).contains(&(size as f32)) {
                continue;
            }
            let Some(plane) = Plane::new(middles(size), to) else { continue };
            let fits = dotted(bits, &plane, size);
            if fits > 0.65 {
                fitting.push((fits, version));
            }
        }
        fitting.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (fits, version) in fitting.into_iter().take(3) {
            let size = version * 4 + 17;
            let Some(plane) = Plane::new(middles(size), to) else { continue };
            let plane = with_small_square(bits, plane, version, size, middles(size), to);
            let dark: Option<Vec<bool>> = (0..size * size).map(|i| plane.dark(bits, (i % size) as f32, (i / size) as f32)).collect();
            let Some(dark) = dark else { continue };
            let s = size as f32;
            let ends = [plane.at(0.0, 0.0), plane.at(s, 0.0), plane.at(0.0, s), plane.at(s, s)];
            let place = ends.iter().fold((f32::INFINITY, f32::INFINITY, 0.0f32, 0.0f32), |p, e| (p.0.min(e.0), p.1.min(e.1), p.2.max(e.0), p.3.max(e.1)));
            out.push((fits, Grid { size, dark }, place));
        }
    }
    out.sort_by(|a, b| b.0.total_cmp(&a.0));
    out.into_iter().map(|(_, grid, place)| (grid, place)).collect()
}

/// The middles of the three squares on the grid, and the corner that has none.
fn middles(size: usize) -> [(f32, f32); 4] {
    let far = size as f32 - 3.5;
    debug_assert!(decode::alignment(size / 4 - 4).len() < 8);
    [(3.5, 3.5), (far, 3.5), (3.5, far), (far, far)]
}
