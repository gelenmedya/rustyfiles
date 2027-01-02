//! FBX geometry arrays and the places of their parts, without loading materials, scripts or linked resources.
//!
//! A file is a tree of named nodes, written as text or in a binary form. Nothing is built from it: [`Doc::nodes`] walks one level of
//! a range of the file, so a damaged or hostile file cannot make the reader go deep or allocate for what it only claims to hold.
use super::mesh::{Alpha, Corner, MAX, Material, Mesh, PARTS, PLAIN, Point, Shown, TooLarge, u32_at};
use super::{folder::Folder, place::{Place, Vec3}, room::Room, texture::Source};
use anyhow::{Result, Context, anyhow, bail, ensure};
use std::cell::Cell;
use std::collections::HashMap;
use std::io::Read;
use std::{ops::Range, path::Path};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

pub mod motion;

/// One value of a node. Objects name each other by number (FBX 7) or by name (FBX 6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Key<'a> { Id(i64), Name(&'a [u8]) }

#[derive(Clone, Copy, Debug)]
enum Field<'a> { Int(i64), Real(f64), Text(&'a [u8]) }

impl<'a> Field<'a> {
    fn real(self) -> Option<f64> {
        match self { Field::Int(i) => Some(i as f64), Field::Real(r) => Some(r), Field::Text(_) => None }
    }
    fn key(self) -> Option<Key<'a>> {
        match self { Field::Int(i) => Some(Key::Id(i)), Field::Text(t) => Some(Key::Name(t)), Field::Real(_) => None }
    }
    fn is(self, text: &str) -> bool { matches!(self, Field::Text(t) if t == text.as_bytes()) }
}

#[derive(Clone, Debug)]
struct Node<'a> {
    name: &'a [u8],
    /// Where its values stand in the file (a binary node says how many there are), and its child nodes.
    values: Range<usize>,
    count: usize,
    body: Range<usize>,
}

struct Doc<'a> {
    file: &'a [u8],
    /// `None`: a text file. A binary one has 8-byte offsets from version 7500 on, 4-byte ones before.
    wide: Option<bool>,
    /// The preview was closed: nobody waits for the rest.
    closed: &'a AtomicBool,
    /// How much of its `TransparentColor` counts in a material that does not say so. Blender leaves out what is the same for all: its
    /// solid materials have a white one, and that none of it counts stands only in the definitions.
    clear: Cell<f64>,
}

impl<'a> Doc<'a> {
    fn open(file: &'a [u8], closed: &'a AtomicBool) -> Result<(Self, Range<usize>)> {
        if !file.starts_with(b"Kaydara FBX Binary") { return Ok((Self { file, wide: None, closed, clear: Cell::new(1.) }, 0..file.len())); }
        // (byte 22 is set in the big-endian files of old PowerPC and SGI programs)
        ensure!(file.get(22) == Some(&0), "byte order");
        Ok((Self { file, wide: Some(u32_at(file, 23)? >= 7500), closed, clear: Cell::new(1.) }, 27..file.len()))
    }

    /// The nodes of one level, up to its end.
    fn nodes(&self, range: Range<usize>) -> impl Iterator<Item = Result<Node<'a>>> + '_ {
        let mut at = range.start;
        let mut failed = false;
        std::iter::from_fn(move || {
            if failed { return None; }
            let next = match self.wide {
                _ if self.closed.load(Relaxed) => Err(anyhow!("closed")),
                Some(wide) => self.binary_node(&mut at, range.end, wide),
                None => Ok(self.text_node(&mut at, range.end)),
            };
            failed = next.is_err();
            next.transpose()
        })
    }

    fn child(&self, node: &Node<'a>, name: &str) -> Result<Option<Node<'a>>> {
        for child in self.nodes(node.body.clone()) {
            let child = child?;
            if child.name == name.as_bytes() { return Ok(Some(child)); }
        }
        Ok(None)
    }

    fn binary_node(&self, at: &mut usize, end: usize, wide: bool) -> Result<Option<Node<'a>>> {
        let size = if wide { 8 } else { 4 };
        if *at + 3*size + 1 > end { return Ok(None); }
        let word = |i: usize| -> Result<usize> {
            let p = *at + i*size;
            Ok(if wide { u64::from_le_bytes(self.file[p..p+8].try_into()?).try_into()? } else { u32_at(self.file, p)? as usize })
        };
        let (stop, count, length) = (word(0)?, word(1)?, word(2)?);
        // a record of zeros ends the level
        if stop == 0 { return Ok(None); }
        let name = *at + 3*size + 1;
        let values = name + self.file[name-1] as usize;
        let body = values.checked_add(length).context("node")?;
        ensure!(body <= stop && stop <= end && stop > *at, "node");
        *at = stop;
        Ok(Some(Node { name: &self.file[name..values], values: values..body, count, body: body..stop }))
    }

    /// `Name: value, "value" {` children `}`, or without the braces.
    fn text_node(&self, at: &mut usize, end: usize) -> Option<Node<'a>> {
        let b = &self.file[..end];
        let line_end = |i: usize| b[i..].iter().position(|&c| c == b'\n').map_or(end, |n| i+n);
        let quote_end = |i: usize| b[i+1..].iter().position(|&c| c == b'"').map_or(end, |n| i+n+2);
        let name = loop {
            while b.get(*at)?.is_ascii_whitespace() { *at += 1; }
            match b[*at] {
                b'}' => return None,
                b';' => *at = line_end(*at),
                _ => {
                    // (whichever comes first: a whole file can stand in one line)
                    let n = *at + b[*at..].iter().position(|&c| matches!(c, b':' | b'\n'))?;
                    if b[n] == b':' { break *at..n; }
                    *at = n; // no node: passed over
                }
            }
        };
        let start = name.end+1;
        let mut i = start;
        let mut last = b':';
        while i < end {
            match b[i] {
                b'"' => { last = b'"'; i = quote_end(i); continue; }
                b'{' | b'}' => break,
                // long lists go over many lines, with the comma at the end of one or at the start of the next
                b'\n' if last != b',' => {
                    let Some(n) = b[i..].iter().position(|c| !c.is_ascii_whitespace()) else { break };
                    if b[i+n] != b',' { break; }
                    i += n;
                    last = b',';
                }
                c if !c.is_ascii_whitespace() => last = c,
                _ => {}
            }
            i += 1;
        }
        let values = start..i;
        let mut body = i..i;
        if b.get(i) == Some(&b'{') {
            i += 1;
            body.start = i;
            let mut depth = 1;
            while i < end {
                match b[i] {
                    b'"' => { i = quote_end(i); continue; }
                    b';' => { i = line_end(i); continue; }
                    b'{' => depth += 1,
                    b'}' => { depth -= 1; if depth == 0 { break; } }
                    _ => {}
                }
                i += 1;
            }
            body.end = i;
            i = (i+1).min(end);
        }
        *at = i;
        Some(Node { name: &b[name], values, count: 0, body })
    }

    /// The first values of a node, at most `most`; long lists of numbers are read by [`Self::numbers`].
    fn fields(&self, node: &Node<'a>, most: usize) -> Result<Vec<Field<'a>>> {
        let mut out = Vec::new();
        let b = &self.file[node.values.clone()];
        if self.wide.is_none() {
            let mut rest = b.trim_ascii();
            while !rest.is_empty() && out.len() < most {
                let (value, after) = if rest[0] == b'"' {
                    let n = rest[1..].iter().position(|&c| c == b'"').context("quote")?;
                    (Field::Text(&rest[1..1+n]), &rest[n+2..])
                } else {
                    let n = rest.iter().position(|&c| c == b',').unwrap_or(rest.len());
                    let word = rest[..n].trim_ascii();
                    let text = std::str::from_utf8(word)?;
                    (text.parse().map(Field::Int).or_else(|_| text.parse().map(Field::Real)).unwrap_or(Field::Text(word)), &rest[n..])
                };
                out.push(value);
                rest = after.trim_ascii();
                rest = rest.strip_prefix(b",").unwrap_or(rest).trim_ascii();
            }
            return Ok(out);
        }
        let mut at = 0;
        while out.len() < node.count.min(most) {
            let (value, size) = scalar(&b[at..])?;
            out.push(value);
            at += size;
        }
        Ok(out)
    }

    /// Every number of a node, made into what is kept of it: one packed array (FBX 7), or value after value (FBX 6). An error if there
    /// are more than `most`.
    fn numbers<T>(&self, node: &Node<'a>, most: usize, room: &mut Room, to: impl Fn(f64) -> T) -> Result<Vec<T>> {
        if self.wide.is_none() {
            let list = self.child(node, "a")?.unwrap_or_else(|| node.clone());
            let text = std::str::from_utf8(&self.file[list.values])?;
            let count = text.bytes().filter(|&b| b == b',').count()+1;
            ensure!(count <= most, TooLarge);
            let mut out = room.list(count)?;
            for word in text.split(',') {
                let word = word.trim();
                if word.is_empty() { continue; }
                // (a number that is none, "1.#QNAN", costs the triangles it is part of)
                out.push(to(word.parse().unwrap_or(f64::NAN)));
            }
            return Ok(out);
        }
        let b = &self.file[node.values.clone()];
        let Some(&kind) = b.first() else { return Ok(Vec::new()) };
        match kind {
            b'd' => array(b, most, room, self.closed, |b| to(f64::from_le_bytes(b))),
            b'l' => array(b, most, room, self.closed, |b| to(i64::from_le_bytes(b) as f64)),
            b'f' => array(b, most, room, self.closed, |b| to(f32::from_le_bytes(b) as f64)),
            b'i' => array(b, most, room, self.closed, |b| to(i32::from_le_bytes(b) as f64)),
            _ => {
                ensure!(node.count <= most, TooLarge);
                let mut out = room.list(node.count)?;
                let mut at = 0;
                for _ in 0..node.count {
                    let (value, size) = scalar(&b[at..])?;
                    out.push(to(value.real().context("number")?));
                    at += size;
                }
                Ok(out)
            }
        }
    }

    /// An object's own properties (`Properties70`, `Properties60` in FBX 6): name, then a few words about it, then the numbers.
    fn properties(&self, object: &Node<'a>, mut found: impl FnMut(&'a [u8], &[Field<'a>])) -> Result<()> {
        for list in self.nodes(object.body.clone()) {
            let list = list?;
            let skip = match list.name { b"Properties70" => 4, b"Properties60" => 3, _ => continue };
            for p in self.nodes(list.body.clone()) {
                let fields = self.fields(&p?, 8)?;
                if let (Some(Field::Text(name)), Some(values)) = (fields.first(), fields.get(skip..)) { found(name, values); }
            }
        }
        Ok(())
    }
}

/// A single binary value and the bytes it takes.
fn scalar(b: &[u8]) -> Result<(Field<'_>, usize)> {
    let data = b.get(1..).unwrap_or_default();
    let bytes = |n: usize| data.get(..n).context("value");
    Ok(match b.first().context("value")? {
        b'Y' => (Field::Int(i16::from_le_bytes(bytes(2)?.try_into()?).into()), 3),
        b'C' | b'B' => (Field::Int(bytes(1)?[0].into()), 2),
        b'I' => (Field::Int(i32::from_le_bytes(bytes(4)?.try_into()?).into()), 5),
        b'L' => (Field::Int(i64::from_le_bytes(bytes(8)?.try_into()?)), 9),
        b'F' => (Field::Real(f32::from_le_bytes(bytes(4)?.try_into()?).into()), 5),
        b'D' => (Field::Real(f64::from_le_bytes(bytes(8)?.try_into()?)), 9),
        b'S' | b'R' => {
            let n = u32_at(data,0)? as usize;
            (Field::Text(data[4..].get(..n).context("text")?), 5+n)
        }
        // an array where a single value was expected: passed over
        b'f' | b'd' | b'l' | b'i' | b'b' | b'c' => (Field::Text(b""), 13usize.checked_add(u32_at(data,8)? as usize).filter(|&n| n <= b.len()).context("array")?),
        _ => bail!("value type"),
    })
}

/// The numbers of an array, `N` bytes each. It is unpacked a little at a time: only what it becomes takes memory.
fn array<const N: usize, T>(bytes: &[u8], most: usize, room: &mut Room, closed: &AtomicBool, to: impl Fn([u8; N]) -> T) -> Result<Vec<T>> {
    let count = u32_at(bytes,1)? as usize;
    ensure!(count <= most, TooLarge);
    let len = u32_at(bytes,9)? as usize;
    let data = bytes.get(13..).and_then(|v| v.get(..len)).context("array")?;
    let packed = u32_at(bytes,5)? == 1;
    ensure!(packed || len == count*N);
    let mut from: Box<dyn Read> = if packed { Box::new(flate2::read::ZlibDecoder::new(data)) } else { Box::new(data) };
    let mut out = room.list(count)?;
    let mut piece = [[0; N]; 1024];
    while out.len() < count {
        ensure!(!closed.load(Relaxed), "closed");
        let piece = &mut piece[..(count-out.len()).min(1024)];
        from.read_exact(piece.as_flattened_mut())?;
        out.extend(piece.iter().map(|&b| to(b)));
    }
    ensure!(from.read(&mut [0])? == 0);
    Ok(out)
}

/// What the file says about how a part stands in its parent. The names are the file's own.
struct Said {
    translation: Vec3, rotation: Vec3, scaling: Vec3,
    pre: Vec3, post: Vec3,
    rotation_pivot: Vec3, rotation_offset: Vec3, scaling_pivot: Vec3, scaling_offset: Vec3,
    order: i64, inherit: i64,
    active: bool, limits_only: bool,
    shape: Place,
    hidden: Hidden,
}

/// How a part stands in its parent.
#[derive(Clone, Copy)]
struct Model {
    /// Where the part is in the file.
    at: usize,
    place: Place,
    turn: Place,
    scale: Vec3,
    /// 0: turned by the parent before its scale, 1: the ordinary way, 2: without the scale of the parent itself.
    inherit: i64,
    /// Moves the geometry only, not the children (3ds Max' object offset).
    shape: Place,
    hidden: Hidden,
}

#[derive(Clone, Copy, PartialEq)]
enum Hidden { No, Alone, WithChildren }

/// The values that a file gives to every part that says nothing else. (Of those for materials only one is kept, in `doc.clear`.)
fn usually<'a>(doc: &Doc<'a>, definitions: &Node<'a>) -> Result<Vec<(&'a [u8], Vec<Field<'a>>)>> {
    let mut usual = Vec::new();
    for kind in doc.nodes(definitions.body.clone()) {
        let kind = kind?;
        if kind.name == b"ObjectType" && doc.fields(&kind,1)?.first().is_some_and(|f| f.is("Model")) {
            // (gone through again for every part, so only if it is as short as these are)
            let Some(list) = doc.child(&kind,"PropertyTemplate")?.filter(|n| n.body.len() < 16<<10) else { continue };
            usual.clear();
            doc.properties(&list, |name, values| usual.push((name, values.to_vec())))?;
        }
        if kind.name == b"ObjectType" && doc.fields(&kind,1)?.first().is_some_and(|f| f.is("Material"))
            && let Some(list) = doc.child(&kind,"PropertyTemplate")? {
            doc.properties(&list, |name, values| if let (b"TransparencyFactor", [f,..]) = (name, values) { doc.clear.set(f.real().unwrap_or(1.)); })?;
        }
    }
    Ok(usual)
}

/// `usual`: what [`usually`] found.
fn model<'a>(doc: &Doc<'a>, usual: &[(&'a [u8], Vec<Field<'a>>)], object: &Node<'a>) -> Result<Said> {
    let zero = [0.; 3];
    let one = [1.; 3];
    let (mut translation, mut rotation, mut scaling) = (zero, zero, one);
    let (mut pre, mut post) = (zero, zero);
    let (mut rotation_pivot, mut rotation_offset, mut scaling_pivot, mut scaling_offset) = (zero, zero, zero, zero);
    let (mut shape_translation, mut shape_rotation, mut shape_scaling) = (zero, zero, one);
    let (mut order, mut inherit, mut active, mut limits_only) = (0, 1, true, false);
    let (mut visible, mut passed_on, mut show) = (true, true, true);
    let mut said = |name: &[u8], values: &[Field]| {
        let whole = || values.first().and_then(|v| v.real()).unwrap_or(0.) as i64;
        let set = |to: &mut Vec3| {
            if let [x, y, z, ..] = values && let (Some(x), Some(y), Some(z)) = (x.real(), y.real(), z.real()) { *to = [x,y,z]; }
        };
        match name {
            b"Lcl Translation" => set(&mut translation),
            b"Lcl Rotation" => set(&mut rotation),
            b"Lcl Scaling" => set(&mut scaling),
            b"PreRotation" => set(&mut pre),
            b"PostRotation" => set(&mut post),
            b"RotationPivot" => set(&mut rotation_pivot),
            b"RotationOffset" => set(&mut rotation_offset),
            b"ScalingPivot" => set(&mut scaling_pivot),
            b"ScalingOffset" => set(&mut scaling_offset),
            b"GeometricTranslation" => set(&mut shape_translation),
            b"GeometricRotation" => set(&mut shape_rotation),
            b"GeometricScaling" => set(&mut shape_scaling),
            b"RotationOrder" => order = whole(),
            b"InheritType" => inherit = whole(),
            b"RotationActive" => active = whole() != 0,
            b"RotationSpaceForLimitOnly" => limits_only = whole() != 0,
            // (a number between 0 and 1: it can fade)
            b"Visibility" => visible = values.first().and_then(|v| v.real()) != Some(0.),
            b"Visibility Inheritance" => passed_on = whole() != 0,
            b"Show" => show = whole() != 0,
            _ => {}
        }
    };
    for (name, values) in usual { said(name, values); }
    doc.properties(object, said)?;
    let shape = Place::shift(shape_translation).of(&Place::turn(shape_rotation,XYZ)).of(&Place::scale(shape_scaling));
    let hidden = if !visible && passed_on { Hidden::WithChildren } else if !visible || !show { Hidden::Alone } else { Hidden::No };
    Ok(Said { translation, rotation, scaling, pre, post, rotation_pivot, rotation_offset, scaling_pivot, scaling_offset, order, inherit, active, limits_only, shape, hidden })
}

const XYZ: [usize; 3] = [0,1,2];

impl Said {
    /// With the values it has while it moves; `at`: where the part is in the file.
    fn model(&self, at: usize, [translation, rotation, scaling]: [Vec3; 3]) -> Model {
        let turn = if self.active && !self.limits_only {
            let order = match self.order { 1 => [0,2,1], 2 => [1,2,0], 3 => [1,0,2], 4 => [2,0,1], 5 => [2,1,0], _ => XYZ };
            Place::turn(self.pre,XYZ).of(&Place::turn(rotation,order)).of(&Place::turn(self.post,XYZ).turned_back())
        } else { Place::turn(rotation,XYZ) };
        let back = |p: Vec3| Place::shift(p.map(|v| -v));
        let place = [
            Place::shift(self.rotation_offset), Place::shift(self.rotation_pivot), turn, back(self.rotation_pivot),
            Place::shift(self.scaling_offset), Place::shift(self.scaling_pivot), Place::scale(scaling), back(self.scaling_pivot),
        ].iter().fold(Place::shift(translation), |all, next| all.of(next));
        Model { at, place, turn, scale: scaling, inherit: self.inherit, shape: self.shape, hidden: self.hidden }
    }

    /// As it is without motion.
    fn still(&self) -> [Vec3; 3] { [self.translation, self.rotation, self.scaling] }
}

/// Where a part stands in the scene.
#[derive(Clone, Copy)]
struct World { place: Place, turn: Place, scale: Vec3, hidden: bool }

fn within(parent: &World, m: &Model) -> World {
    let turn = parent.turn.of(&m.turn);
    let mut place = parent.place.of(&m.place);
    if matches!(m.inherit, 0 | 2) {
        let mut stretch = parent.turn.turned_back().of(&Place { t: [0.; 3], ..parent.place });
        if m.inherit == 2 {
            stretch = stretch.of(&Place::scale(parent.scale.map(|s| if s == 0. { 0. } else { 1./s })));
        }
        place.m = turn.of(&stretch).of(&Place::scale(m.scale)).m;
    }
    World { place, turn, scale: m.scale, hidden: parent.hidden || m.hidden == Hidden::WithChildren }
}

/// Turns the file's axes to ours: x to the right, y up, z towards the viewer.
fn axes(doc: &Doc, settings: &Node) -> Result<Place> {
    let (mut axis, mut sign) = ([0,1,2], [1.; 3]);
    doc.properties(settings, |name, values| {
        let Some(v) = values.first().and_then(|v| v.real()) else { return };
        match name {
            b"CoordAxis" => axis[0] = v as i64,
            b"UpAxis" => axis[1] = v as i64,
            b"FrontAxis" => axis[2] = v as i64,
            b"CoordAxisSign" => sign[0] = v,
            b"UpAxisSign" => sign[1] = v,
            b"FrontAxisSign" => sign[2] = v,
            _ => {}
        }
    })?;
    let mut place = Place { m: [[0.; 3]; 3], t: [0.; 3] };
    for k in 0..3 {
        // (each of the three once, or the file says nothing useful)
        if !axis.contains(&(k as i64)) { return Ok(Place::HERE); }
        place.m[k][axis[k].clamp(0,2) as usize] = if sign[k] < 0. { -1. } else { 1. };
    }
    Ok(place)
}

/// Something a geometry says about its corners, points or faces: normals, places in the texture, materials.
#[derive(Default)]
struct Layer { by: u8, index: Vec<u32>, values: Vec<f32> }

impl Layer {
    /// Without a layer that can be read the model only looks plainer.
    /// `most`: how many corners or points there are.
    fn read(doc: &Doc, geometry: &Node, name: &str, values: &str, index: Option<&str>, most: usize, room: &mut Room) -> Layer {
        let before = *room;
        let mut read = || -> Result<Option<Layer>> {
            let Some(layer) = doc.child(geometry,name)? else { return Ok(None) };
            let word = |name| -> Result<&[u8]> {
                let Some(node) = doc.child(&layer,name)? else { return Ok(b"") };
                Ok(match doc.fields(&node,1)?.first() { Some(Field::Text(t)) => t, _ => b"" })
            };
            let by = match word("MappingInformationType")? {
                b"ByPolygonVertex" => 0, b"ByVertex" | b"ByVertice" => 1, b"ByPolygon" => 2, b"AllSame" => 3, _ => return Ok(None),
            };
            let index = match index.filter(|_| word("ReferenceInformationType").is_ok_and(|w| w != b"Direct")).map(|name| doc.child(&layer,name)).transpose()?.flatten() {
                Some(list) => doc.numbers(&list, most, room, |v| v as u32)?,
                None => Vec::new(),
            };
            let values = doc.child(&layer,values)?.map_or(Ok(Vec::new()), |list| doc.numbers(&list, most*3, room, |v| v as f32))?;
            Ok(Some(Layer { by, index, values }))
        };
        if let Ok(Some(layer)) = read() { return layer; }
        *room = before;
        Layer::default()
    }

    fn get<const N: usize>(&self, corner: usize, point: usize, polygon: usize) -> Option<[f32; N]> {
        let mut at = [corner, point, polygon, 0][self.by as usize];
        if !self.index.is_empty() { at = *self.index.get(at)? as usize; }
        self.values.get(at.checked_mul(N)?..)?.first_chunk().copied()
    }
}

/// `places`: the parts that show it, where each is in the file, where it stands and its materials.
/// `budget`: how many points and corners may still be read. A small file can show the same geometry any number of times.
fn draw(doc: &Doc, geometry: &Node, places: &[(usize, Place, &[u16])], budget: &mut usize, mesh: &mut Mesh) -> Result<()> {
    if places.is_empty() { return Ok(()); }
    let (Some(vertices), Some(polygons)) = (doc.child(geometry,"Vertices")?, doc.child(geometry,"PolygonVertexIndex")?) else { return Ok(()) };
    // (what is read here is thrown away with the geometry)
    let before = mesh.room;
    let (points, ends) = (doc.numbers(&vertices, MAX*4, &mut mesh.room, |v| v)?, doc.numbers(&polygons, MAX*4, &mut mesh.room, |v| v as i32)?);
    // (used again for every place, and there before the lists that only change the looks)
    let longest = ends.split(|&i| i < 0).map(|face| face.len()+1).max().unwrap_or(0);
    let mut all: Vec<Point> = mesh.room.list(points.len()/3)?;
    let (mut face, mut corners) = (mesh.room.list(longest)?, mesh.room.list(longest)?);
    // (what is said about the corners is not longer than they are, or not read at all)
    let most = ends.len().max(points.len()/3);
    let normals = Layer::read(doc, geometry, "LayerElementNormal", "Normals", Some("NormalsIndex"), most, &mut mesh.room);
    let uvs = Layer::read(doc, geometry, "LayerElementUV", "UV", Some("UVIndex"), most, &mut mesh.room);
    // (this one is a list of numbers of the part's materials, whatever it says about an index)
    let materials = Layer::read(doc, geometry, "LayerElementMaterial", "Materials", None, most, &mut mesh.room);
    for (part, place, own) in places {
        if let Some(shown) = &mut mesh.shown { shown.push(Shown { shape: geometry.values.start, part: *part, first: mesh.triangles.len() }); }
        *budget = budget.checked_sub(points.len()/3 + ends.len()).ok_or(TooLarge)?;
        all.clear();
        all.extend(points.chunks_exact(3).map(|p| place.point([p[0],p[1],p[2]]).map(|v| v as f32)));
        let facing = place.facing();
        let mut polygon = 0;
        face.clear();
        corners.clear();
        for (at, &i) in ends.iter().enumerate() {
            // the last corner of a polygon is written as its complement
            let point = if i < 0 { !i } else { i } as usize;
            face.push(point);
            corners.push(Corner {
                normal: normals.get(at,point,polygon).map_or([0.; 3], |n| facing.direction(n.map(f64::from)).map(|v| v as f32)),
                // (counted from the bottom of the picture)
                uv: uvs.get(at,point,polygon).map_or([0.; 2], |[u,v]| [u, 1.-v]),
            });
            if i < 0 {
                let material = materials.get(at,point,polygon).map_or(0, |[m]| m as usize);
                mesh.dressed(&all, &face, &corners, own.get(material).copied().unwrap_or(0))?;
                face.clear();
                corners.clear();
                polygon += 1;
            }
        }
    }
    mesh.room = before;
    Ok(())
}

fn picture(doc: &Doc, folder: &Folder, texture: &Node, video: Option<&Node>, room: &mut Room) -> Result<Option<Source>> {
    if let Some(video) = video && let Some(content) = doc.child(video,"Content")? && let Some(Field::Text(bytes)) = doc.fields(&content,1)?.first()
        && doc.wide.is_some() && bytes.len() > 16 {
        room.take(bytes.len())?;
        return Ok(Some(Source::bytes(bytes.to_vec())));
    }
    for object in [Some(texture), video].into_iter().flatten() {
        for name in ["RelativeFilename","FileName","Filename"] {
            let Some(node) = doc.child(object,name)? else { continue };
            let Some(Field::Text(name)) = doc.fields(&node,1)?.first().copied() else { continue };
            if let Some(file) = folder.find(&String::from_utf8_lossy(name)) { return Ok(Some(Source::File(file))); }
        }
    }
    Ok(None)
}

fn material(doc: &Doc, object: &Node) -> Result<Material> {
    let (mut color, mut factor) = (None, 1.);
    let (mut opacity, mut clear, mut share) = (None, 0., doc.clear.get());
    doc.properties(object, |name, values| match (name, values) {
        (b"DiffuseColor" | b"Maya|baseColor" | b"Maya|base_color" | b"3dsMax|Parameters|base_color" | b"3dsMax|Parameters|basecolor", [r,g,b,..]) =>
            if let (Some(r),Some(g),Some(b)) = (r.real(),g.real(),b.real()) { color = Some([r,g,b]); },
        (b"DiffuseFactor", [f,..]) => factor = f.real().unwrap_or(1.),
        (b"Opacity" | b"Maya|opacity", [o,..]) => opacity = o.real(),
        (b"TransparentColor", [r,g,b,..]) => clear = [r,g,b].iter().filter_map(|v| v.real()).sum::<f64>()/3.,
        (b"TransparencyFactor", [f,..]) => share = f.real().unwrap_or(1.),
        _ => {}
    })?;
    let opacity = opacity.unwrap_or(1.-clear*share) as f32;
    let alpha = if opacity < 0.99 { Alpha::Glass(opacity) } else { Alpha::None };
    Ok(Material { color: color.map_or(PLAIN, |c| c.map(|v| (v*factor).clamp(0.,1.) as f32)), texture: None, alpha })
}

/// The place of a part's geometry in the scene, and whether the file hides it.
fn stand<'a>(part: Key<'a>, root: Place, models: &HashMap<Key<'a>, Model>, parent_of: &HashMap<Key<'a>, Key<'a>>,
    worlds: &mut HashMap<Key<'a>, World>) -> Result<(usize, Place, bool)> {
    // up to the first ancestor whose place is known, then down again
    let mut chain = vec![];
    let mut at = Some(part);
    while let Some(key) = at.filter(|k| !worlds.contains_key(k)) {
        ensure!(chain.len() <= models.len(), "a part inside itself");
        chain.push(key);
        at = parent_of.get(&key).copied();
    }
    let mut world = at.map_or(World { place: root, turn: root, scale: [1.; 3], hidden: false }, |k| worlds[&k]);
    for key in chain.into_iter().rev() {
        world = within(&world, &models[&key]);
        worlds.insert(key, world);
    }
    let model = &models[&part];
    Ok((model.at, world.place.of(&model.shape), world.hidden || model.hidden != Hidden::No))
}

pub fn read(path: &Path, bytes: &[u8], mesh: &mut Mesh) -> Result<()> {
    let closed = mesh.closed.clone();
    let (doc, all) = Doc::open(bytes,&closed)?;
    let mut root = Place::HERE;
    let mut usual = Vec::new();
    let mut models: HashMap<Key, Model> = HashMap::new();
    let mut geometries: Vec<(Key, Node)> = Vec::new();
    let mut materials: HashMap<Key, u16> = HashMap::new();
    // a texture names a file, and the picture itself (a "video") may be inside this one
    let mut pictures: HashMap<Key, Node> = HashMap::new();
    let mut inside: HashMap<Key, Key> = HashMap::new();
    let mut painted: Vec<(Key, u16, bool)> = Vec::new();
    // child, parent
    let mut links: Vec<(Key, Key)> = Vec::new();
    let (mut objects, mut moves) = (0, false);
    for section in doc.nodes(all) {
        let section = section?;
        match section.name {
            b"GlobalSettings" => root = axes(&doc, &section)?,
            b"Definitions" => usual = usually(&doc,&section)?,
            b"Objects" => for object in doc.nodes(section.body.clone()) {
                let object = object?;
                match object.name {
                    b"GlobalSettings" => { root = axes(&doc, &object)?; continue; }
                    b"Geometry" | b"Model" | b"Material" | b"Texture" | b"Video" => {}
                    // (read after the model is shown)
                    b"AnimationCurve" => { moves = true; continue; }
                    _ => continue,
                }
                let Some(key) = doc.fields(&object,1)?.first().and_then(|f| f.key()) else { continue };
                // (the objects count and not their names: a damaged file can give all of them one)
                objects += 1;
                ensure!(objects <= PARTS, TooLarge);
                if matches!(object.name, b"Texture" | b"Video") {
                    pictures.insert(key, object);
                    continue;
                }
                if object.name == b"Material" {
                    materials.insert(key, mesh.add(material(&doc,&object)?));
                    continue;
                }
                if object.name == b"Model" {
                    let said = model(&doc, &usual, &object)?;
                    models.insert(key, said.model(object.values.start, said.still()));
                    // FBX 6 keeps the geometry inside its part
                    if doc.child(&object,"Vertices")?.is_none() { continue; }
                }
                geometries.push((key, object));
            },
            b"Connections" => for link in doc.nodes(section.body.clone()) {
                let link = link?;
                if !matches!(link.name, b"C" | b"Connect") { continue; }
                let fields = doc.fields(&link,4)?;
                let [kind, child, parent, ref to @ ..] = fields[..] else { continue };
                let (Some(child), Some(parent)) = (child.key(), parent.key()) else { continue };
                let (part, picture) = (kind.is("OO") && models.contains_key(&parent), pictures.contains_key(&child));
                // (with the tables made from them below)
                if part || picture { mesh.room.take(384)?; }
                if part { links.push((child,parent)); }
                else if picture {
                    if pictures.contains_key(&parent) { inside.insert(parent,child); }
                    else if let (Some(&m), Some(Field::Text(b"TransparentColor" | b"TransparencyFactor" | b"Opacity" | b"Maya|opacity"
                        | b"Maya|TEX_opacity_map" | b"3dsMax|Parameters|cutout_map"))) = (materials.get(&parent), to.first()) {
                        painted.push((child,m,true));
                    }
                    else if let (Some(&m), Some(Field::Text(b"DiffuseColor" | b"Maya|baseColor" | b"Maya|base_color" | b"Maya|TEX_color_map"
                        | b"3dsMax|Parameters|base_color_map" | b"3dsMax|Parameters|basecolor_map"))) = (materials.get(&parent), to.first()) {
                        painted.push((child,m,false));
                    }
                }
            },
            _ => {}
        }
    }

    let folder = (!painted.is_empty()).then(|| Folder::of(path));
    let mut known: HashMap<Key, Option<usize>> = HashMap::new();
    for (texture, material, shape) in painted {
        ensure!(!closed.load(Relaxed), "closed");
        let file = inside.get(&texture).copied();
        // (many textures can share one file, and it can be inside this one: it is copied once)
        let found = *known.entry(file.unwrap_or(texture)).or_insert_with(|| folder.as_ref()
            .and_then(|f| picture(&doc, f, &pictures[&texture], file.map(|v| &pictures[&v]), &mut mesh.room).ok().flatten()).and_then(|s| mesh.picture(s)));
        // (the picture takes the place of the colour, it is not tinted by it; 0 is what has no material)
        let Some(picture) = found.filter(|_| material > 0) else { continue };
        let m = &mut mesh.materials[material as usize];
        if shape { m.alpha = Alpha::Picture(picture); } else {
            (m.color, m.texture) = ([1.; 3], Some(picture));
            if m.alpha == Alpha::None { m.alpha = Alpha::Guess; }
        }
    }
    let mut parent_of = HashMap::new();
    let mut shown_by: HashMap<Key, Vec<Key>> = HashMap::new();
    // a part's materials, in the order its faces count them
    let mut dress: HashMap<Key, Vec<u16>> = HashMap::new();
    for (child, parent) in links {
        if let Some(&m) = materials.get(&child) { dress.entry(parent).or_default().push(m); }
        else if models.contains_key(&child) { parent_of.insert(child, parent); } else { shown_by.entry(child).or_default().push(parent); }
    }
    let mut worlds: HashMap<Key, World> = HashMap::new();
    let mut budget = 12*MAX;
    if moves { mesh.shown = Some(Vec::new()); }
    // What the file hides stays hidden, unless there is nothing else.
    for all in [false, true] {
        let mut left = PARTS;
        for (key, geometry) in &geometries {
            let own = [*key];
            let parts = if models.contains_key(key) { &own[..] } else { shown_by.get(key).map_or(&[][..], |v| v) };
            ensure!(!closed.load(Relaxed), "closed");
            left = left.checked_sub(parts.len()).ok_or(TooLarge)?;
            let mut places = Vec::new();
            for &part in parts {
                let (at, place, hidden) = stand(part, root, &models, &parent_of, &mut worlds)?;
                if all || !hidden { places.push((at, place, dress.get(&part).map_or(&[][..], |v| v))); }
            }
            draw(&doc, geometry, &places, &mut budget, mesh)?;
        }
        if !mesh.triangles.is_empty() { return Ok(()); }
    }
    // geometry that no part shows: better as it is than nothing
    mesh.shown = None;
    for (_, geometry) in &geometries { draw(&doc, geometry, &[(0,root,&[])], &mut budget, mesh)?; }
    Ok(())
}
