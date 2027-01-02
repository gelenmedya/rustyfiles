//! An orthographic depth buffer, filled by several threads. Which triangle is seen where is found first; the light is worked out
//! afterwards, once for each pixel, so its cost depends on the window and not on the model.
use super::mesh::{Mesh, Point, Triangle};
use rf_win::thumbs::Bgra;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering::Relaxed};

#[derive(Clone, Copy, PartialEq)]
pub struct Camera {
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
    pub wire: bool,
}

impl Default for Camera {
    fn default() -> Self { Self { yaw: -0.52, pitch: 0.32, zoom: 1., wire: false } }
}

impl Camera {
    /// The view the preview opens with. Wireframe is a way of drawing and not a view, so it stays as it is.
    pub fn first_view(self) -> Self { Self { wire: self.wire, ..Self::default() } }
}

pub struct Picture {
    pub image: Bgra,
    /// Too much was on top of each other: some triangles are missing, and the window has to say so.
    pub incomplete: bool,
}

/// Pixels looked at for one picture. A file can ask for a million triangles that each cover the window.
const WORK: i64 = 2_000_000_000;
/// Triangles a thread takes at a time.
const SHARE: usize = 4096;

/// The model turned towards the viewer: x to the right, y up, z to the viewer.
struct Turn { s: f32, c: f32, t: f32, d: f32 }

impl Turn {
    fn new(cam: Camera) -> Self {
        let ((s,c),(t,d)) = (cam.yaw.sin_cos(), cam.pitch.sin_cos());
        Self { s, c, t, d }
    }
    #[inline(always)]
    fn point(&self, [x,y,z]: Point) -> Point {
        let away = z*self.c - x*self.s;
        [x*self.c + z*self.s, y*self.d - away*self.t, y*self.t + away*self.d]
    }
}

/// `fine`: every pixel from four, for a picture that stands still.
pub fn draw(mesh: &Mesh, cam: Camera, width: usize, height: usize, fine: bool) -> Picture {
    let k = if fine { 2 } else { 1 };
    let (w, h) = (width.max(1)*k, height.max(1)*k);
    let turn = Turn::new(cam);
    // As large as it can be without leaving the picture while it is turned around: the size must not jump with every movement.
    let scale = 0.46 * (w as f32/mesh.reach[0].max(0.01)).min(h as f32/mesh.reach[1].max(0.01)) * cam.zoom;
    // Depth in the upper half, the triangle's number + 1 in the lower: the larger of two values is the nearer one, whichever thread
    // comes first, so the threads need no lock and the picture does not depend on their order. 0 is the background.
    let mut seen: Vec<AtomicU64> = Vec::new();
    seen.resize_with(w*h, || AtomicU64::new(0));
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 8);
    let (next, work, incomplete) = (AtomicUsize::new(0), AtomicI64::new(WORK), AtomicBool::new(false));
    let fill = || loop {
        let from = next.fetch_add(SHARE, Relaxed);
        if from >= mesh.triangles.len() { break; }
        let mut done = 0;
        for (i, tri) in mesh.triangles[from..mesh.triangles.len().min(from+SHARE)].iter().enumerate() {
            let tri = tri.map(|p| {
                let [x,y,z] = turn.point(p);
                [w as f32*0.5 + x*scale, h as f32*0.5 - y*scale, z]
            });
            done += triangle(&tri, (from+i+1) as u64, cam.wire.then_some(k as f32*0.6), w, h, &seen) as i64;
            if done > 1<<20 && work.fetch_sub(std::mem::take(&mut done), Relaxed) < 0 { incomplete.store(true, Relaxed); return; }
        }
        if work.fetch_sub(done, Relaxed) < 0 { incomplete.store(true, Relaxed); return; }
    };
    // (few triangles are drawn sooner than a thread starts)
    if mesh.triangles.len() < SHARE { fill(); } else {
        std::thread::scope(|s| { for _ in 1..threads { s.spawn(fill); } fill(); });
    }

    let mut data = vec![0u8; width.max(1)*height.max(1)*4];
    let row = width.max(1)*4;
    let rows = height.max(1).div_ceil(threads);
    std::thread::scope(|s| for (part, out) in data.chunks_mut(rows*row).enumerate() {
        let (seen, turn) = (&seen, &turn);
        s.spawn(move || {
            let mut last = (0u32, [0u8; 3]);
            for (y, line) in out.chunks_exact_mut(row).enumerate() {
                let y = (part*rows + y)*k;
                for (x, px) in line.chunks_exact_mut(4).enumerate() {
                    let (mut sum, mut hit) = ([0u32; 3], 0);
                    for at in (0..k*k).map(|i| (y+i/k)*w + x*k + i%k) {
                        let id = seen[at].load(Relaxed) as u32;
                        if id == 0 { continue; }
                        if id != last.0 { last = (id, if cam.wire { [248,205,122] } else { light(&mesh.triangles[id as usize-1], turn) }); }
                        for (s, c) in sum.iter_mut().zip(last.1) { *s += c as u32; }
                        hit += 1;
                    }
                    if hit > 0 {
                        for (to, s) in px.iter_mut().zip(sum) { *to = (s/hit) as u8; }
                        px[3] = (255*hit/(k*k) as u32) as u8;
                    }
                }
            }
        });
    });
    Picture { image: Bgra { width: width.max(1) as u32, height: height.max(1) as u32, data }, incomplete: incomplete.into_inner() }
}

/// Both sides of a face are lit: files often have them the wrong way round, and a preview has to show what is there.
fn light(tri: &Triangle, turn: &Turn) -> [u8; 3] {
    let [a,b,c] = tri.map(|p| turn.point(p));
    let (u, v): (Point, Point) = (std::array::from_fn(|k| b[k]-a[k]), std::array::from_fn(|k| c[k]-a[k]));
    let n = [u[1]*v[2]-u[2]*v[1], u[2]*v[0]-u[0]*v[2], u[0]*v[1]-u[1]*v[0]];
    let long = (n[0]*n[0]+n[1]*n[1]+n[2]*n[2]).sqrt();
    let lit = if long > 0. { ((-0.4*n[0]+0.65*n[1]+0.63*n[2])*n[2].signum()/long).max(0.) } else { 0. };
    let shade = 0.27+0.73*lit;
    [(252.*shade) as u8, (211.*shade) as u8, (151.*shade) as u8]
}

/// Fills one triangle and says how many pixels it looked at.
#[inline(always)]
fn triangle(&[a,b,c]: &[Point; 3], id: u64, wire: Option<f32>, w: usize, h: usize, seen: &[AtomicU64]) -> usize {
    // the pixels whose middle lies in the box around it; most triangles of a dense model have none
    let span = |i: usize, max: usize| {
        let (low, high) = (a[i].min(b[i]).min(c[i]), a[i].max(b[i]).max(c[i]));
        ((low-0.5).ceil().max(0.) as usize, ((high-0.5).floor()+1.).max(0.).min(max as f32) as usize)
    };
    let (left, right) = span(0, w);
    if left >= right { return 0; }
    let (top, bottom) = span(1, h);
    if top >= bottom { return 0; }
    let (x, y, z) = (b[0]-a[0], b[1]-a[1], b[2]-a[2]);
    let (u, v, q) = (c[0]-a[0], c[1]-a[1], c[2]-a[2]);
    let area = x*v-y*u;
    if area == 0. || !area.is_finite() { return 0; }
    // the shares of b and c, and how they change from one pixel to the next
    let (bx, by, cx, cy) = (v/area, -u/area, -y/area, x/area);
    let thin = wire.map(|t| {
        let long = |x: f32, y: f32| t*(x*x+y*y).sqrt()/area.abs();
        [long(x-u,y-v), long(u,v), long(x,y)]
    });
    // a little over the edge: two neighbours may both have a pixel, but never neither
    const EDGE: f32 = -1e-4;
    let wide = right-left > 12;
    let mut looked = 0;
    for j in top..bottom {
        let dy = j as f32+0.5-a[1];
        let row = j*w;
        let (mut left, mut right) = (left, right);
        if wide {
            // where this row enters and leaves the triangle: a long thin one fills only a little of its box
            for (at, step) in [(dy*by, bx), (dy*cy, cx), (1.-dy*(by+cy), -bx-cx)] {
                let edge = (EDGE-at)/step + a[0]-0.5;
                if step > 0. { left = left.max(edge.floor().max(0.) as usize); }
                if step < 0. { right = right.min((edge.ceil()+1.).max(0.) as usize); }
            }
        }
        looked += right.saturating_sub(left) + 1;
        for i in left..right {
            let dx = i as f32+0.5-a[0];
            let (pb, pc) = (dx*bx+dy*by, dx*cx+dy*cy);
            let pa = 1.-pb-pc;
            if pa < EDGE || pb < EDGE || pc < EDGE { continue; }
            if let Some([ta,tb,tc]) = thin && pa > ta && pb > tb && pc > tc { continue; }
            // the bits of a float, put into an order that whole numbers have too
            let bits = (a[2]+pb*z+pc*q).to_bits();
            let depth = if bits>>31 == 1 { !bits } else { bits | 1<<31 };
            let value = (depth as u64) << 32 | id;
            let pixel = &seen[row+i];
            if value > pixel.load(Relaxed) { pixel.fetch_max(value, Relaxed); }
        }
    }
    looked
}
