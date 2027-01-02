use anyhow::{Result, ensure, bail, Context};
use std::{path::Path, sync::{Arc, atomic::{AtomicBool, Ordering::Relaxed}}};
use super::{fbx, gltf, raster::Camera, room::Room};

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

#[derive(Default)]
pub struct Mesh {
    pub triangles: Vec<Triangle>,
    /// How far the model comes from the middle of the picture while it turns once around, to the side and up or down.
    pub reach: [f32; 2],
    /// Set when the preview was closed.
    pub closed: Arc<AtomicBool>,
    /// The memory that reading the rest of the file may take.
    pub room: Room,
}

impl Mesh {
    pub fn face(&mut self, points: &[Point], ids: &[usize]) -> Result<()> {
        ensure!(!self.closed.load(Relaxed), "closed");
        ensure!(self.triangles.len() + ids.len().saturating_sub(2) <= MAX, TooLarge);
        for edge in ids.get(1..).unwrap_or_default().windows(2) {
            let point = |i| points.get(i).copied().context("index");
            self.triangles.push([point(ids[0])?, point(edge[0])?, point(edge[1])?]);
        }
        Ok(())
    }

    pub fn read(path: &Path, ext: &str, bytes: &[u8], closed: Arc<AtomicBool>) -> Result<Self> {
        let mut mesh = Self { closed, ..Self::default() };
        match ext {
            "abc" => super::ogawa::read(bytes,&mut mesh)?,
            "ply" => mesh.ply(std::str::from_utf8(bytes)?)?,
            "obj" => mesh.obj(std::str::from_utf8(bytes)?)?,
            "stl" => {
                mesh.stl(bytes)?;
                // The format does not say which way is up; for the printers and CAD programs that write it, it is z.
                for p in mesh.triangles.iter_mut().flatten() { *p = [p[0], p[2], -p[1]]; }
            }
            "gltf" | "glb" => gltf::read(path, bytes, &mut mesh)?,
            "fbx" => fbx::read(bytes, &mut mesh)?,
            "usd" | "usda" => mesh.usda(std::str::from_utf8(bytes)?)?,
            _ => bail!("format"),
        }
        // a broken corner costs its triangle, not the whole model
        mesh.triangles.retain(|t| t.iter().flatten().all(|v| v.abs() < 1e25));
        let (centre, extent, looked_at) = frame(&mesh.triangles).context("size")?;
        let (up, side) = Camera::default().pitch.sin_cos();
        for t in &mut mesh.triangles {
            let counts = looked_at(t);
            for p in t {
                for k in 0..3 { p[k] = (p[k] - centre[k]) / extent; }
                if counts {
                    let round = p[0].hypot(p[2]);
                    mesh.reach = [mesh.reach[0].max(round), mesh.reach[1].max(p[1].abs()*side + round*up)];
                }
            }
        }
        Ok(mesh)
    }

    fn obj(&mut self, text: &str) -> Result<()> {
        let mut pts = Vec::new();
        for line in text.lines() {
            let mut words = line.split('#').next().unwrap_or_default().split_whitespace();
            match words.next() {
                Some("v") => {
                    ensure!(pts.len() < MAX*3, TooLarge);
                    pts.push(point(&mut words)?);
                }
                Some("f") => {
                    let mut ids = Vec::new();
                    for token in words {
                        ensure!(ids.len() < MAX);
                        let i: i64 = token.split('/').next().context("vertex")?.parse()?;
                        ensure!(i != 0);
                        ids.push(if i < 0 { (pts.len() as i64+i) as usize } else { i as usize - 1 });
                    }
                    self.face(&pts, &ids)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn ply(&mut self, text: &str) -> Result<()> {
        let mut lines = text.lines();
        ensure!(lines.next() == Some("ply") && lines.next() == Some("format ascii 1.0"));
        let (mut vertices, mut faces) = (0usize, 0usize);
        for line in lines.by_ref() {
            if line == "end_header" { break; }
            if let Some(n) = line.strip_prefix("element vertex ") { vertices = n.parse()?; }
            if let Some(n) = line.strip_prefix("element face ") { faces = n.parse()?; }
        }
        ensure!(vertices <= 3*MAX && faces <= MAX, TooLarge);
        let mut points = Vec::new();
        for _ in 0..vertices {
            points.push(point(&mut lines.next().context("vertex")?.split_whitespace())?);
        }
        for _ in 0..faces {
            let mut words = lines.next().context("face")?.split_whitespace();
            let n = words.next().context("count")?.parse::<usize>()?;
            ensure!(n <= MAX);
            let ids = words.take(n).map(str::parse::<usize>).collect::<Result<Vec<_>,_>>()?;
            ensure!(ids.len() == n);
            self.face(&points, &ids)?;
        }
        Ok(())
    }

    fn stl(&mut self, data: &[u8]) -> Result<()> {
        if data.len() >= 84 && u32_at(data,80)? as usize * 50 + 84 == data.len() {
            ensure!((data.len()-84)/50 <= MAX, TooLarge);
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

/// The middle and the size of what the picture shows at first. A few triangles far away from everything else (a part left at the
/// origin, one broken point) are still drawn, but they do not turn the model into a dot.
/// The last value says of a triangle whether it was looked at.
fn frame(triangles: &[Triangle]) -> Option<(Point, f32, impl Fn(&Triangle) -> bool + use<>)> {
    const BINS: usize = 1024;
    fn middle(t: &Triangle) -> Point { std::array::from_fn(|k| t[0][k]/3. + t[1][k]/3. + t[2][k]/3.) }
    fn inside(t: &Triangle, lo: Point, hi: Point) -> bool { let m = middle(t); (0..3).all(|k| m[k] >= lo[k] && m[k] <= hi[k]) }
    let size = |(lo, hi): (Point, Point)| (0..3).map(|k| hi[k]-lo[k]).fold(0f32, f32::max);
    // what is looked at: triangles with their middle in this box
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
    (extent > 0. && extent.is_finite()).then(|| (std::array::from_fn(|k| lo[k]/2.+hi[k]/2.), extent, looked_at))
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
