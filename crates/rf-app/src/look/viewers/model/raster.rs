//! A depth buffer, filled by several threads: of the whole model without perspective, or of what a camera in it sees (`eye`). Which triangle is seen where is found first; the light is worked out
//! afterwards, once for each pixel, so its cost depends on the window and not on the model.
use super::{eye::{Eye, View}, texture::{self, Texture}};
use super::mesh::{Alpha, MAX, Mesh, PLAIN, Point, unpack};
use crate::look::config::ModelQuality;
use rf_win::thumbs::Bgra;
use std::sync::{Mutex, atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering::Relaxed}};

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
pub struct Turn { s: f32, c: f32, t: f32, d: f32 }

impl Turn {
    pub fn new(cam: Camera) -> Self {
        let ((s,c),(t,d)) = (cam.yaw.sin_cos(), cam.pitch.sin_cos());
        Self { s, c, t, d }
    }
    #[inline(always)]
    pub fn point(&self, [x,y,z]: Point) -> Point {
        let away = z*self.c - x*self.s;
        [x*self.c + z*self.s, y*self.d - away*self.t, y*self.t + away*self.d]
    }
}

/// The depth buffer. It is kept from picture to picture: fresh memory for each one took as long as finding the triangles.
#[derive(Default)]
pub struct Canvas(Vec<AtomicU64>, Vec<AtomicU64>);

impl Canvas {
    pub fn clean(&mut self, size: usize, threads: usize) -> &[AtomicU64] {
        self.0.resize_with(size, AtomicU64::default);
        std::thread::scope(|s| for part in self.0.chunks_mut(size.div_ceil(threads)) {
            s.spawn(|| for p in part { *p.get_mut() = 0; });
        });
        &self.0
    }

    pub fn pixels(&self) -> &[AtomicU64] { &self.0 }

    /// Every pixel anew, from what they all are now.
    pub fn copy(&mut self, threads: usize, value: impl Fn(&[AtomicU64], usize) -> u64 + Sync) {
        let size = self.0.len();
        self.1.resize_with(size, AtomicU64::default);
        let share = size.div_ceil(threads).max(1);
        let (from, value) = (&self.0[..], &value);
        std::thread::scope(|s| for (n, part) in self.1.chunks_mut(share).enumerate() {
            s.spawn(move || for (i, p) in part.iter_mut().enumerate() { *p.get_mut() = value(from, n*share+i); });
        });
        std::mem::swap(&mut self.0, &mut self.1);
    }
}

/// What the picture costs, in one place.
#[derive(Clone, Copy, PartialEq)]
pub struct Quality {
    /// Of a pixel, when the picture stands still: 1, 2 or 4. While it turns it is always 1.
    pub samples: usize,
    /// The longest side of a material's picture.
    pub texture: u32,
    /// Rounded shapes for files that have none, and less light in grooves.
    pub smooth: bool,
    /// A model with more of them is not shown.
    pub triangles: usize,
}

impl From<ModelQuality> for Quality {
    fn from(q: ModelQuality) -> Self {
        // (the settings file can hold any number)
        let texture = if q.texture == 0 { u32::MAX } else { q.texture };
        Self { samples: q.edges as usize, texture, smooth: q.soft, triangles: (q.triangles as usize).saturating_mul(1_000_000).clamp(1_000_000, MAX) }
    }
}

impl Default for Quality {
    fn default() -> Self { ModelQuality::BALANCED.into() }
}

pub fn draw(mesh: &Mesh, cam: Camera, width: usize, height: usize, still: bool, quality: &Quality, canvas: &mut Canvas) -> Picture {
    through(mesh, None, cam, width, height, still, quality, canvas)
}

/// The same, or what a camera in the scene sees: that picture has the camera's proportions, and `cam` turns it from where it stands.
#[allow(clippy::too_many_arguments)]
pub fn through(mesh: &Mesh, eye: Option<&Eye>, cam: Camera, width: usize, height: usize, still: bool, quality: &Quality, canvas: &mut Canvas) -> Picture {
    let (width, height) = eye.map_or((width, height), |e| e.size(width, height));
    let samples = if still { quality.samples } else { 1 };
    // side by side, and one over the other
    let (kx, ky) = match samples { 4.. => (2,2), 2..4 => (2,1), _ => (1,1) };
    let k = kx*ky;
    let (w, h) = (width.max(1)*kx, height.max(1)*ky);
    let turn = Turn::new(cam);
    let view = eye.map(|e| View::new(e, cam, w, h));
    // As large as it can be without leaving the picture while it is turned around: the size must not jump with every movement.
    let scale = 0.46 * (width.max(1) as f32/mesh.reach[0].max(0.01)).min(height.max(1) as f32/mesh.reach[1].max(0.01)) * cam.zoom;
    // Depth in the upper half, the triangle's number + 1 in the lower: the larger of two values is the nearer one, whichever thread
    // comes first, so the threads need no lock and the picture does not depend on their order. 0 is the background.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 12);
    let seen = canvas.clean(w*h, threads);
    let (next, work, incomplete) = (AtomicUsize::new(0), AtomicI64::new(WORK), AtomicBool::new(false));
    let project = |p: Point| {
        let [x,y,z] = turn.point(p);
        [w as f32*0.5 + x*scale*kx as f32, h as f32*0.5 - y*scale*ky as f32, z]
    };
    // (one look instead of one for each triangle: most models are solid)
    let solid = mesh.materials.iter().all(|m| m.alpha == Alpha::None);
    let fill = || loop {
        let from = next.fetch_add(SHARE, Relaxed);
        if from >= mesh.triangles.len() { break; }
        let mut done = 0;
        for (i, tri) in mesh.triangles[from..mesh.triangles.len().min(from+SHARE)].iter().enumerate() {
            let id = (from+i+1) as u64;
            if let Some(view) = &view {
                view.pieces(tri, |tri, shares| {
                    let near = (!view.parallel).then(|| tri.map(|p| p[2]));
                    let holes = if solid { None } else { Holes::of(mesh, from+i, tri, |uv| shares.map(|s| std::array::from_fn(|k| s[0]*uv[0][k]+s[1]*uv[1][k]+s[2]*uv[2][k]))).map(|h| Holes { near, ..h }) };
                    done += triangle(tri, id, cam.wire.then_some(ky as f32*0.6), holes, w, h, seen) as i64;
                });
                if done > 1<<20 && work.fetch_sub(std::mem::take(&mut done), Relaxed) < 0 { incomplete.store(true, Relaxed); return; }
                continue;
            }
            let tri = tri.map(project);
            let holes = if solid { None } else { Holes::of(mesh, from+i, &tri, |uv| uv) };
            done += triangle(&tri, id, cam.wire.then_some(ky as f32*0.6), holes, w, h, seen) as i64;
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
    let hollow = match &view {
        Some(view) => Hollow { far: !view.parallel, ..Hollow::new(w, h, kx, ky, view.scale()/kx as f32) },
        None => Hollow::new(w, h, kx, ky, scale),
    };
    // Small shares: the model seldom fills the whole height. Several lines at once, as neighbours show the same triangles.
    const LINES: usize = 8;
    let shares = Mutex::new(data.chunks_mut(row*LINES).enumerate());
    let paint = || {
        // the triangles met last, by the end of their number
        const KEPT: usize = 256;
        let mut kept: Vec<(u32, Option<Face>)> = Vec::new();
        kept.resize_with(KEPT, || (0, None));
        loop {
            let Some((share, lines)) = shares.lock().unwrap().next() else { break };
            for (y, line) in lines.chunks_exact_mut(row).enumerate() {
                let y = share*LINES+y;
                let (mut shade, mut found) = ((1., usize::MAX), None);
                for (x, px) in line.chunks_exact_mut(4).enumerate() {
                    let (left, top) = (x*kx, y*ky);
                    let mut ids = [0u32; 4];
                    for i in 0..k { ids[i] = seen[(top+i/kx)*w+left+i%kx].load(Relaxed) as u32; }
                    let ids = &ids[..k];
                    if ids.iter().all(|&id| id == 0) { continue; }
                    let mut color = |id: u32, x: f32, y: f32| {
                        if cam.wire { return [0.24,0.61,0.94]; }
                        let kept = &mut kept[id as usize%KEPT];
                        if kept.0 != id { *kept = (id, Some(match &view {
                            Some(view) => Face::through(mesh, id as usize-1, view),
                            None => Face::new(mesh, id as usize-1, &project, &turn),
                        })); }
                        kept.1.as_ref().unwrap().color(x, y)
                    };
                    let (sum, hit) = if ids.iter().all(|&id| id == ids[0]) {
                        // all of one triangle: one colour, from the middle
                        (color(ids[0], left as f32+kx as f32*0.5, top as f32+ky as f32*0.5), k)
                    } else {
                        let (mut sum, mut hit) = ([0f32; 3], 0);
                        for (i, &id) in ids.iter().enumerate().filter(|(_, id)| **id != 0) {
                            for (s, c) in sum.iter_mut().zip(color(id, (left+i%kx) as f32+0.5, (top+i/kx) as f32+0.5)) { *s += c; }
                            hit += 1;
                        }
                        (sum.map(|s| s/hit as f32), hit)
                    };
                    // (for a moving picture every other pixel is enough)
                    if quality.smooth && !cam.wire && (still || x&1 == 0 || shade.1 != x-1) {
                        // (from a part of the pixel that shows the model)
                        let i = ids.iter().position(|&id| id != 0).unwrap_or(0);
                        shade = (hollow.at(seen, left+i%kx, top+i/kx, &mut found), x);
                    }
                    // (blue first)
                    for (to, s) in px.iter_mut().zip([sum[2],sum[1],sum[0]]) { *to = srgb(s*shade.0); }
                    px[3] = (255*hit/k) as u8;
                }
            }
        }
    };
    std::thread::scope(|s| { for _ in 1..threads { s.spawn(paint); } paint(); });
    drop(shares);
    Picture { image: Bgra { width: width.max(1) as u32, height: height.max(1) as u32, data }, incomplete: incomplete.into_inner() }
}

/// How much light reaches a pixel, from the depth around it: a little less in a groove, a little more on an edge. Two pixels on
/// opposite sides are looked at together, so a slope on its own changes nothing.
///
/// Each pair of them is in another direction and at another distance, as a few that are equally far show an edge again as steps in the
/// light beside it. A pixel looks at eight pairs, the one after it at the other eight, and both take what the two have found.
///
/// `far`: the depths are one over the distance. Then a part of the distance is what a length of the model is in the other view.
pub struct Hollow { pairs: [[Pair; 8]; 2], w: usize, h: usize, margin: usize, deep: f32, far: bool }

/// How far to the side, up and in the list of pixels, and what turns a depth over that distance into a slope.
#[derive(Clone, Copy, Default)]
struct Pair { x: isize, y: isize, step: isize, slope: f32 }

/// What the pixel before has found.
#[derive(Clone, Copy)]
pub struct Found { x: usize, depth: f32, sum: f32, half: usize }

impl Hollow {
    pub fn new(w: usize, h: usize, kx: usize, ky: usize, scale: f32) -> Self {
        let mut pairs = [[Pair::default(); 8]; 2];
        // (in pixels of the finished picture)
        let reach = ((h/ky) as f32*0.022).max(2.);
        for i in 0..16 {
            let far = (reach*((i as f32+0.5)/16.).powf(1.3)).max(1.);
            // (the golden part of half a turn: however many there are, they are spread evenly)
            let (s, c) = (i as f32*0.618_034*std::f32::consts::PI).sin_cos();
            let (x, y) = ((c*far).round(), (s*far).round());
            let (dx, dy) = (x as isize*kx as isize, y as isize*ky as isize);
            pairs[i%2][i/2] = Pair { x: dx, y: dy, step: dy*w as isize+dx, slope: scale/(x*x+y*y).sqrt() };
        }
        // (depths are compared in the model's own size)
        Self { pairs, w, h, margin: (reach.ceil() as usize+1)*2, deep: if scale > 0. { 2.*reach/scale } else { 0. }, far: false }
    }

    pub fn at(&self, seen: &[AtomicU64], x: usize, y: usize, before: &mut Option<Found>) -> f32 {
        let depth = near(seen[y*self.w+x].load(Relaxed));
        let (half, other) = match before {
            Some(b) if x-b.x <= 4 && self.between(b.depth,depth).abs() < self.deep => (1-b.half, b.sum),
            _ => (0, self.look(seen, x, y, depth, 1)),
        };
        let sum = self.look(seen, x, y, depth, half);
        *before = Some(Found { x, depth, sum, half });
        let sum = (sum+other)/16.;
        if sum > 0. { 1.-(sum*1.8).min(0.6) } else { 1.-(sum*0.25).max(-0.15) }
    }

    #[inline(always)]
    fn between(&self, there: f32, here: f32) -> f32 { if self.far { (there-here)/here } else { there-here } }

    fn look(&self, seen: &[AtomicU64], x: usize, y: usize, here: f32, half: usize) -> f32 {
        let (w, h, m) = (self.w, self.h, self.margin);
        let at = y*w+x;
        let rim = x < m || y < m || x+m >= w || y+m >= h;
        let mut sum = 0.;
        for p in &self.pairs[half] {
            if rim && [(x,p.x,w),(y,p.y,h)].iter().any(|&(v,d,end)| v < d.unsigned_abs() || v+d.unsigned_abs() >= end) { continue; }
            let (a, b) = (seen[at.wrapping_add_signed(p.step)].load(Relaxed), seen[at.wrapping_add_signed(-p.step)].load(Relaxed));
            // The background is not near and not far. One side alone would make a groove of every slope that ends there.
            if a == 0 || b == 0 { continue; }
            let (a, b) = (self.between(near(a),here), self.between(near(b),here));
            // What is far in front or behind does not touch this place and takes no light from it.
            let far = a.abs().max(b.abs())/self.deep;
            if far >= 1. { continue; }
            // (seen at a slant, a surface is longer than it looks and its hollows are less deep)
            let slant = (a-b)*0.5*p.slope;
            let bend = (a+b)*p.slope/(1.+slant*slant);
            // (a round shape is made of flat pieces, and the small bends between them are not to be seen)
            sum += (bend.abs()-0.25).clamp(0.,0.8).copysign(bend)*(1.-far*far);
        }
        sum
    }
}

/// Linear light to the screen's bytes. A table, as `powf` for every pixel would cost more than the rest.
fn srgb(v: f32) -> u8 {
    static TABLE: std::sync::LazyLock<Vec<u8>> = std::sync::LazyLock::new(|| (0..4096).map(|i| {
        let v = i as f32/4095.;
        ((if v <= 0.0031308 { v*12.92 } else { 1.055*v.powf(1./2.4)-0.055 })*255.+0.5) as u8
    }).collect());
    TABLE[(v.clamp(0.,1.)*4095.+0.5) as usize]
}

/// A triangle that is seen, ready to give the colour of its pixels.
struct Face<'a> {
    a: Point,
    /// The picture on it, and the place in it of each corner.
    picture: Option<(&'a Bgra, [[f32; 2]; 3])>,
    /// The shares of the corners b and c, as in `triangle`.
    shares: [f32; 4],
    normals: [Point; 3],
    flat: bool,
    color: [f32; 3],
    /// Seen by a camera in the scene.
    seen: Option<Seen<'a>>,
}

/// How to find the shares in a pixel then, the texture, and how many pixels (twice) the triangle would have at the distance 1.
struct Seen<'a> { rows: [Point; 3], texture: Option<&'a Texture>, area: f32 }

impl<'a> Face<'a> {
    fn new(mesh: &'a Mesh, i: usize, project: &impl Fn(Point) -> Point, turn: &Turn) -> Self {
        let [a,b,c] = mesh.triangles[i].map(project);
        let (x, y, u, v) = (b[0]-a[0], b[1]-a[1], c[0]-a[0], c[1]-a[1]);
        let area = x*v-y*u;
        let [p,q,r] = mesh.triangles[i].map(|p| turn.point(p));
        let (s, t): (Point, Point) = (std::array::from_fn(|k| q[k]-p[k]), std::array::from_fn(|k| r[k]-p[k]));
        let mut own = unit([s[1]*t[2]-s[2]*t[1], s[2]*t[0]-s[0]*t[2], s[0]*t[1]-s[1]*t[0]]);
        // Both sides of a face are lit: files often have them the wrong way round, and a preview has to show what is there.
        if own[2] < 0. { own = own.map(|v| -v); }
        let mut face = Self::of(mesh, i, own, area.abs(), |n| turn.point(n));
        face.a = a;
        face.shares = [v/area, -u/area, -y/area, x/area];
        face
    }

    fn through(mesh: &'a Mesh, i: usize, view: &View) -> Self {
        let (rows, area, own) = view.face(&mesh.triangles[i]);
        let mut face = Self::of(mesh, i, own, area, |n| view.direction(n));
        face.seen = Some(Seen { rows, texture: face.picture.and_then(|_| mesh.texture_of(i)), area });
        face
    }

    /// `own`: where it faces; `area`: its pixels, twice.
    fn of(mesh: &'a Mesh, i: usize, own: Point, area: f32, turn: impl Fn(Point) -> Point) -> Self {
        let mut flat = true;
        let normals = if mesh.normals.is_empty() { mesh.smooth.get().and_then(|n| n.get(i)) } else { mesh.normals.get(i) }.copied().unwrap_or_default().map(|n| {
            if n == 0 { return own; }
            let n = turn(unpack(n));
            flat = false;
            if n[0]*own[0]+n[1]*own[1]+n[2]*own[2] < 0. { n.map(|v| -v) } else { n }
        });
        let material = mesh.materials.get(mesh.material.get(i).copied().unwrap_or(0) as usize);
        let texture = mesh.texture_of(i);
        let color = material.filter(|m| texture.is_some() || m.texture.is_none()).map_or(PLAIN, |m| m.color);
        let picture = texture.zip(mesh.uv.get(i)).map(|(t, &uv)| {
            (t.level(turned(&uv), area), uv)
        });
        let mut face = Self { a: [0.; 3], picture, shares: [0.; 4], normals, flat, color, seen: None };
        if flat && picture.is_none() { face.color = light(own, color); }
        face
    }

    fn color(&self, x: f32, y: f32) -> [f32; 3] {
        if self.flat && self.picture.is_none() { return self.color; }
        let mut picture = self.picture;
        let (b, c) = if let Some(seen) = &self.seen {
            let [a,b,c] = seen.rows.map(|r| (r[0]*x+r[1]*y+r[2]).max(0.));
            // (one over the distance)
            let near = a+b+c;
            // A floor goes from the feet to the horizon: each pixel has its own size of the picture on it.
            if let (Some((level, uv)), Some(texture)) = (&mut picture, seen.texture) { *level = texture.level(turned(uv), seen.area*near*near*near); }
            (b/near, c/near)
        } else {
            let (dx, dy, [bx,by,cx,cy]) = (x-self.a[0], y-self.a[1], self.shares);
            // (a pixel at the edge lies a little outside)
            let b = (dx*bx+dy*by).max(0.).min(1.);
            (b, (dx*cx+dy*cy).min(1.-b).max(0.))
        };
        let [n,o,p] = &self.normals;
        let mut color = self.color;
        if let Some((level, [d,e,f])) = picture {
            let [u,v] = std::array::from_fn(|k| d[k]*(1.-b-c)+e[k]*b+f[k]*c);
            let [r,g,b] = texture::color(level,u,v);
            color = [color[0]*r, color[1]*g, color[2]*b];
        }
        light(unit(std::array::from_fn(|k| n[k]*(1.-b-c)+o[k]*b+p[k]*c)), color)
    }
}

fn unit(v: Point) -> Point {
    let long = (v[0]*v[0]+v[1]*v[1]+v[2]*v[2]).sqrt();
    if long > 0. { v.map(|v| v/long) } else { [0.,0.,1.] }
}

/// A large soft lamp from the upper left, a weak one from the right, and a sky that is brighter above than below.
fn light(n: Point, color: [f32; 3]) -> [f32; 3] {
    let from = |[x,y,z]: Point| n[0]*x+n[1]*y+n[2]*z;
    let key = ((from([-0.45,0.62,0.643])+0.15)/1.15).max(0.);
    let fill = from([0.80,0.05,0.598]).max(0.);
    let sky = 0.13+0.09*n[1];
    // the lamp a little warm, the sky a little cool
    let lit = [[0.86,0.09,0.95], [0.84,0.10,1.], [0.81,0.115,1.08]].map(|[k,f,s]: [f32; 3]| k*key+f*fill+s*sky);
    std::array::from_fn(|k| lit[k]*color[k])
}

/// A triangle that is not there everywhere.
struct Holes<'a> {
    /// The picture that says where, whether by its own alpha, and the places of the corners in it.
    shape: Option<(&'a Bgra, bool, [[f32; 2]; 3])>,
    /// Less than this is nothing. None: a share of the pixels, as many as there is alpha, is drawn.
    cut: Option<f32>,
    share: f32,
    /// One over the distance of each corner, if that counts.
    near: Option<Point>,
}

impl<'a> Holes<'a> {
    /// `part`: the places in the picture of these corners, from those of the whole triangle.
    fn of(mesh: &'a Mesh, i: usize, &[a,b,c]: &[Point; 3], part: impl Fn([[f32; 2]; 3]) -> [[f32; 2]; 3]) -> Option<Self> {
        let material = &mesh.materials[mesh.material.get(i).copied().unwrap_or(0) as usize];
        let read = |t: usize| mesh.textures[t].get()?.as_ref();
        let picture = material.texture.and_then(read);
        let (picture, cut, share) = match material.alpha {
            Alpha::None => return None,
            Alpha::Guess => (Some(picture.filter(|t| t.cutout)?), Some(0.5), 1.),
            Alpha::Cut(at) => (Some(picture.filter(|t| t.alpha)?), Some(at), 1.),
            // (never less than a quarter: a glass has to be seen)
            Alpha::Glass(share) => (picture.filter(|t| t.alpha), None, share.max(0.25)),
            Alpha::Picture(t) => (Some(read(t)?), Some(0.5), 1.),
        };
        let shape = picture.zip(mesh.uv.get(i)).map(|(t, &uv)| {
            let uv = part(uv);
            let pixels = ((b[0]-a[0])*(c[1]-a[1])-(b[1]-a[1])*(c[0]-a[0])).abs();
            (t.level(turned(&uv), pixels), t.alpha, uv)
        });
        Some(Self { shape, cut, share, near: None })
    }

    #[inline(always)]
    fn there(&self, x: usize, y: usize, a: f32, b: f32, c: f32) -> bool {
        let (a, b, c) = match self.near {
            Some(n) => { let (a, b, c) = (a*n[0], b*n[1], c*n[2]); let all = a+b+c; (a/all, b/all, c/all) }
            None => (a, b, c),
        };
        let alpha = self.share * self.shape.map_or(1., |(level, own, [p,q,r])| {
            let [u,v] = std::array::from_fn(|k| p[k]*a+q[k]*b+r[k]*c);
            texture::alpha(level,own,u,v)
        });
        const ORDER: [u8; 16] = [0,8,2,10, 12,4,14,6, 3,11,1,9, 15,7,13,5];
        alpha >= self.cut.unwrap_or_else(|| (ORDER[(y&3)*4+(x&3)] as f32+0.5)/16.)
    }
}

/// The area of a triangle in its picture, twice.
fn turned([[p,q],[r,s],[t,o]]: &[[f32; 2]; 3]) -> f32 { ((r-p)*(o-q)-(s-q)*(t-p)).abs() }

/// The bits of a float, put into an order that whole numbers have too.
#[inline(always)]
pub fn order(z: f32) -> u32 {
    let bits = z.to_bits();
    if bits>>31 == 1 { !bits } else { bits | 1<<31 }
}

/// The depth of a pixel that shows something.
#[inline(always)]
pub fn near(value: u64) -> f32 {
    let bits = (value>>32) as u32;
    f32::from_bits(if bits>>31 == 1 { bits & !(1<<31) } else { !bits })
}

/// Fills one triangle and says how many pixels it looked at.
#[inline(always)]
fn triangle(&[a,b,c]: &[Point; 3], id: u64, wire: Option<f32>, holes: Option<Holes>, w: usize, h: usize, seen: &[AtomicU64]) -> usize {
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
            if let Some(holes) = &holes && !holes.there(i, j, pa, pb, pc) { continue; }
            let value = (order(a[2]+pb*z+pc*q) as u64) << 32 | id;
            let pixel = &seen[row+i];
            if value > pixel.load(Relaxed) { pixel.fetch_max(value, Relaxed); }
        }
    }
    looked
}
