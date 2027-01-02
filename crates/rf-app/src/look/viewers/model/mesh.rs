use anyhow::{Result, ensure, bail, Context};
use std::{borrow::Cow, collections::HashMap, path::Path, sync::{Arc, OnceLock, atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed}}};
use super::{fbx, gltf, raster::{Camera, Quality}, folder::Folder, room::Room, texture::{Source, Texture}};

pub type Point = [f32; 3];
pub type Triangle = [Point; 3];
/// 36 bytes each: 216 MB of memory at most.
pub const MAX: usize = 6_000_000;
/// The most parts read. (A CAD export with 2,500 parts and 290 materials is an ordinary file.)
pub const PARTS: usize = 200_000;

/// The reason the window gives, where other errors only say that nothing could be read.
#[derive(Debug)]
pub struct TooLarge;
impl std::fmt::Display for TooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("too large") }
}
impl std::error::Error for TooLarge {}

/// The most pictures of one model. All of them share the memory of a few large ones: with more, each would be a stamp.
const PICTURES: usize = 4096;

/// What a file says about one corner of a face, besides where it is.
#[derive(Clone, Copy, Default)]
pub struct Corner {
    /// Where the surface faces there, of any length. Zero: the file does not say.
    pub normal: Point,
    pub uv: [f32; 2],
}

#[derive(Clone)]
pub struct Material {
    /// Linear light.
    pub color: [f32; 3],
    /// Which of the mesh's textures.
    pub texture: Option<usize>,
    pub alpha: Alpha,
}

/// What of a surface is not there.
#[derive(Clone, Copy, PartialEq)]
pub enum Alpha {
    None,
    /// Unless the picture is plainly a cut-out: these files do not say what its alpha is.
    Guess,
    /// Nothing where the picture's alpha is below this.
    Cut(f32),
    /// Glass: a share of the surface, times the picture's alpha.
    Glass(f32),
    /// The shape comes from a picture of its own.
    Picture(usize),
}

/// While its picture is not there (yet).
pub const PLAIN: [f32; 3] = [0.42,0.43,0.45];

impl Default for Material {
    /// A calm light grey, for what has no material.
    fn default() -> Self { Self { color: PLAIN, texture: None, alpha: Alpha::None } }
}

/// A direction in 32 bits: ten for each axis, and the last bit says that there is one.
pub fn pack([x,y,z]: Point) -> u32 {
    let long = (x*x+y*y+z*z).sqrt();
    if !(long > 0. && long.is_finite()) { return 0; }
    let part = |v: f32| ((v/long+1.)*511.5+0.5) as u32 & 1023;
    1<<31 | part(x)<<20 | part(y)<<10 | part(z)
}

pub fn unpack(n: u32) -> Point { [n>>20, n>>10, n].map(|v| (v&1023) as f32/511.5-1.) }

/// Which part of a file some triangles are, by the places in the file (or the numbers) of the shape and of the part that shows it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shown { pub shape: usize, pub part: usize, /** The first of its triangles. */ pub first: usize }

#[derive(Default)]
pub struct Mesh {
    pub triangles: Vec<Triangle>,
    /// These are as long as `triangles`, or shorter if the last ones have none.
    pub normals: Vec<[u32; 3]>,
    /// Worked out after the model is shown, if the file has none.
    pub smooth: OnceLock<Vec<[u32; 3]>>,
    pub uv: Vec<[[f32; 2]; 3]>,
    pub material: Vec<u16>,
    /// The first one is for the triangles without a material.
    pub materials: Vec<Material>,
    /// The pictures of the materials; they are read after the model is shown.
    pub sources: Vec<Source>,
    pub textures: Vec<Arc<OnceLock<Option<Texture>>>>,
    /// Only for a file in which something moves: whose the triangles are.
    pub shown: Option<Vec<Shown>>,
    /// What everything was moved and then divided by, for a model that begins to move from there.
    pub whole: (Point, f32),
    /// How far the model comes from the middle of the picture while it turns once around, to the side and up or down.
    pub reach: [f32; 2],
    /// Set when the preview was closed.
    pub closed: Arc<AtomicBool>,
    /// The memory that reading the rest of the file may take.
    pub room: Room,
    /// The most triangles that are taken.
    pub most: usize,
}

impl Mesh {
    pub fn face(&mut self, points: &[Point], ids: &[usize]) -> Result<()> {
        ensure!(!self.closed.load(Relaxed), "closed");
        ensure!(self.triangles.len() + ids.len().saturating_sub(2) <= self.most, TooLarge);
        for edge in ids.get(1..).unwrap_or_default().windows(2) {
            let point = |i| points.get(i).copied().context("index");
            self.triangles.push([point(ids[0])?, point(edge[0])?, point(edge[1])?]);
        }
        Ok(())
    }

    /// The same with normals, places in the texture and a material.
    pub fn dressed(&mut self, points: &[Point], ids: &[usize], corners: &[Corner], material: u16) -> Result<()> {
        let first = self.triangles.len();
        self.face(points, ids)?;
        let last = self.triangles.len();
        if corners.len() == ids.len() {
            if corners.iter().any(|c| c.normal != [0.; 3]) {
                self.normals.resize(first, [0; 3]);
                for k in 1..=last-first { self.normals.push([0,k,k+1].map(|k| pack(corners[k].normal))); }
            }
            if corners.iter().any(|c| c.uv != [0.; 2]) {
                self.uv.resize(first, [[0.; 2]; 3]);
                for k in 1..=last-first { self.uv.push([0,k,k+1].map(|k| corners[k].uv)); }
            }
        }
        if material > 0 {
            self.material.resize(first, 0);
            self.material.resize(last, material);
        }
        Ok(())
    }

    /// The number of a picture, or none if the model has too many.
    pub fn picture(&mut self, source: Source) -> Option<usize> {
        if let Some(i) = self.sources.iter().position(|s| *s == source) { return Some(i); }
        if self.sources.len() == PICTURES { return None; }
        self.sources.push(source);
        self.textures.push(Arc::default());
        Some(self.sources.len()-1)
    }

    /// What can wait until the model is on the screen. True if it looks different now.
    pub fn finish(&self, quality: &Quality) -> bool {
        let smooth = self.rounded(quality).is_some();
        self.load_textures(quality.texture);
        smooth || !self.sources.is_empty()
    }

    /// Where the surface faces if the file does not say it, worked out once.
    pub fn rounded(&self, quality: &Quality) -> Option<&[[u32; 3]]> {
        if !self.normals.is_empty() || !quality.smooth { return None; }
        Some(&self.smooth.get_or_init(|| super::smooth::normals(&self.triangles, &self.closed))[..]).filter(|n| !n.is_empty())
    }

    /// Reads the pictures, none with a side longer than `side`; many of them share the memory that a dozen large ones take.
    fn load_textures(&self, side: u32) {
        const BYTES: usize = 256 << 20;
        let share = BYTES/self.sources.len().max(1);
        let side = side.min(((share*3/16) as f64).sqrt() as u32).max(64);
        let next = AtomicUsize::new(0);
        let work = || loop {
            let i = next.fetch_add(1, Relaxed);
            let Some(source) = self.sources.get(i).filter(|_| !self.closed.load(Relaxed)) else { break };
            self.textures[i].get_or_init(|| Texture::load(source, side, &self.closed));
        };
        std::thread::scope(|s| { for _ in 1..self.sources.len().min(4) { s.spawn(work); } work(); });
    }

    /// The picture on a triangle, once it is read.
    pub fn texture_of(&self, i: usize) -> Option<&Texture> {
        let material = self.materials.get(self.material.get(i).copied().unwrap_or(0) as usize)?;
        self.textures[material.texture?].get()?.as_ref()
    }

    /// The memory it takes, its pictures included.
    pub fn bytes(&self) -> usize {
        let smooth = self.smooth.get().map_or(0, Vec::len);
        self.triangles.len()*36 + (self.normals.len()+smooth)*12 + self.uv.len()*24 + self.textures.iter().filter_map(|t| t.get()?.as_ref()).map(Texture::bytes).sum::<usize>()
    }

    /// The number of a new material. (Past 65,535 of them the rest look as if they had none.)
    pub fn add(&mut self, m: Material) -> u16 {
        if self.materials.len() > u16::MAX as usize { return 0; }
        self.materials.push(m);
        (self.materials.len()-1) as u16
    }

    /// `most`: triangles, [`MAX`] at most.
    pub fn read(path: &Path, ext: &str, bytes: &[u8], closed: Arc<AtomicBool>, most: usize) -> Result<Self> {
        let mut mesh = Self { closed, most, materials: vec![Material::default()], ..Self::default() };
        match ext {
            "abc" => super::ogawa::read(bytes,&mut mesh)?,
            "ply" => super::ply::read(bytes,&mut mesh)?,
            "obj" => mesh.obj(path, bytes)?,
            "stl" => {
                mesh.stl(bytes)?;
                // The format does not say which way is up; for the printers and CAD programs that write it, it is z.
                for p in mesh.triangles.iter_mut().flatten() { *p = [p[0], p[2], -p[1]]; }
            }
            "gltf" | "glb" => gltf::read(path, bytes, &mut mesh)?,
            "fbx" => fbx::read(path, bytes, &mut mesh)?,
            "usd" | "usda" => mesh.usda(std::str::from_utf8(bytes)?)?,
            _ => bail!("format"),
        }
        mesh.framed()
    }

    /// Brought to the size of 1 around what is looked at.
    pub(super) fn framed(mut self) -> Result<Self> {
        self.whole = self.frame()?;
        Ok(self)
    }

    /// The same, and it says what everything was moved and then divided by.
    pub(super) fn frame(&mut self) -> Result<(Point, f32)> {
        let mesh = self;
        // a broken corner costs its triangle, not the whole model
        for t in &mut mesh.triangles { if !t.iter().flatten().all(|v| v.abs() < 1e25) { *t = [[f32::NAN; 3]; 3]; } }
        let (centre, extent, looked_at) = frame(&mesh.triangles).context("size")?;
        let tilt = Camera::default().pitch.sin_cos();
        for t in &mut mesh.triangles {
            let counts = looked_at(t);
            for p in t {
                for k in 0..3 { p[k] = (p[k] - centre[k]) / extent; }
                if counts { Self::reached(&mut mesh.reach, tilt, *p); }
            }
        }
        Ok((centre, extent))
    }

    /// Counts a point of the model in [`Self::reach`]. `up`, `side`: the sine and cosine of how far the first view looks down.
    pub(super) fn reached(reach: &mut [f32; 2], (up, side): (f32, f32), p: Point) {
        let round = p[0].hypot(p[2]);
        *reach = [reach[0].max(round), reach[1].max(p[1].abs()*side + round*up)];
    }

    /// Triangles that are made here and not read, each with where it faces at its corners.
    pub fn of(triangles: Vec<Triangle>, normals: Vec<[Point; 3]>, closed: Arc<AtomicBool>, most: usize) -> Result<Self> {
        let normals = normals.into_iter().map(|n| n.map(pack)).collect();
        Self { triangles, normals, closed, most, materials: vec![Material::default()], ..Self::default() }.framed()
    }

    fn obj(&mut self, path: &Path, text: &[u8]) -> Result<()> {
        let (mut pts, mut uvs, mut normals) = (Vec::new(), Vec::new(), Vec::new());
        let (mut materials, mut material) = (HashMap::new(), 0);
        let (mut ids, mut corners) = (Vec::new(), Vec::new());
        let mut libraries: Vec<String> = Vec::new();
        for line in text.split(|&b| b == b'\n') {
            ensure!(!self.closed.load(Relaxed), "closed");
            // (names come in any encoding; line by line the text is not in the memory a second time)
            let line = if line.len() < 1<<20 { String::from_utf8_lossy(line) } else { Cow::Borrowed(std::str::from_utf8(line)?) };
            let mut words = line.split('#').next().unwrap_or_default().split_whitespace();
            match words.next() {
                // (each takes three times its size at most, while its list grows)
                Some("v") => {
                    ensure!(pts.len() < MAX*3, TooLarge);
                    self.room.take(36)?;
                    pts.push(point(&mut words)?);
                }
                Some("vn") if normals.len() < MAX*3 && self.room.take(36).is_ok() => normals.push(point(&mut words).unwrap_or_default()),
                Some("vt") if uvs.len() < MAX*3 && self.room.take(24).is_ok() => {
                    let mut next = || words.next().and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.);
                    // (counted from the bottom of the picture)
                    uvs.push([next(), 1.-next()]);
                }
                Some("f") => {
                    ids.clear();
                    corners.clear();
                    for token in words {
                        ensure!(ids.len() < MAX);
                        let mut parts = token.split('/');
                        let i: i64 = parts.next().context("vertex")?.parse()?;
                        ensure!(i != 0);
                        // from the start, or back from the latest one
                        let at = |i: i64, n: usize| if i < 0 { (n as i64+i) as usize } else { i as usize - 1 };
                        ids.push(at(i, pts.len()));
                        let mut other = |n: usize| parts.next().and_then(|v| v.parse::<i64>().ok()).filter(|&i| i != 0).map(|i| at(i,n));
                        corners.push(Corner {
                            uv: other(uvs.len()).and_then(|i| uvs.get(i)).copied().unwrap_or_default(),
                            normal: other(normals.len()).and_then(|i| normals.get(i)).copied().unwrap_or_default(),
                        });
                    }
                    self.dressed(&pts, &ids, &corners, material)?;
                }
                Some("mtllib") => {
                    let name = line.trim_start()[6..].trim();
                    if libraries.len() < 16 && !libraries.iter().any(|l| l == name) {
                        libraries.push(name.to_string());
                        self.mtl(path, name, &mut materials);
                    }
                }
                Some("usemtl") => material = materials.get(line.trim_start()[6..].trim()).copied().unwrap_or(0),
                _ => {}
            }
        }
        Ok(())
    }

    /// The materials of an OBJ stand in a file of their own next to it. Without it the model has none.
    fn mtl(&mut self, path: &Path, name: &str, materials: &mut HashMap<String, u16>) {
        let folder = Folder::of(path);
        let Some(file) = folder.find(name).filter(|f| f.metadata().is_ok_and(|m| m.len() < 16<<20)) else { return };
        let Ok(text) = std::fs::read(file) else { return };
        let mut now = 0;
        for line in String::from_utf8_lossy(&text).lines() {
            if self.closed.load(Relaxed) { return; }
            let line = line.trim();
            let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line,""));
            if word == "newmtl" {
                // (past the last number a material can have, or with names that are far too long, the rest are as if they were not there)
                if self.materials.len() > u16::MAX as usize || self.room.take(rest.len()+100).is_err() { return; }
                now = self.add(Material::default());
                materials.insert(rest.trim().to_string(), now);
            }
            if now == 0 { continue; }
            // options may stand before the name of a picture: `-s 1 1 1 wood.png`
            let name = if rest.trim_start().starts_with('-') { rest.split_whitespace().last().unwrap_or("") } else { rest };
            match word {
                "Kd" => if let Ok(c) = point(&mut rest.split_whitespace()) { if self.materials[now as usize].texture.is_none() { self.materials[now as usize].color = c; } },
                "d" => if let Some(d) = rest.split_whitespace().last().and_then(|d| d.parse::<f32>().ok()).filter(|&d| d < 0.99) {
                    // (a picture of the shape says more)
                    let alpha = &mut self.materials[now as usize].alpha;
                    if !matches!(alpha,Alpha::Picture(_)) { *alpha = Alpha::Glass(d); }
                },
                "map_d" => if let Some(picture) = folder.find(name).and_then(|file| self.picture(Source::File(file))) {
                    self.materials[now as usize].alpha = Alpha::Picture(picture);
                },
                "map_Kd" => {
                    if let Some(texture) = folder.find(name).and_then(|file| self.picture(Source::File(file))) {
                        self.materials[now as usize] = Material { color: [1.; 3], texture: Some(texture), alpha: match self.materials[now as usize].alpha { Alpha::None => Alpha::Guess, a => a } };
                    }
                }
                _ => {}
            }
        }
    }

    fn stl(&mut self, data: &[u8]) -> Result<()> {
        if data.len() >= 84 && u32_at(data,80)? as usize * 50 + 84 == data.len() {
            ensure!((data.len()-84)/50 <= self.most, TooLarge);
            for facet in data[84..].chunks_exact(50) {
                self.triangles.push([xyz(facet,12)?, xyz(facet,24)?, xyz(facet,36)?]);
            }
        } else {
            let mut tri = Vec::new();
            for line in std::str::from_utf8(data)?.lines() {
                let mut words = line.split_whitespace();
                if words.next() == Some("vertex") {
                    tri.push(point(&mut words)?);
                    if tri.len() == 3 {
                        self.face(&tri, &[0,1,2])?;
                        tri.clear();
                    }
                }
            }
        }
        Ok(())
    }

    fn usda(&mut self, text: &str) -> Result<()> {
        // Local mesh geometry only. Never resolve references or execute layer plugins.
        // (the layer says at its start which axis points up)
        let start = text.split("def ").next().unwrap_or_default();
        let z_up = start.split_once("upAxis").and_then(|(_, v)| v.split('"').nth(1)) == Some("Z");
        let room = self.room;
        for part in text.split("def Mesh").skip(1) {
            // (the lists of the mesh before are gone)
            self.room = room;
            let list = |key: &str| -> Result<_> {
                let (_, rhs) = part.split_once(key).context("attribute")?;
                let (_, rhs) = rhs.split_once('[').context("array")?;
                let (body, _) = rhs.split_once(']').context("end")?;
                Ok(body.split([',','(',')',' ','\r','\n','\t']).filter(|v| !v.is_empty()))
            };
            // (each value takes three times its size at most, while its list grows)
            let (mut pts, mut ids) = (Vec::new(), Vec::new());
            let mut values = list("point3f[] points")?;
            while let (Some(x), Some(y), Some(z)) = (values.next(), values.next(), values.next()) {
                ensure!(!self.closed.load(Relaxed), "closed");
                ensure!(pts.len() < MAX, TooLarge);
                self.room.take(36)?;
                let [x,y,z]: Point = [x.parse()?, y.parse()?, z.parse()?];
                pts.push(if z_up { [x,z,-y] } else { [x,y,z] });
            }
            for id in list("faceVertexIndices")? {
                ensure!(!self.closed.load(Relaxed), "closed");
                ensure!(ids.len() < MAX*3, TooLarge);
                self.room.take(24)?;
                ids.push(id.parse::<usize>()?);
            }
            let mut start: usize = 0;
            for n in list("faceVertexCounts")? {
                let end = start.checked_add(n.parse()?).context("offset")?;
                self.face(&pts, ids.get(start..end).context("polygon")?)?;
                start = end;
            }
        }
        Ok(())
    }
}

fn bounds(points: impl Iterator<Item=Point>) -> (Point, Point) {
    points.fold(([f32::MAX; 3], [f32::MIN; 3]), |(lo, hi), p| {
        (std::array::from_fn(|k| lo[k].min(p[k])), std::array::from_fn(|k| hi[k].max(p[k])))
    })
}

/// The middle and the size of what the picture shows at first, and whether a triangle was looked at.
fn frame(triangles: &[Triangle]) -> Option<(Point, f32, impl Fn(&Triangle) -> bool + use<>)> {
    let (lo, hi, looked_at) = looked_at(triangles)?;
    let extent = (0..3).map(|k| hi[k]-lo[k]).fold(0f32, f32::max);
    Some((std::array::from_fn(|k| lo[k]/2.+hi[k]/2.), extent, looked_at))
}

/// The two corners of what the picture shows at first. A few triangles far away from everything else (a part left at the
/// origin, one broken point) are still drawn, but they do not turn the model into a dot.
/// The last value says of a triangle whether it was looked at.
pub(super) fn looked_at(triangles: &[Triangle]) -> Option<(Point, Point, impl Fn(&Triangle) -> bool + use<>)> {
    const BINS: usize = 1024;
    fn middle(t: &Triangle) -> Point { std::array::from_fn(|k| t[0][k]/3. + t[1][k]/3. + t[2][k]/3.) }
    fn inside(t: &Triangle, lo: Point, hi: Point) -> bool { let m = middle(t); (0..3).all(|k| m[k] >= lo[k] && m[k] <= hi[k]) }
    let size = |(lo, hi): (Point, Point)| (0..3).map(|k| hi[k]-lo[k]).fold(0f32, f32::max);
    // what is looked at: triangles with their middle in this box
    // (one with a broken corner is NaN, which no box holds)
    let (mut lo, mut hi) = ([f32::MIN; 3], [f32::MAX; 3]);
    for _ in 0..8 {
        let (from, to) = bounds(triangles.iter().filter(|t| inside(t,lo,hi)).map(middle));
        let mut bins = vec![[0u32; 3]; BINS];
        let step: Point = std::array::from_fn(|k| (to[k]-from[k]) / BINS as f32);
        let bin = |v: f32, k: usize| (((v-from[k])/step[k]) as usize).min(BINS-1);
        for m in triangles.iter().filter(|t| inside(t,lo,hi)).map(middle) {
            for k in 0..3 { bins[bin(m[k],k)][k] += 1; }
        }
        let total: u32 = bins.iter().map(|b| b[0]).sum();
        let mut cut = None;
        for k in 0..3 {
            // the widest empty stretch of this axis
            let (mut below, mut run, mut widest) = (0, 0, (0, 0, 0));
            for (i, bin) in bins.iter().enumerate() {
                if bin[k] > 0 { run = 0; below += bin[k]; } else { run += 1; if run > widest.0 { widest = (run, i, below); } }
            }
            let (run, last, below) = widest;
            let few = below.min(total-below);
            if few == 0 || few > total/10 || run < BINS/2 { continue; }
            let (mut l, mut h) = (from, to);
            let edge = from[k] + step[k]*(last as f32+0.5);
            if below > total/2 { h[k] = edge; } else { l[k] = edge; }
            let rest = size(bounds(triangles.iter().filter(|t| inside(t,l,h)).flatten().copied()));
            if rest > 0. && step[k]*run as f32 > 3.*rest { cut = Some((l,h)); break; }
        }
        let Some(next) = cut else { break };
        (lo, hi) = next;
    }
    let looked_at = move |t: &Triangle| inside(t,lo,hi);
    let (lo, hi) = bounds(triangles.iter().filter(|t| looked_at(t)).flatten().copied());
    let extent = size((lo, hi));
    (extent > 0. && extent.is_finite()).then_some((lo, hi, looked_at))
}

fn point<'a>(it: &mut impl Iterator<Item=&'a str>) -> Result<Point> {
    let mut next = || -> Result<f32> { Ok(it.next().context("position")?.parse()?) };
    Ok([next()?, next()?, next()?])
}

pub fn u32_at(b: &[u8], i: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(b.get(i..).and_then(|b| b.get(..4)).context("truncated")?.try_into()?))
}

pub fn xyz(b: &[u8], i: usize) -> Result<Point> {
    let bytes = b.get(i..).context("position")?;
    Ok([f32::from_bits(u32_at(bytes,0)?), f32::from_bits(u32_at(bytes,4)?), f32::from_bits(u32_at(bytes,8)?)])
}
