//! One mesh of a .blend file: its points, its faces with any number of corners, and what lies on them.
//!
//! The lists have names since Blender 3.x (`position`, `.corner_vert`), in one of two kinds of storage; before that they were rows of
//! structures (`MVert`, `MLoop`, `MPoly`). All of them are looked for, whatever the version says.
use anyhow::{Context, Result, ensure};
use std::{borrow::Cow, ops::Range};
use super::{super::{mesh::{MAX, Point, TooLarge}, room::Room}, file::Item};

/// What a list belongs to; its number is the one the files use.
#[derive(Clone, Copy, PartialEq)]
enum Of { Point = 0, Edge = 1, Face = 2, Corner = 3 }

/// Numbers of one kind, for each point, edge, face or corner.
struct List<'a> { bytes: Cow<'a, [u8]>, first: usize, step: usize }

impl List<'_> {
    fn get<const N: usize>(&self, i: usize) -> [u8; N] { *self.bytes[self.first+i*self.step..].first_chunk().unwrap() }
    fn float(&self, i: usize, k: usize) -> f32 { f32::from_le_bytes(*self.bytes[self.first+i*self.step+k*4..].first_chunk().unwrap()) }
    fn int(&self, i: usize) -> u32 { u32::from_le_bytes(self.get(i)) }
    fn yes(&self, i: usize) -> bool { self.get::<1>(i)[0] != 0 }
}

struct Lists<'a> { mesh: Item<'a>, count: [usize; 4] }

impl<'a> Lists<'a> {
    /// `size`: bytes of one value. A step of 0 is one value for all.
    fn list(&self, item: &Item<'a>, pointer: &str, of: Of, [first, step, size]: [usize; 3]) -> Option<List<'a>> {
        let last = self.count[of as usize].checked_sub(1)?;
        let bytes = item.bytes(pointer, last.checked_mul(step)?.checked_add(first+size)?)?;
        Some(List { bytes, first, step })
    }

    fn layers(&self, of: Of) -> Vec<Item<'a>> {
        let names = [["vdata","vert_data"],["edata","edge_data"],["pdata","face_data"],["ldata","corner_data"]][of as usize];
        names.iter().find_map(|n| self.mesh.part(n)).map_or_else(Vec::new, |d| d.row("layers", 4096))
    }

    /// The list of that name. `kind`: the number of its kind in the older and in the newer storage.
    fn named(&self, name: &str, of: Of, kind: (i64, i64), size: usize) -> Option<List<'a>> {
        for a in self.mesh.part("attribute_storage").map_or_else(Vec::new, |s| s.row("dna_attributes", 4096)) {
            if a.int("domain") != of as i64 || a.int("data_type") != kind.1 || a.string("name") != name { continue; }
            let data = a.to("data")?;
            let one = a.int("storage_type") == 1 || data.int("is_single") == 1;
            return self.list(&data, "data", of, [0, if one { 0 } else { size }, size]);
        }
        let layer = self.layers(of).into_iter().find(|l| l.int("type") == kind.0 && l.text("name") == name)?;
        self.list(&layer, "data", of, [0,size,size])
    }

    /// A field of the structures that older files have: they stand in a layer without a name, or where the mesh points to.
    fn old(&self, structure: &str, pointer: &str, kind: i64, of: Of, field: &str, size: usize) -> Option<List<'a>> {
        let (first, step) = self.mesh.layout(structure, field)?;
        let layer = self.layers(of).into_iter().find(|l| l.int("type") == kind);
        layer.and_then(|l| self.list(&l, "data", of, [first,step,size])).or_else(|| self.list(&self.mesh, pointer, of, [first,step,size]))
    }

    /// The places in the picture: the map that Blender renders with.
    fn uv(&self) -> Option<List<'a>> {
        let name = self.mesh.string("default_uv_map_attribute");
        if let Some(list) = (!name.is_empty()).then(|| self.named(&name, Of::Corner, (49,6), 8)).flatten() { return Some(list); }
        // (which one of its kind it is stands in the first of them)
        let layers = self.layers(Of::Corner);
        for (kind, step) in [(49,8), (16,self.mesh.layout("MLoopUV","uv").map_or(12, |l| l.1))] {
            let own: Vec<_> = layers.iter().filter(|l| l.int("type") == kind).collect();
            let Some(first) = own.first() else { continue };
            let chosen = own.get(first.int("active_rnd") as usize).unwrap_or(first);
            if let Some(list) = self.list(chosen, "data", Of::Corner, [0,step,8]) { return Some(list); }
        }
        None
    }
}

#[derive(Default)]
pub struct Shape {
    pub points: Vec<Point>,
    /// Where the corners of each face begin, and where the last ones end.
    pub starts: Vec<u32>,
    /// The point at each corner.
    pub corners: Vec<u32>,
    pub uv: Vec<[f32; 2]>,
    /// Where the surface faces at each corner; zero on flat faces. Empty if the file does not say enough.
    pub facing: Vec<Point>,
    /// Which of the object's materials each face has; empty if all have the first one.
    pub material: Vec<u16>,
}

/// How many points, edges, faces and corners a mesh has.
fn count(mesh: &Item) -> [usize; 4] {
    [["totvert","verts_num"],["totedge","edges_num"],["totpoly","faces_num"],["totloop","corners_num"]]
        .map(|names| names.iter().find(|n| mesh.has(n)).map_or(0, |n| mesh.int(n).max(0) as usize))
}

/// How many triangles it will be, before anything of it is read.
pub fn triangles(mesh: &Item) -> usize {
    let [_, _, faces, corners] = count(mesh);
    corners.saturating_sub(faces.saturating_mul(2))
}

impl Shape {
    /// None if the mesh has no faces. `angle`: neighbours that meet at a larger one have an edge between them (in radians).
    pub fn read(mesh: &Item, angle: Option<f32>, room: &mut Room) -> Result<Option<Self>> {
        let count = count(mesh);
        let [points, edges, faces, corners] = count;
        if points == 0 || faces == 0 || corners == 0 { return Ok(None); }
        ensure!(faces <= MAX && points <= 3*MAX && edges <= 4*MAX && corners <= 4*MAX, TooLarge);
        let from = Lists { mesh: mesh.clone(), count };
        let mut out = Self::default();

        let list = from.named("position", Of::Point, (48,7), 12).or_else(|| from.old("MVert", "mvert", 0, Of::Point, "co", 12)).context("points")?;
        out.points = room.list(points)?;
        out.points.extend((0..points).map(|i| [0,1,2].map(|k| list.float(i,k))));
        drop(list);
        let list = from.named(".corner_vert", Of::Corner, (11,3), 4).or_else(|| from.old("MLoop", "mloop", 26, Of::Corner, "v", 4)).context("corners")?;
        out.corners = room.list(corners)?;
        out.corners.extend((0..corners).map(|i| list.int(i)));
        drop(list);
        ensure!(out.corners.iter().all(|&p| (p as usize) < points), "index");
        out.starts = room.list(faces+1)?;
        let offsets = ["poly_offset_indices","face_offset_indices"].iter().find_map(|n| mesh.bytes(n, (faces+1)*4));
        if let Some(b) = offsets { out.starts.extend(b.chunks_exact(4).take(faces+1).map(|b| u32::from_le_bytes([b[0],b[1],b[2],b[3]]))); } else {
            // (each says where its corners begin; they stand one after the other)
            let list = from.old("MPoly", "mpoly", 25, Of::Face, "loopstart", 4).context("faces")?;
            out.starts.extend((0..faces).map(|i| list.int(i)));
            out.starts.push(corners as u32);
        }
        ensure!(out.starts.windows(2).all(|w| w[0] <= w[1]) && out.starts[faces] as usize <= corners, "faces");

        // what is missing from here on costs the looks, not the model
        if let Some(list) = from.uv() {
            out.uv = room.list(corners)?;
            // (counted from the bottom of the picture)
            out.uv.extend((0..corners).map(|i| [list.float(i,0), 1.-list.float(i,1)]));
        }
        if let Some(list) = from.named("material_index", Of::Face, (11,3), 4) {
            out.material = room.list(faces)?;
            out.material.extend((0..faces).map(|i| list.int(i).min(u16::MAX as u32) as u16));
        } else if let Some(list) = from.old("MPoly", "mpoly", 25, Of::Face, "mat_nr", 2) {
            out.material = room.list(faces)?;
            out.material.extend((0..faces).map(|i| u16::from_le_bytes(list.get(i))));
        }

        // Round or flat. Since 4.1 a list says which faces are flat; before that each face said whether it is round.
        let flat = from.named("sharp_face", Of::Face, (50,0), 1);
        let round = if flat.is_some() { None } else { from.old("MPoly", "mpoly", 25, Of::Face, "flag", 1) };
        let round = |i: usize| match (&flat, &round) { (Some(l), _) => !l.yes(i), (_, Some(l)) => l.get::<1>(i)[0]&1 > 0, _ => true };
        // Older files used the edges that are marked as sharp, and their angle, only if the mesh was told to.
        let old = mesh.version() < 401;
        let told = !old || mesh.int("flag")&0x20 > 0;
        let angle = if old && told { mesh.float("smoothresh").map(|a| a as f32) } else { angle };
        let named = from.named("sharp_edge", Of::Edge, (50,0), 1);
        let marked = if named.is_some() { None } else { from.old("MEdge", "medge", 3, Of::Edge, "flag", 2) };
        let sharp = |i: usize| told && match (&named, &marked) { (Some(l), _) => l.yes(i), (_, Some(l)) => u16::from_le_bytes(l.get(i))&0x200 > 0, _ => false };
        let edge = from.named(".corner_edge", Of::Corner, (11,3), 4).or_else(|| from.old("MLoop", "mloop", 26, Of::Corner, "e", 4));
        if let Some(edge) = edge { out.facing = out.rounded(edges, |i| edge.int(i) as usize, round, sharp, angle.map(f32::cos), room)?; }
        Ok(Some(out))
    }

    pub fn faces(&self) -> usize { self.starts.len().saturating_sub(1) }
    fn face(&self, i: usize) -> Range<usize> { self.starts[i] as usize..self.starts[i+1] as usize }

    /// Corners of round faces that meet at a point are lit alike, unless an edge that is sharp lies between them. So the corners are put
    /// together over every edge that is not sharp, and each group gets one direction: that of its faces, by their angle there.
    pub fn rounded(&self, edges: usize, edge: impl Fn(usize) -> usize, round: impl Fn(usize) -> bool, sharp: impl Fn(usize) -> bool, cos: Option<f32>, room: &mut Room) -> Result<Vec<Point>> {
        const NONE: u32 = u32::MAX;
        fn head(group: &mut [u32], mut i: u32) -> u32 {
            while group[i as usize] != i { let up = group[group[i as usize] as usize]; group[i as usize] = up; i = up; }
            i
        }
        let after = |c: usize, face: &Range<usize>| if c+1 < face.end { c+1 } else { face.start };
        let mut facing = room.list(self.faces())?;
        for i in 0..self.faces() { facing.push(unit(area(&self.points, &self.corners[self.face(i)]))); }
        let mut group: Vec<u32> = room.list(self.corners.len())?;
        group.extend(0..self.corners.len() as u32);
        // the corner and the face that came to an edge first
        let mut first = room.list(edges)?;
        first.resize(edges, (NONE, 0u32));
        for i in (0..self.faces()).filter(|&i| round(i)) {
            let face = self.face(i);
            for c in face.clone() {
                let e = edge(c);
                if e >= edges || sharp(e) { continue; }
                let (d, j) = first[e];
                if d == NONE { first[e] = (c as u32, i as u32); continue; }
                if cos.is_some_and(|cos| dot(facing[i], facing[j as usize]) < cos) { continue; }
                let (d, next, far) = (d as usize, after(c, &face), after(d as usize, &self.face(j as usize)));
                // (neighbours go along their edge in opposite directions, unless one of them is the wrong way round)
                let pairs = if self.corners[c] == self.corners[d] { [(c,d),(next,far)] } else { [(c,far),(next,d)] };
                for (a, b) in pairs {
                    if self.corners[a] != self.corners[b] { continue; }
                    let (a, b) = (head(&mut group, a as u32), head(&mut group, b as u32));
                    group[a as usize] = b;
                }
            }
        }
        drop(first);
        let mut sum: Vec<Point> = room.list(self.corners.len())?;
        sum.resize(self.corners.len(), [0.; 3]);
        for i in (0..self.faces()).filter(|&i| round(i)) {
            let face = self.face(i);
            for c in face.clone() {
                let at = |c: usize| self.points[self.corners[c] as usize];
                let before = if c > face.start { c-1 } else { face.end-1 };
                let side = |to: usize| { let (a, b) = (at(c), at(to)); unit([b[0]-a[0], b[1]-a[1], b[2]-a[2]]) };
                let angle = dot(side(before), side(after(c, &face))).clamp(-1.,1.).acos();
                let to = head(&mut group, c as u32) as usize;
                for k in 0..3 { sum[to][k] += facing[i][k]*angle; }
            }
        }
        // (the sum of a group stands at its head, and all others in it have none yet)
        for c in 0..sum.len() {
            let to = head(&mut group, c as u32) as usize;
            if to != c { sum[c] = sum[to]; }
        }
        Ok(sum)
    }

    /// The triangles of a face, as numbers of its corners. `work`: what is left for faces that are hard to cut.
    pub fn cut(&self, face: usize, work: &mut usize, out: &mut Vec<[usize; 3]>) {
        out.clear();
        let range = self.face(face);
        let (first, n) = (range.start, range.len());
        if n < 3 { return; }
        let at = |k: usize| self.points[self.corners[first+k] as usize];
        let up = area(&self.points, &self.corners[range]);
        let turn = |a: usize, b: usize, c: usize| dot(cross(at(a),at(b),at(c)), up);
        let fan = (1..n-1).map(|k| [0,k,k+1]);
        // from its first corner, which is right for every face without a dent
        if n == 3 || fan.clone().all(|[a,b,c]| turn(a,b,c) >= 0.) { out.extend(fan.map(|t| t.map(|k| first+k))); return; }
        // One corner after the other is cut off, where nothing else of the face lies in the piece.
        let mut left: Vec<usize> = (0..n).collect();
        let (mut k, mut missed) = (0, 0);
        while left.len() > 3 && missed < left.len() {
            let m = left.len();
            k %= m;
            let [a,b,c] = [left[(k+m-1)%m], left[k], left[(k+1)%m]];
            let Some(rest) = work.checked_sub(m) else { break };
            *work = rest;
            let inside = |p: usize| at(p) != at(a) && at(p) != at(b) && at(p) != at(c) && turn(a,b,p) >= 0. && turn(b,c,p) >= 0. && turn(c,a,p) >= 0.;
            if turn(a,b,c) > 0. && !left.iter().any(|&p| p != a && p != b && p != c && inside(p)) {
                out.push([a,b,c].map(|k| first+k));
                left.remove(k);
                missed = 0;
            } else { k += 1; missed += 1; }
        }
        // (the last one, or what crosses itself)
        out.extend((1..left.len()-1).map(|k| [left[0],left[k],left[k+1]].map(|k| first+k)));
    }
}

fn dot(a: Point, b: Point) -> f32 { a[0]*b[0]+a[1]*b[1]+a[2]*b[2] }

/// Twice the area of a triangle, in the direction it faces.
fn cross(a: Point, b: Point, c: Point) -> Point {
    let (u, v): (Point, Point) = (std::array::from_fn(|k| b[k]-a[k]), std::array::from_fn(|k| c[k]-a[k]));
    [u[1]*v[2]-u[2]*v[1], u[2]*v[0]-u[0]*v[2], u[0]*v[1]-u[1]*v[0]]
}

fn unit(v: Point) -> Point {
    let long = dot(v,v).sqrt();
    if long > 0. && long.is_finite() { v.map(|v| v/long) } else { [0.; 3] }
}

/// The same for a face with any number of corners.
fn area(points: &[Point], corners: &[u32]) -> Point {
    let Some((&first, rest)) = corners.split_first() else { return [0.; 3] };
    let mut sum = [0.; 3];
    for w in rest.windows(2) {
        let one = cross(points[first as usize], points[w[0] as usize], points[w[1] as usize]);
        for k in 0..3 { sum[k] += one[k]; }
    }
    sum
}
