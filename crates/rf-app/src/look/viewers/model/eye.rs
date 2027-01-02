//! The view through a camera that stands in a scene (#2764), next to the one that the preview turns around the whole of it.
//!
//! What is near is larger here, and what lies across a triangle no longer changes evenly from pixel to pixel: only its share divided by
//! the distance does. So the depth buffer keeps one over the distance, which is larger the nearer it is, like the other view's depth.
use super::{mesh::{Mesh, Point, Triangle}, place::Vec3, raster::{self, Camera, Canvas, Quality, near}};

/// The camera, in the sizes that a model has here (`Mesh::framed`).
#[derive(Clone, Copy, PartialEq)]
pub struct Eye {
    /// To its right, up, and backwards.
    axes: [Point; 3],
    at: Point,
    /// How many widths of the picture a length of 1 has there: at the distance 1, or everywhere if nothing gets smaller with distance.
    lens: f32,
    /// How far the middle of the picture is from what lies straight ahead, in widths of it.
    shift: [f32; 2],
    parallel: bool,
    /// What is nearer than this is not seen.
    near: f32,
    /// Its height for a width of 1.
    tall: f32,
    /// How far ahead what it looks at is: it goes around that when the mouse turns it, and not around the middle of the whole scene.
    pivot: f32,
}

/// The same as a file says it: a place in the sizes of the scene, and its lens.
pub struct Lens {
    pub axes: [Vec3; 3],
    pub at: Vec3,
    pub lens: f64,
    pub shift: [f64; 2],
    pub parallel: bool,
    pub near: f64,
    pub tall: f64,
}

impl Eye {
    /// None if it makes no picture of the model. `centre` and `extent`: what the model was moved and divided by.
    pub fn of(lens: &Lens, centre: Point, extent: f32, mesh: &Mesh) -> Option<Self> {
        let (one, extent) = (|v: Vec3| { let long = v.iter().map(|v| v*v).sum::<f64>().sqrt(); v.map(|v| (v/long) as f32) }, extent as f64);
        let mut eye = Self {
            axes: lens.axes.map(one),
            at: std::array::from_fn(|k| ((lens.at[k]-centre[k] as f64)/extent) as f32),
            lens: (if lens.parallel { lens.lens*extent } else { lens.lens }) as f32,
            shift: lens.shift.map(|v| v as f32),
            parallel: lens.parallel,
            near: (lens.near/extent).max(1e-6) as f32,
            tall: lens.tall as f32,
            pivot: 1.,
        };
        let numbers = eye.axes.iter().flatten().chain(&eye.at).chain(&eye.shift).chain([&eye.lens,&eye.near,&eye.tall]);
        if !numbers.into_iter().all(|v| v.is_finite()) || eye.lens <= 0. || !(0.05..=20.).contains(&eye.tall) { return None; }
        // A small picture says whether there is anything to see, and how far away it is.
        let mut canvas = Canvas::default();
        let small = Quality { samples: 1, smooth: false, ..Quality::default() };
        let picture = raster::through(mesh, Some(&eye), Self::START, 96, 96, false, &small, &mut canvas).image;
        let (w, h) = (picture.width as usize, picture.height as usize);
        let seen = |middle: bool| {
            let inside = |v: usize, size: usize| !middle || v*3 >= size && v*3 < size*2;
            let mut far: Vec<f32> = canvas.pixels().iter().enumerate().filter(|(i,_)| inside(i%w,w) && inside(i/w,h))
                .map(|(_,p)| p.load(std::sync::atomic::Ordering::Relaxed)).filter(|&p| p != 0).map(near).collect();
            far.sort_by(f32::total_cmp);
            far.get(far.len()/2).copied()
        };
        let depth = seen(true).or_else(|| seen(false))?;
        eye.pivot = if eye.parallel { -depth } else { 1./depth };
        Some(eye)
    }

    /// Where the camera stands in the file.
    pub const START: Camera = Camera { yaw: 0., pitch: 0., zoom: 1., wire: false };

    /// The largest picture of its proportions in a window.
    pub fn size(&self, width: usize, height: usize) -> (usize, usize) {
        let w = (width.max(1) as f32).min(height.max(1) as f32/self.tall);
        ((w.round() as usize).max(1), ((w*self.tall).round() as usize).max(1))
    }
}

/// An [`Eye`] that was turned, and the pixels of its picture.
pub struct View {
    axes: [Point; 3],
    at: Point,
    /// From a place in the model to one in the picture that is still to be divided by the third number, the distance.
    rows: [Point; 3],
    zoom: [f32; 2],
    middle: [f32; 2],
    size: [f32; 2],
    pub parallel: bool,
    near: f32,
}

/// A corner of what is left of a triangle in front of the camera: where it is, and its shares of the three corners of the whole.
type Cut = (Point, Point);
type Corners = ([Cut; 8], usize);

/// What of a shape lies inside of a side. Each of the five adds one corner at most, which makes eight. Only a shape as thin as a line
/// along the side can go back and forth over it, because numbers are rounded: what no longer fits is left out, and nobody sees it.
fn cut_off((from, n): Corners, inside: impl Fn(Point) -> f32) -> Corners {
    let (mut to, mut m) = (from, 0);
    let mut keep = |c: Cut| if let Some(room) = to.get_mut(m) { *room = c; m += 1; };
    for k in 0..n {
        let (a, b) = (from[k], from[(k+1)%n]);
        let (i, j) = (inside(a.0), inside(b.0));
        if i >= 0. { keep(a); }
        if (i >= 0.) != (j >= 0.) {
            let t = i/(i-j);
            let mix = |a: Point, b: Point| std::array::from_fn(|k| a[k]+(b[k]-a[k])*t);
            keep((mix(a.0,b.0), mix(a.1,b.1)));
        }
    }
    (to, m)
}

impl View {
    /// `w`, `h`: of the depth buffer, which can have several pixels for one of the picture.
    pub fn new(eye: &Eye, cam: Camera, w: usize, h: usize) -> Self {
        let ((s,c),(t,d)) = (cam.yaw.sin_cos(), cam.pitch.sin_cos());
        // (the model turns the way it does in the other view, so the camera goes around it the other way)
        let [right, up, back] = eye.axes;
        let round = |[x,y,z]: Point| [x*c-z*s, y, z*c+x*s];
        // It goes around what is in the middle of the picture, which stays there.
        let aside = eye.shift.map(|s| s/eye.lens*if eye.parallel { 1. } else { eye.pivot });
        let to = |[right,up,back]: [Point; 3]| -> Point { std::array::from_fn(|k| right[k]*aside[0]+up[k]*aside[1]-back[k]*eye.pivot) };
        let ahead = to(eye.axes);
        let axes = [right, std::array::from_fn(|k| up[k]*d-back[k]*t), std::array::from_fn(|k| up[k]*t+back[k]*d)].map(round);
        let (w, h) = (w as f32, h as f32);
        let zoom = [eye.lens*cam.zoom*w, eye.lens*cam.zoom*h/eye.tall];
        let middle = [w*(0.5-eye.shift[0]*cam.zoom), h*(0.5+eye.shift[1]*cam.zoom/eye.tall)];
        let turned = to(axes);
        // Around something in a room it soon goes through a wall. So what comes close is cut away, more of it the further it has turned:
        // up to half of the way to what it looks at.
        let angle = (0..3).map(|k| eye.axes[2][k]*axes[2][k]).sum::<f32>().clamp(-1.,1.).acos();
        let open = eye.pivot*0.5*(angle*2.).min(1.);
        let [right, up, back]: [Point; 3] = axes;
        Self {
            rows: [std::array::from_fn(|k| right[k]*zoom[0]-back[k]*middle[0]), std::array::from_fn(|k| -up[k]*zoom[1]-back[k]*middle[1]), back.map(|v| -v)],
            at: if cam.yaw == 0. && cam.pitch == 0. { eye.at } else { std::array::from_fn(|k| eye.at[k]+ahead[k]-turned[k]) },
            axes, zoom, middle, size: [w,h], parallel: eye.parallel, near: eye.near.max(open),
        }
    }

    /// Pixels for a length of 1 at the distance 1.
    pub fn scale(&self) -> f32 { self.zoom[0] }

    pub fn direction(&self, n: Point) -> Point { self.axes.map(|a| a[0]*n[0]+a[1]*n[1]+a[2]*n[2]) }

    /// To the right, up, and how far ahead.
    fn point(&self, p: Point) -> Point {
        let [x,y,z] = self.direction(std::array::from_fn(|k| p[k]-self.at[k]));
        [x,y,-z]
    }

    /// Its place in the picture before it is divided by the last number.
    fn place(&self, [x,y,far]: Point) -> Point {
        let w = if self.parallel { 1. } else { far };
        [x*self.zoom[0]+self.middle[0]*w, self.middle[1]*w-y*self.zoom[1], w]
    }

    /// The pixel, and what the depth buffer keeps.
    fn pixel(&self, p: Point) -> Point {
        let [x,y,w] = self.place(p);
        [x/w, y/w, if self.parallel { -p[2] } else { 1./w }]
    }

    /// What of a triangle is in front of the camera, in pixels, with the shares that each corner has of the three.
    pub fn pieces(&self, t: &Triangle, mut each: impl FnMut(&Triangle, &Triangle)) {
        const WHOLE: Triangle = [[1.,0.,0.],[0.,1.,0.],[0.,0.,1.]];
        if !self.parallel {
            // Nearly all of them are in front of the camera, and most of a large scene is beside its picture.
            let q = t.map(|p| {
                let p: Point = std::array::from_fn(|k| p[k]-self.at[k]);
                self.rows.map(|r| r[0]*p[0]+r[1]*p[1]+r[2]*p[2])
            });
            if q.iter().all(|q| q[2] >= self.near) {
                for k in 0..2 { if q.iter().all(|q| q[k] < 0.) || q.iter().all(|q| q[k] > self.size[k]*q[2]) { return; } }
                let q = q.map(|[x,y,far]| { let near = 1./far; [x*near,y*near,near] });
                // (one that goes far out of the picture would lose the exact numbers that its pixels need)
                if q.iter().all(|q| (0..2).all(|k| q[k].abs() < self.size[k]*8.)) { each(&q, &WHOLE); return; }
            }
        }
        let p = t.map(|p| self.point(p));
        // (one with a broken corner is NaN, which is not in front)
        let ahead = p.iter().filter(|p| p[2] >= self.near).count();
        if ahead == 0 || !p.iter().flatten().all(|v| v.is_finite()) { return; }
        if ahead == 3 && self.parallel { each(&p.map(|p| self.pixel(p)), &WHOLE); return; }
        let mut cut: Corners = ([([0.; 3],[0.; 3]); 8], 3);
        for k in 0..3 { cut.0[k] = (p[k], WHOLE[k]); }
        // How far inside of a side a point is: in front of the camera, then right of the left edge, and so on.
        for side in 0..if self.parallel { 1 } else { 5 } {
            cut = cut_off(cut, |p| {
                let [x,y,w] = self.place(p);
                match side { 0 => p[2]-self.near, 1 => x, 2 => self.size[0]*w-x, 3 => y, _ => self.size[1]*w-y }
            });
            if cut.1 < 3 { return; }
        }
        let corner = |k: usize| { let mut p = cut.0[k].0; p[2] = p[2].max(self.near); self.pixel(p) };
        for k in 1..cut.1-1 { each(&[corner(0),corner(k),corner(k+1)], &[cut.0[0].1,cut.0[k].1,cut.0[k+1].1]); }
    }

    /// How to find the shares of the three corners in any pixel of a triangle, divided by the distance there, and the area that it
    /// would have (twice) if all of it were at the distance 1. Then where it faces: always to the camera.
    pub fn face(&self, t: &Triangle) -> ([Point; 3], f32, Point) {
        let p = t.map(|p| self.point(p));
        let [a,b,c] = p.map(|p| self.place(p).map(f64::from));
        let cross = |u: Vec3, v: Vec3| [u[1]*v[2]-u[2]*v[1], u[2]*v[0]-u[0]*v[2], u[0]*v[1]-u[1]*v[0]];
        let rows = [cross(b,c), cross(c,a), cross(a,b)];
        let area = a[0]*rows[0][0]+a[1]*rows[0][1]+a[2]*rows[0][2];
        let [a,b,c] = p.map(|[x,y,far]| [x,y,-far].map(f64::from));
        let own = cross(std::array::from_fn(|k| b[k]-a[k]), std::array::from_fn(|k| c[k]-a[k]));
        let away = if self.parallel { -own[2] } else { own[0]*a[0]+own[1]*a[1]+own[2]*a[2] };
        let long = own.iter().map(|v| v*v).sum::<f64>().sqrt().copysign(-away);
        (rows.map(|r| r.map(|v| (v/area) as f32)), area.abs() as f32, own.map(|v| (v/long) as f32))
    }
}

#[cfg(test)]
mod tests {
    use super::{*, super::{mesh::{Alpha, Material}, texture::Source}};
    use std::sync::atomic::Ordering::Relaxed;

    fn eye(parallel: bool) -> Eye {
        let (s, c) = 0.4f32.sin_cos();
        Eye { axes: [[c,0.,-s],[0.,1.,0.],[s,0.,c]], at: [0.3,0.1,0.8], lens: 1.1, shift: [0.05,-0.1], parallel, near: 0.05, tall: 0.75, pivot: 0.7 }
    }

    /// Triangles all around the camera and through it, the same ones each time.
    fn around() -> Mesh {
        let mut n = 7u32;
        let mut next = move || { n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (n>>8) as f32/(1<<24) as f32*4.-2. };
        let mut mesh = Mesh { reach: [1.; 2], materials: vec![Material::default()], ..Mesh::default() };
        for _ in 0..60 { mesh.triangles.push(std::array::from_fn(|_| std::array::from_fn(|_| next()))); }
        mesh.triangles.push([[f32::NAN; 3]; 3]);
        mesh
    }

    /// The nearest triangle in the middle of a pixel, found by following the ray: its number, and the shares of its corners.
    fn follow(mesh: &Mesh, eye: &Eye, x: f32, y: f32, w: f32) -> (u32, [f64; 3], f64) {
        let ([right,up,back], h) = (eye.axes, w*eye.tall);
        let (a, b) = ((x-w/2.)/w+eye.shift[0], (h/2.-y)/w+eye.shift[1]);
        let (a, b) = ((a/eye.lens) as f64, (b/eye.lens) as f64);
        let at = |k: usize| eye.at[k] as f64;
        let (from, to): (Vec3, Vec3) = if eye.parallel { (std::array::from_fn(|k| at(k)+right[k] as f64*a+up[k] as f64*b), back.map(|v| -v as f64)) }
            else { (std::array::from_fn(at), std::array::from_fn(|k| right[k] as f64*a+up[k] as f64*b-back[k] as f64)) };
        let cross = |u: Vec3, v: Vec3| [u[1]*v[2]-u[2]*v[1], u[2]*v[0]-u[0]*v[2], u[0]*v[1]-u[1]*v[0]];
        let dot = |u: Vec3, v: Vec3| u[0]*v[0]+u[1]*v[1]+u[2]*v[2];
        let mut best = (0, [0.; 3], f64::INFINITY);
        for (i, t) in mesh.triangles.iter().enumerate() {
            let [p,q,r] = t.map(|p| std::array::from_fn::<f64,3,_>(|k| p[k] as f64-from[k]));
            let shares = [dot(to,cross(q,r)), dot(to,cross(r,p)), dot(to,cross(p,q))];
            let all: f64 = shares.iter().sum();
            let shares = shares.map(|s| s/all);
            let far = shares[0]*dot(p,to)+shares[1]*dot(q,to)+shares[2]*dot(r,to);
            let far = far/dot(to,to);
            if shares.iter().all(|&s| s >= 0.) && far >= eye.near as f64 && far < best.2 { best = (i as u32+1, shares, far); }
        }
        best
    }

    #[test]
    fn eye_finds_the_same_as_following_each_ray() {
        for parallel in [false,true] {
            let (mesh, eye, quality) = (around(), eye(parallel), Quality { samples: 1, smooth: false, ..Quality::default() });
            let mut canvas = Canvas::default();
            let picture = raster::through(&mesh, Some(&eye), Eye::START, 400, 300, true, &quality, &mut canvas).image;
            assert_eq!((picture.width,picture.height), (400,300));
            let mut other = 0;
            for (i, p) in canvas.pixels().iter().enumerate() {
                let (id, _, far) = follow(&mesh, &eye, (i%400) as f32+0.5, (i/400) as f32+0.5, 400.);
                let p = p.load(Relaxed);
                if p as u32 != id { other += 1; continue; }
                if id == 0 { continue; }
                let depth = if parallel { -near(p) } else { 1./near(p) } as f64;
                assert!((depth/far-1.).abs() < 1e-3, "{depth} {far}");
            }
            // (at the edges a pixel can belong to either side)
            assert!(other < 400*300/400, "{other}");
        }
    }

    #[test]
    fn eye_shows_a_picture_where_it_lies() {
        // From left to right black to white: the brightness of a pixel says which place of the picture it shows.
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_fn(256,4,|x,_| image::Rgb([x as u8; 3])).write_to(&mut png,image::ImageFormat::Png).unwrap();
        let mut mesh = Mesh { triangles: vec![[[-3.,-0.3,1.],[3.,-0.3,1.],[3.,-0.3,-9.]],[[-3.,-0.3,1.],[3.,-0.3,-9.],[-3.,-0.3,-9.]]], uv: vec![[[0.1,0.],[0.1,0.],[0.9,0.]],[[0.1,0.],[0.9,0.],[0.9,0.]]], reach: [1.; 2], ..Mesh::default() };
        let texture = mesh.picture(Source::bytes(png.into_inner()));
        mesh.materials.push(Material { color: [1.; 3], texture, alpha: Alpha::None });
        let quality = Quality { samples: 1, smooth: false, ..Quality::default() };
        mesh.finish(&quality);
        let eye = eye(false);
        let picture = raster::through(&mesh, Some(&eye), Eye::START, 400, 300, true, &quality, &mut Canvas::default()).image;
        // (all of it is lit the same way, so one pixel gives the light of the others)
        let linear = |b: u8| { let v = b as f64/255.; if v <= 0.04045 { v/12.92 } else { ((v+0.055)/1.055).powf(2.4) } };
        let (mut light, mut seen) = (None, 0);
        for y in (125..200).step_by(5) { for x in (3..400).step_by(31) {
            let (id, shares, _) = follow(&mesh, &eye, x as f32+0.5, y as f32+0.5, 400.);
            if id == 0 { continue; }
            let uv = mesh.uv[id as usize-1];
            let u: f64 = (0..3).map(|k| shares[k]*uv[k][0] as f64).sum();
            if u < 0.25 { continue; }
            let there = linear(picture.data[(y*400+x)*4+1])/linear((u*256.-0.5) as u8);
            assert!((there / *light.get_or_insert(there)-1.).abs() < 0.06, "{x} {y} {there} {light:?}");
            seen += 1;
        } }
        assert!(seen > 20, "{seen}");
    }

    #[test]
    fn eye_turns_around_what_it_looks_at() {
        for eye in [eye(true),eye(false)] {
            let far = if eye.parallel { 1. } else { eye.pivot }/eye.lens;
            let middle: Point = std::array::from_fn(|k| eye.at[k]+(eye.axes[0][k]*eye.shift[0]+eye.axes[1][k]*eye.shift[1])*far-eye.axes[2][k]*eye.pivot);
            for cam in [Eye::START, Camera { yaw: 1., ..Eye::START }, Camera { yaw: -0.4, pitch: 2., zoom: 3., wire: false }] {
                let view = View::new(&eye, cam, 400, 300);
                let [x,y,_] = view.pixel(view.point(middle));
                assert!((x-200.).abs() < 0.05 && (y-150.).abs() < 0.05, "{x} {y}");
            }
            // A mouse that has only just moved has turned it only a little.
            let (view, moved) = (View::new(&eye, Eye::START, 400, 300), View::new(&eye, Camera { yaw: 0.012, pitch: 0.012, ..Eye::START }, 400, 300));
            for p in [[0.,0.,0.],[-0.2,0.3,-0.1],[0.1,-0.1,-0.4]] {
                let (a, b) = (view.pixel(view.point(p)), moved.pixel(moved.point(p)));
                assert!((a[0]-b[0]).abs() < 12. && (a[1]-b[1]).abs() < 12., "{a:?} {b:?}");
            }
        }
        let eye = eye(false);
        // A wall that it goes through is cut away, slowly, and nothing is in the view that the file has.
        let near = |yaw: f32| View::new(&eye, Camera { yaw, ..Eye::START }, 400, 300).near;
        assert!(near(0.) == eye.near && near(0.06) < eye.pivot*0.1 && (near(2.)-eye.pivot*0.5).abs() < 1e-6);
        // What is nearer than that point goes to the right when it is turned to the right, as in the other view.
        let nearer: Point = std::array::from_fn(|k| eye.at[k]-eye.axes[2][k]*eye.pivot*0.5);
        let x = |yaw: f32| { let v = View::new(&eye, Camera { yaw, ..Eye::START }, 400, 300); v.pixel(v.point(nearer))[0] };
        assert!(x(0.1) > x(0.)+1.);
    }

    #[test]
    fn eye_cuts_the_thinnest_triangles() {
        // Along the edges of the picture, and as small as a point where two of them meet the plane in front of the camera: there it is
        // only rounding that says on which side of the three a corner is.
        let mut n = 11u32;
        let mut next = move || { n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (n>>8) as f32/(1<<24) as f32-0.5 };
        for parallel in [false,true] {
            let eye = eye(parallel);
            let view = View::new(&eye, Eye::START, 400, 300);
            let mut most = 0;
            for i in 0..100_000 {
                let corner = [[-0.5,0.5][i%2], [-0.5,0.5][i/2%2]*eye.tall];
                let (long, fine) = (i/4%3, [1e-8,3e-8,1e-7,3e-7][i/12%4]);
                let t: Triangle = std::array::from_fn(|_| {
                    let far = if long == 2 { eye.near+next()*fine } else { next()*4.+1. };
                    let at: [f32; 2] = std::array::from_fn(|k| {
                        let edge = if long == k { next()*6. } else { corner[k] };
                        (edge+eye.shift[k])/eye.lens*if parallel { 1. } else { far }+next()*fine
                    });
                    std::array::from_fn(|k| eye.at[k]+eye.axes[0][k]*at[0]+eye.axes[1][k]*at[1]-eye.axes[2][k]*far)
                });
                let mut pieces = 0;
                view.pieces(&t, |q, s| {
                    pieces += 1;
                    assert!(q.iter().chain(s).flatten().all(|v| v.is_finite()), "{t:?} {q:?} {s:?}");
                });
                most = most.max(pieces);
            }
            assert!((1..=6).contains(&most), "{most}");
        }
        // Six corners that lie on both sides in turn would make nine.
        let mut six: Corners = ([([0.; 3],[0.; 3]); 8], 6);
        for k in 0..6 { six.0[k].0 = [k as f32, if k%2 == 0 { 1e-7 } else { -1e-7 }, 0.]; }
        assert_eq!(cut_off(six, |p| p[1]).1, 8);
    }

    #[test]
    fn eye_needs_something_to_see() {
        let wall = |z: f32| Mesh { triangles: vec![[[-1.,-1.,z],[1.,-1.,z],[0.,1.,z]]], reach: [1.; 2], materials: vec![Material::default()], ..Mesh::default() };
        let lens = |lens: f64| Lens { axes: [[2.,0.,0.],[0.,2.,0.],[0.,0.,2.]], at: [10.,0.,8.], lens, shift: [0.; 2], parallel: false, near: 0.1, tall: 0.5 };
        let eye = |lens: &Lens, z: f32| Eye::of(lens, [10.,0.,4.], 2., &wall(z));
        // (moved and made half as large with the model)
        assert!((eye(&lens(1.5), 0.).unwrap().pivot-2.).abs() < 1e-3);
        assert!(eye(&lens(1.5), 3.).is_none() && eye(&lens(0.), 0.).is_none() && eye(&lens(f64::NAN), 0.).is_none());
        assert_eq!(eye(&lens(1.5), 0.).unwrap().size(800,800), (800,400));
        assert_eq!(eye(&lens(1.5), 0.).unwrap().size(800,100), (200,100));
    }
}
