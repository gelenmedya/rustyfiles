//! The drawing in a DXF file: its entities as shapes, with the blocks they use put in their places.
//!
//! Group codes as in Autodesk's DXF reference. What an entity does not say has the reference's default.

use std::collections::HashMap;
use std::f64::consts::TAU;

use super::reader::{Group, Reader};
use super::words::{WORDS_MAX, Words, encoding};
use super::{Affine, Arc, Drawing, Item, P, Shape, Text, draw};

/// Most shapes of a drawing once its blocks are in their places, and most points in them: a few hundred MB of memory. What comes
/// after is left out.
const SHAPES_MAX: usize = 2_000_000;
const POINTS_MAX: usize = 8_000_000;
/// Most blocks put in their places, and how deep one may be inside another. A few lines of text can ask for blocks in blocks
/// without end.
const INSERTS_MAX: usize = 400_000;
const DEPTH_MAX: usize = 16;
/// Most entities gone through for it: what is on a hidden layer is no shape, but copies of it take their time too.
const STEPS_MAX: usize = 20_000_000;
/// Most memory the entities may take as they are read, before the blocks are in their places. A line, an arc or a corner takes a
/// few bytes in a file, and many times that here. What comes after is left out.
const KEPT_MAX: usize = 512 << 20;
/// Most layers, blocks and text styles.
const NAMES_MAX: usize = 1_000_000;
/// Most points in the outlines of one hatch: an arc of a few bytes becomes up to 72.
const OUTLINE_MAX: usize = 2 << 20;
/// A coordinate beyond this is damage, not a place.
const FAR: f64 = 1e15;

const WHITE: [u8; 3] = [240, 240, 240];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Ink {
    ByLayer,
    ByBlock,
    Is([u8; 3]),
}

#[derive(Clone, Copy)]
struct Layer {
    colour: [u8; 3],
    /// Off: what is on it does not show. A block put on it still shows what it has on other layers.
    off: bool,
    /// Frozen: neither does any of a block put on it.
    frozen: bool,
    /// Layer "0": what is on it in a block belongs to the layer the block is put on.
    zero: bool,
}

struct Insert {
    block: Vec<u8>,
    /// Everything but the block's own base point.
    place: Affine,
    columns: usize,
    rows: usize,
    step: P,
}

enum What {
    Shape(Shape),
    Insert(Box<Insert>),
}

struct Entity {
    layer: u32,
    ink: Ink,
    what: What,
}

/// How much memory the entities read may still take.
struct Room(usize);

impl Room {
    fn keep(&mut self, e: Entity, to: &mut Vec<Entity>) {
        let more = match &e.what {
            What::Shape(Shape::Line(..)) => 0,
            What::Shape(Shape::Path(p)) => size_of_val(&p[..]),
            What::Shape(Shape::Arc(_)) => size_of::<Arc>(),
            What::Shape(Shape::Fill(rings, _)) => rings.iter().map(|r| size_of_val(r) + size_of_val(&r[..])).sum(),
            What::Shape(Shape::Text(t)) => size_of::<Text>() + t.lines.iter().map(|l| size_of_val(l) + l.len()).sum::<usize>(),
            What::Insert(i) => size_of::<Insert>() + i.block.len(),
        };
        let size = size_of::<Entity>() + more;
        if self.0 < size {
            self.0 = 0;
            return;
        }
        self.0 -= size;
        to.push(e);
    }
}

struct Block {
    base: P,
    entities: Vec<Entity>,
}

/// An entity's groups, asked for by their codes: the first one with a code counts.
struct Fields<'g, 'a>(&'g [Group<'a>]);

impl<'a> Fields<'_, 'a> {
    fn get(&self, code: i32) -> Option<Group<'a>> {
        self.0.iter().find(|g| g.code == code).copied()
    }

    fn number(&self, code: i32, default: f64) -> f64 {
        self.get(code).map_or(default, |g| g.number())
    }

    fn whole(&self, code: i32, default: i64) -> i64 {
        self.get(code).map_or(default, |g| g.whole())
    }

    /// The point whose x has this code (its y has the one 10 above).
    fn point(&self, code: i32) -> P {
        [self.number(code, 0.0), self.number(code + 10, 0.0)]
    }
}

/// The points of a list: each one begins at its x (`code`); a number with the code `extra` belongs to the point before it.
fn points(groups: &[Group], code: i32, extra: i32) -> Vec<(P, f64)> {
    let mut all: Vec<(P, f64)> = Vec::new();
    for g in groups {
        if g.code == code {
            all.push(([g.number(), 0.0], 0.0));
        } else if let Some(last) = all.last_mut() {
            if g.code == code + 10 {
                last.0[1] = g.number();
            } else if g.code == extra {
                last.1 = g.number();
            }
        }
    }
    all
}

/// Where a flat entity's own plane lies (codes 210 to 230, the "arbitrary axis" of the reference), seen from above. Most often
/// this is the plane of the drawing itself, or that plane from behind: a mirrored block.
fn plane(f: &Fields) -> Affine {
    let n = [f.number(210, 0.0), f.number(220, 0.0), f.number(230, 1.0)];
    let long = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if (n[0] == 0.0 && n[1] == 0.0 && n[2] > 0.0) || !(long > 1e-12 && long.is_finite()) {
        return Affine::ID;
    }
    let n = n.map(|v| v / long);
    // the plane's x axis: Y × n near the vertical, Z × n elsewhere; its y axis: n × x
    let x = if n[0].abs() < 1.0 / 64.0 && n[1].abs() < 1.0 / 64.0 { [n[2], 0.0, -n[0]] } else { [-n[1], n[0], 0.0] };
    let long = (x[0] * x[0] + x[1] * x[1] + x[2] * x[2]).sqrt().max(1e-12);
    let x = x.map(|v| v / long);
    let y = [n[1] * x[2] - n[2] * x[1], n[2] * x[0] - n[0] * x[2]];
    let height = f.number(38, f.number(30, 0.0));
    Affine([x[0], x[1], y[0], y[1], n[0] * height, n[1] * height])
}

/// The drawing colour `index` (one of AutoCAD's 255) on the dark sheet.
fn indexed(index: i64) -> [u8; 3] {
    readable(match index {
        1 => [255, 0, 0],
        2 => [255, 255, 0],
        3 => [0, 255, 0],
        4 => [0, 255, 255],
        5 => [0, 0, 255],
        6 => [255, 0, 255],
        8 => [128; 3],
        9 => [192; 3],
        10..=249 => {
            // 24 hues, each in five brightnesses, each of them full (even) and half as strong (odd)
            let hue = (index / 10 - 1) as f64 * 15.0;
            let bright = [255.0, 165.0, 127.0, 76.0, 38.0][(index % 10 / 2) as usize];
            let least = if index % 2 == 1 { 0.5 } else { 0.0 };
            let part = |peak: f64| {
                let away = (hue - peak + 180.0).rem_euclid(360.0) - 180.0;
                let full = (2.0 - away.abs() / 60.0).clamp(0.0, 1.0);
                (bright * (least + (1.0 - least) * full)) as u8
            };
            [part(0.0), part(120.0), part(240.0)]
        }
        250..=254 => [[51, 80, 105, 130, 190][(index - 250) as usize]; 3],
        // 7 is black on white and white on black
        _ => WHITE,
    })
}

/// A colour too dark for the sheet, lightened as far as needed (a true-colour black, a deep blue).
fn readable(rgb: [u8; 3]) -> [u8; 3] {
    const LEAST: f64 = 95.0;
    let light = 0.3 * rgb[0] as f64 + 0.59 * rgb[1] as f64 + 0.11 * rgb[2] as f64;
    let t = ((LEAST - light) / (255.0 - light).max(1.0)).max(0.0);
    rgb.map(|c| (c as f64 + (255.0 - c as f64) * t).round() as u8)
}

fn true_colour(v: i64) -> [u8; 3] {
    readable([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

fn unit(code: i64) -> &'static str {
    match code {
        1 => "in",
        2 => "ft",
        3 => "mi",
        4 => "mm",
        5 => "cm",
        6 => "m",
        7 => "km",
        8 => "µin",
        9 => "mil",
        10 => "yd",
        13 => "µm",
        14 => "dm",
        _ => "",
    }
}

/// An arc between two points of a polyline, by its bulge: the tangent of a quarter of its angle, positive to the left.
fn bulged(a: P, b: P, bulge: f64) -> Option<Arc> {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    if bulge.abs() < 1e-9 || bulge.abs() > 1e6 || (dx == 0.0 && dy == 0.0) {
        return None;
    }
    // from the middle of the chord to the centre: this many chords, across it
    let off = (1.0 - bulge * bulge) / (4.0 * bulge);
    let centre = [(a[0] + b[0]) / 2.0 - dy * off, (a[1] + b[1]) / 2.0 + dx * off];
    let u = [a[0] - centre[0], a[1] - centre[1]];
    Some(Arc { centre, u, v: [-u[1], u[0]], from: 0.0, sweep: 4.0 * bulge.atan() })
}

/// How many straight pieces an arc in a filled outline is made of (elsewhere it stays an arc).
fn pieces(sweep: f64) -> usize {
    ((sweep.abs() / TAU * 72.0).ceil() as usize).clamp(2, 72)
}

/// A closed polyline's points, its arcs as short lines.
fn outline(points: &[(P, f64)]) -> Vec<P> {
    let mut out = Vec::with_capacity(points.len() + 1);
    for (i, &(a, bulge)) in points.iter().enumerate() {
        if out.len() > OUTLINE_MAX {
            break;
        }
        out.push(a);
        if let Some(arc) = bulged(a, points[(i + 1) % points.len()].0, bulge) {
            let n = pieces(arc.sweep);
            out.extend((1..n).map(|k| arc.point(k, n)));
        }
    }
    out
}

const DEGREE_MAX: usize = 11;

/// Points on a B-spline whose control points have weights, or `None` when its numbers do not fit together.
fn spline(degree: usize, knots: &[f64], control: &[(P, f64)]) -> Option<Vec<P>> {
    let n = control.len();
    if !(1..=DEGREE_MAX).contains(&degree) || n <= degree || knots.len() < n + degree + 1 || knots.windows(2).any(|k| k[1] < k[0]) {
        return None;
    }
    let on = |span: usize, t: f64| -> P {
        // de Boor's algorithm, on (x·w, y·w, w)
        let mut d = [[0.0f64; 3]; DEGREE_MAX + 1];
        for (d, (p, w)) in d.iter_mut().zip(&control[span - degree..=span]) {
            *d = [p[0] * w, p[1] * w, *w];
        }
        for r in 1..=degree {
            for j in (r..=degree).rev() {
                let (lo, hi) = (knots[span - degree + j], knots[span + 1 + j - r]);
                let k = if hi > lo { (t - lo) / (hi - lo) } else { 0.0 };
                for c in 0..3 {
                    d[j][c] = d[j - 1][c] * (1.0 - k) + d[j][c] * k;
                }
            }
        }
        let [x, y, w] = d[degree];
        if w.abs() > 1e-12 { [x / w, y / w] } else { [x, y] }
    };
    let each = (2000 / (n - degree)).clamp(2, 16);
    let mut out = Vec::new();
    let mut end = None;
    for span in degree..n {
        let (a, b) = (knots[span], knots[span + 1]);
        if b > a {
            out.extend((0..each).map(|i| on(span, a + (b - a) * i as f64 / each as f64)));
            end = Some(on(span, b));
        }
    }
    out.push(end?);
    Some(out)
}

/// A HATCH's outlines. A code means something else in every kind of outline, so the groups are read in their order.
fn hatch(groups: &[Group]) -> Vec<Vec<P>> {
    let mut g = groups.iter().skip_while(|g| g.code != 91).skip(1).peekable();
    let mut rings: Vec<Vec<P>> = Vec::new();
    let mut all = 0;
    while let Some(flags) = g.next() {
        // (75, the hatch's style, comes after the last outline)
        if flags.code == 75 || all > OUTLINE_MAX {
            break;
        }
        if flags.code != 92 {
            continue;
        }
        let mut ring: Vec<P> = Vec::new();
        if flags.whole() & 2 != 0 {
            let mut own = Vec::new();
            while let Some(v) = g.next_if(|g| matches!(g.code, 72 | 73 | 93 | 10 | 20 | 42)) {
                own.push(*v);
            }
            ring = outline(&points(&own, 10, 42));
        } else {
            g.next_if(|g| g.code == 93);
            while let Some(kind) = g.next_if(|g| g.code == 72) {
                let mut own = Vec::new();
                while let Some(v) = g.next_if(|g| !matches!(g.code, 72 | 75 | 92 | 97)) {
                    own.push(*v);
                }
                if ring.len() <= OUTLINE_MAX {
                    edge(kind.whole(), &own, &mut ring);
                }
                // (in a spline 97 is the number of the points it was drawn by, not the end of the outline)
                if kind.whole() == 4 && g.next_if(|g| g.code == 97).is_some() {
                    while g.next_if(|g| matches!(g.code, 11 | 21 | 12 | 22 | 13 | 23)).is_some() {}
                }
            }
        }
        if ring.len() > 2 {
            all += ring.len();
            rings.push(ring);
        }
    }
    rings
}

/// One edge of a hatch's outline: a line, an arc, an arc of an ellipse, a spline.
fn edge(kind: i64, own: &[Group], ring: &mut Vec<P>) {
    let f = Fields(own);
    match kind {
        1 => ring.extend([f.point(10), f.point(11)]),
        2 | 3 => {
            let (u, ratio) = if kind == 2 { ([f.number(40, 0.0), 0.0], 1.0) } else { (f.point(11), f.number(40, 1.0)) };
            let (from, to) = (f.number(50, 0.0).to_radians(), f.number(51, 360.0).to_radians());
            let sweep = if to < from { (to - from).rem_euclid(TAU) } else { (to - from).min(TAU) };
            // (clockwise: the angles are counted the other way round)
            let way = if f.whole(73, 1) != 0 { 1.0 } else { -1.0 };
            let arc = Arc { centre: f.point(10), u, v: [-u[1] * ratio, u[0] * ratio], from: from * way, sweep: sweep * way };
            let n = pieces(sweep);
            ring.extend((0..=n).map(|k| arc.point(k, n)));
        }
        4 => {
            let knots: Vec<f64> = own.iter().filter(|g| g.code == 40).map(|g| g.number()).collect();
            let mut control = points(own, 10, 42);
            if f.whole(73, 0) == 0 {
                control.iter_mut().for_each(|c| c.1 = 1.0);
            }
            ring.extend(spline(f.whole(94, 3).max(0) as usize, &knots, &control).unwrap_or_else(|| control.iter().map(|c| c.0).collect()));
        }
        _ => {}
    }
}

/// A POLYLINE while its VERTEX records are read.
struct Polyline {
    layer: u32,
    ink: Ink,
    paper: bool,
    plane: Affine,
    flags: i64,
    mesh: (usize, usize),
    points: Vec<(P, f64)>,
    /// A polyface mesh's faces, as numbers of its points from 1; a negative one starts an edge that is not drawn.
    faces: Vec<[i64; 4]>,
}

impl Polyline {
    fn vertex(&mut self, f: &Fields) {
        let flags = f.whole(70, 0);
        if self.flags & 64 != 0 && flags & 128 != 0 && flags & 64 == 0 {
            if self.faces.len() < SHAPES_MAX {
                self.faces.push([71, 72, 73, 74].map(|c| f.whole(c, 0)));
            }
        } else if (flags & 16 == 0 || self.flags & 16 != 0) && self.points.len() < POINTS_MAX {
            // (16: a point the curve was drawn by, not one on it)
            self.points.push((f.point(10), f.number(42, 0.0)));
        }
    }

    fn finish(self, room: &mut Room, to: &mut Vec<Entity>) {
        let mut put = |s: Shape| room.keep(Entity { layer: self.layer, ink: self.ink, what: What::Shape(s) }, to);
        let closed = self.flags & 1 != 0;
        if self.flags & 64 != 0 {
            let at = |c: i64| self.points.get((c.unsigned_abs() as usize).wrapping_sub(1)).map(|p| p.0);
            for face in &self.faces {
                let corners: Vec<i64> = face.iter().copied().filter(|c| *c != 0).collect();
                for (i, &c) in corners.iter().enumerate() {
                    if let (true, Some(a), Some(b)) = (c > 0, at(c), at(corners[(i + 1) % corners.len()])) {
                        put(Shape::Line(a, b));
                    }
                }
            }
        } else if self.flags & 16 != 0 {
            // a net of m × n points, open or closed each way
            let (m, n) = self.mesh;
            if m > 0 && n > 0 && m * n <= self.points.len() {
                for row in self.points.chunks_exact(n).take(m) {
                    polyline(row, self.flags & 32 != 0, self.plane, &mut put);
                }
                for column in 0..n {
                    let line: Vec<(P, f64)> = (0..m).map(|row| self.points[row * n + column]).collect();
                    polyline(&line, closed, self.plane, &mut put);
                }
            }
        } else {
            polyline(&self.points, closed, self.plane, &mut put);
        }
    }
}

struct Read {
    words: Words,
    layers: Vec<Layer>,
    layer_names: HashMap<Vec<u8>, u32>,
    /// The width factors of the text styles that have one.
    styles: HashMap<Vec<u8>, f64>,
    blocks: HashMap<Vec<u8>, Block>,
    unit: &'static str,
}

impl Read {
    /// The number of a layer; one the file never described is white and shown.
    fn layer(&mut self, name: &[u8]) -> u32 {
        // (names are the same whatever their capitals)
        let name = name.to_ascii_uppercase();
        if let Some(&i) = self.layer_names.get(&name) {
            return i;
        }
        let i = self.layers.len() as u32;
        self.layers.push(Layer { colour: WHITE, off: false, frozen: false, zero: name == b"0" });
        self.layer_names.insert(name, i);
        i
    }

    fn header(&mut self, groups: &[Group]) {
        let (mut version, mut page): (&[u8], &[u8]) = (b"", b"");
        for pair in groups.windows(2) {
            if pair[0].code != 9 {
                continue;
            }
            match pair[0].name() {
                b"$ACADVER" => version = pair[1].name(),
                b"$DWGCODEPAGE" => page = pair[1].name(),
                b"$INSUNITS" => self.unit = unit(pair[1].whole()),
                _ => {}
            }
        }
        self.words = Words { encoding: encoding(version, page) };
    }

    fn describe_layer(&mut self, f: &Fields) {
        let i = self.layer(f.get(2).map_or(b"", |g| g.name()));
        // (a negative colour: the layer is off; bit 1 of its flags: frozen)
        let index = f.whole(62, 7);
        let layer = &mut self.layers[i as usize];
        layer.colour = f.get(420).map_or_else(|| indexed(index.saturating_abs()), |g| true_colour(g.whole()));
        layer.off = index < 0;
        layer.frozen = f.whole(70, 0) & 1 != 0;
    }

    fn describe_style(&mut self, f: &Fields) {
        let wide = f.number(41, 1.0);
        if let (Some(name), true) = (f.get(2), wide > 0.0 && wide != 1.0) {
            self.styles.insert(name.name().to_ascii_uppercase(), wide.clamp(0.01, 100.0));
        }
    }

    /// The shapes of one entity; none for a kind that is not drawn.
    fn entity(&self, name: &[u8], groups: &[Group], put: &mut impl FnMut(What)) {
        // (what follows a 101 is a second object in this one, with numbers of its own: the columns of an MTEXT since 2018)
        let groups = &groups[..groups.iter().position(|g| g.code == 101).unwrap_or(groups.len())];
        let f = Fields(groups);
        if let b"INSERT" | b"DIMENSION" | b"ARC_DIMENSION" | b"LARGE_RADIAL_DIMENSION" | b"ACAD_TABLE" = name {
            if let Some(i) = insert(name, &f) {
                put(What::Insert(Box::new(i)));
            }
            return;
        }
        let mut shape = |s: Shape| put(What::Shape(s));
        let through = |code: i32| Shape::Path(points(groups, code, -1).into_iter().map(|p| p.0).collect());
        match name {
            b"LINE" => shape(Shape::Line(f.point(10), f.point(11))),
            b"POINT" => shape(Shape::Line(f.point(10), f.point(10))),
            b"CIRCLE" | b"ARC" => {
                let r = f.number(40, 0.0);
                let (from, to) = (f.number(50, 0.0).to_radians(), f.number(51, 360.0).to_radians());
                let sweep = (to - from).rem_euclid(TAU);
                let (from, sweep) = if name == b"CIRCLE" || sweep == 0.0 { (0.0, TAU) } else { (from, sweep) };
                let arc = Arc { centre: f.point(10), u: [r, 0.0], v: [0.0, r], from, sweep };
                shape(moved(&Shape::Arc(Box::new(arc)), plane(&f)));
            }
            b"ELLIPSE" => {
                let (u, ratio) = (f.point(11), f.number(40, 1.0) * if f.number(230, 1.0) < 0.0 { -1.0 } else { 1.0 });
                let (from, to) = (f.number(41, 0.0), f.number(42, TAU));
                // (a whole ellipse ends where it starts, give or take the last digit written)
                let sweep = (to - from).rem_euclid(TAU);
                let sweep = if (1e-9..TAU - 1e-9).contains(&sweep) { sweep } else { TAU };
                shape(Shape::Arc(Box::new(Arc { centre: f.point(10), u, v: [-u[1] * ratio, u[0] * ratio], from, sweep })));
            }
            b"LWPOLYLINE" => polyline(&points(groups, 10, 42), f.whole(70, 0) & 1 != 0, plane(&f), &mut shape),
            b"SPLINE" => {
                let numbers = |code: i32| -> Vec<f64> { groups.iter().filter(|g| g.code == code).map(|g| g.number()).collect() };
                let weights = numbers(41);
                let mut control = points(groups, 10, -1);
                for (i, c) in control.iter_mut().enumerate() {
                    c.1 = weights.get(i).copied().unwrap_or(1.0);
                }
                // (without control points: straight through the points it was drawn by)
                let curve = spline(f.whole(71, 3).max(0) as usize, &numbers(40), &control);
                shape(curve.map_or_else(|| through(if control.is_empty() { 11 } else { 10 }), Shape::Path));
            }
            b"LEADER" => shape(through(10)),
            b"MLINE" => shape(through(11)),
            b"SOLID" | b"TRACE" => {
                // (the last two corners are given crosswise)
                let third = f.point(12);
                let fourth = if f.get(13).is_some() { f.point(13) } else { third };
                shape(moved(&Shape::Fill(vec![vec![f.point(10), f.point(11), fourth, third]], 255), plane(&f)));
            }
            b"3DFACE" => {
                let third = f.point(12);
                let corners = [f.point(10), f.point(11), third, if f.get(13).is_some() { f.point(13) } else { third }];
                let hidden = f.whole(70, 0);
                for i in 0..4 {
                    let (a, b) = (corners[i], corners[(i + 1) % 4]);
                    if hidden & (1 << i) == 0 && a != b {
                        shape(Shape::Line(a, b));
                    }
                }
            }
            b"HATCH" => {
                let tint = if f.whole(70, 0) & 1 != 0 { 255 } else { 60 };
                shape(moved(&Shape::Fill(hatch(groups), tint), plane(&f)));
            }
            // (an attribute can be a hidden one)
            b"ATTRIB" if f.whole(70, 0) & 1 != 0 => {}
            b"TEXT" | b"ATTRIB" => {
                if let Some(t) = self.text(&f) {
                    shape(moved(&Shape::Text(Box::new(t)), plane(&f)));
                }
            }
            b"MTEXT" => {
                if let Some(t) = self.mtext(groups, &f) {
                    shape(Shape::Text(Box::new(t)));
                }
            }
            b"MULTILEADER" | b"MLEADER" => self.callout(groups, &mut shape),
            _ => {}
        }
    }

    fn text(&self, f: &Fields) -> Option<Text> {
        let words = self.words.line(f.get(1)?.text());
        let h = f.number(40, 1.0).abs();
        if words.trim().is_empty() || h == 0.0 {
            return None;
        }
        // (an ATTRIB has its vertical place in 74, a TEXT in 73)
        let (across, up) = (f.whole(72, 0), f.whole(if f.get(74).is_some() { 74 } else { 73 }, 0));
        let (first, second) = (f.point(10), f.point(11));
        let has_second = f.get(11).is_some();
        let mut at = if (across != 0 || up != 0) && has_second { second } else { first };
        let mut turn = Affine::turn(f.number(50, 0.0));
        let mut wide = f.number(41, 1.0);
        let mut fit = 0.0;
        if matches!(across, 3 | 5) && has_second {
            // stretched from the first point to the second
            let d = [second[0] - first[0], second[1] - first[1]];
            (at, wide, fit) = (first, 1.0, d[0].hypot(d[1]) / h);
            turn = Affine::turn(d[1].atan2(d[0]).to_degrees());
        }
        let wide = if wide > 0.0 { wide } else { 1.0 };
        // (written backwards, upside down)
        let mirror = f.whole(71, 0);
        let (sx, sy) = (if mirror & 2 != 0 { -h } else { h }, if mirror & 4 != 0 { -h } else { h });
        Some(Text {
            at,
            along: turn.dir([sx * wide, 0.0]),
            up: turn.dir([0.0, sy]),
            lines: vec![words],
            across: match across {
                1 | 4 => 0.5,
                2 => 1.0,
                _ => 0.0,
            },
            height: match (up, across) {
                (_, 4) | (2, _) => Some(0.5),
                (3, _) => Some(1.0),
                (1, _) => Some(0.0),
                _ => None,
            },
            wrap: 0.0,
            fit,
            evenly: across == 3,
            spacing: 1.0,
        })
    }

    fn mtext(&self, groups: &[Group], f: &Fields) -> Option<Text> {
        // (a long text comes in pieces: the 3 groups in their order, then the 1 group)
        let mut words = Vec::new();
        for g in groups.iter().filter(|g| g.code == 3).chain(groups.iter().filter(|g| g.code == 1)) {
            words.extend_from_slice(g.text());
            if words.len() > WORDS_MAX {
                break;
            }
        }
        let lines = self.words.lines(&words);
        let h = f.number(40, 1.0).abs();
        if h == 0.0 || lines.iter().all(|l| l.trim().is_empty()) {
            return None;
        }
        // its direction, or its angle
        let turn = f.get(11).map_or_else(|| f.number(50, 0.0), |x| f.number(21, 0.0).atan2(x.number()).to_degrees());
        let turn = Affine::turn(turn);
        // (it has no width factor of its own as a TEXT has: its style's)
        let wide = f.get(7).and_then(|g| self.styles.get(&g.name().to_ascii_uppercase())).copied().unwrap_or(1.0);
        let place = f.whole(71, 1).clamp(1, 9) - 1;
        Some(Text {
            at: f.point(10),
            along: turn.dir([h * wide, 0.0]),
            up: turn.dir([0.0, h]),
            lines,
            across: (place % 3) as f64 / 2.0,
            height: Some(1.0 - (place / 3) as f64 / 2.0),
            wrap: f.number(41, 0.0).max(0.0) / (h * wide),
            fit: 0.0,
            evenly: false,
            // (the reference's "single" line distance: 5/3 of a capital's height)
            spacing: 5.0 / 3.0 * f.number(44, 1.0).clamp(0.25, 4.0),
        })
    }

    /// Words with lines from them to what they are about. The words come first, then each leader (after a 302) with the point its
    /// lines meet at, and in it each line (from a 304 to a 305). A block in place of the words is not drawn, nor are arrowheads.
    fn callout(&self, groups: &[Group], shape: &mut impl FnMut(Shape)) {
        let until = |groups: &[Group], code: i32| groups.iter().position(|g| g.code == code).unwrap_or(groups.len());
        let (content, leaders) = groups.split_at(until(groups, 302));
        let f = Fields(content);
        let h = f.number(41, 0.0).abs();
        let lines = f.get(304).map_or_else(Vec::new, |g| self.words.lines(g.text()));
        if h > 0.0 && lines.iter().any(|l| !l.trim().is_empty()) {
            let d = f.point(13);
            let turn = Affine::turn(if d == [0.0, 0.0] { 0.0 } else { d[1].atan2(d[0]).to_degrees() });
            shape(Shape::Text(Box::new(Text {
                at: f.point(12),
                along: turn.dir([h, 0.0]),
                up: turn.dir([0.0, h]),
                lines,
                across: (f.whole(171, 1).clamp(1, 3) - 1) as f64 / 2.0,
                height: Some(1.0),
                wrap: f.number(43, 0.0).max(0.0) / h,
                fit: 0.0,
                evenly: false,
                spacing: 5.0 / 3.0 * f.number(45, 1.0).clamp(0.25, 4.0),
            })));
        }
        // (after the last leader: a callout can be set to have no lines)
        if Fields(&groups[until(groups, 301)..]).whole(170, 1) == 0 {
            return;
        }
        for leader in leaders.split(|g| g.code == 302) {
            let (head, rest) = leader.split_at(until(leader, 304));
            let head = Fields(head);
            let mut end = Vec::new();
            if head.get(10).is_some() {
                let (at, way, long) = (head.point(10), head.point(11), head.number(40, 0.0));
                end.push(at);
                if head.whole(291, 0) != 0 {
                    end.push([at[0] + way[0] * long, at[1] + way[1] * long]);
                }
            }
            for line in rest.split(|g| g.code == 304).skip(1) {
                let line = points(&line[..until(line, 305)], 10, -1);
                shape(Shape::Path(line.into_iter().map(|p| p.0).chain(end.iter().copied()).collect()));
            }
        }
    }
}

/// A block put in its place. A dimension and a table come with their picture as a block, a dimension's already in its place.
fn insert(name: &[u8], f: &Fields) -> Option<Insert> {
    let block = f.get(2)?.name().to_ascii_uppercase();
    let mut i = Insert { block, place: Affine::ID, columns: 1, rows: 1, step: [0.0, 0.0] };
    if name == b"INSERT" || name == b"ACAD_TABLE" {
        let at = f.point(10);
        i.place = plane(f).after(Affine::shift(at[0], at[1]));
    }
    if name == b"INSERT" {
        let scale = |code| Some(f.number(code, 1.0)).filter(|s| *s != 0.0).unwrap_or(1.0);
        let (sx, sy) = (scale(41), scale(42));
        i.place = i.place.after(Affine::turn(f.number(50, 0.0))).after(Affine::scale(sx, sy));
        i.columns = f.whole(70, 1).clamp(1, INSERTS_MAX as i64) as usize;
        i.rows = f.whole(71, 1).clamp(1, INSERTS_MAX as i64) as usize;
        // (the steps between copies are not scaled with the block: its scale is taken out of them here)
        i.step = [f.number(44, 0.0) / sx, f.number(45, 0.0) / sy];
    }
    Some(i)
}

/// A polyline as one path when all of it is straight, else as its lines and arcs.
fn polyline(points: &[(P, f64)], closed: bool, plane: Affine, shape: &mut impl FnMut(Shape)) {
    if points.iter().all(|p| p.1 == 0.0) {
        let mut path: Vec<P> = points.iter().map(|p| plane.at(p.0)).collect();
        if closed && path.len() > 2 {
            path.push(path[0]);
        }
        return shape(Shape::Path(path));
    }
    for (i, &(a, bulge)) in points.iter().enumerate() {
        let Some(&(b, _)) = points.get(i + 1).or(if closed { points.first() } else { None }) else { break };
        let piece = bulged(a, b, bulge).map_or(Shape::Line(a, b), |arc| Shape::Arc(Box::new(arc)));
        shape(moved(&piece, plane));
    }
}

fn moved(s: &Shape, m: Affine) -> Shape {
    match s {
        Shape::Line(a, b) => Shape::Line(m.at(*a), m.at(*b)),
        Shape::Path(p) => Shape::Path(p.iter().map(|p| m.at(*p)).collect()),
        Shape::Arc(a) => Shape::Arc(Box::new(Arc { centre: m.at(a.centre), u: m.dir(a.u), v: m.dir(a.v), ..(**a).clone() })),
        Shape::Fill(rings, tint) => Shape::Fill(rings.iter().map(|r| r.iter().map(|p| m.at(*p)).collect()).collect(), *tint),
        Shape::Text(t) => Shape::Text(Box::new(Text { at: m.at(t.at), along: m.dir(t.along), up: m.dir(t.up), ..(**t).clone() })),
    }
}

/// Puts the shapes in their places, blocks inside blocks included, up to the most a drawing may have.
struct Placing<'r> {
    read: &'r Read,
    stop: &'r dyn Fn() -> bool,
    items: Vec<Item>,
    points: usize,
    inserts: usize,
    steps: usize,
}

impl Placing<'_> {
    fn full(&self) -> bool {
        self.items.len() >= SHAPES_MAX || self.points >= POINTS_MAX || self.inserts >= INSERTS_MAX || self.steps >= STEPS_MAX || (self.stop)()
    }

    /// `on` and `ink`: the layer and the colour of the block these entities are in.
    fn place(&mut self, entities: &[Entity], m: Affine, on: Option<Layer>, ink: [u8; 3], depth: usize) {
        for e in entities {
            if self.full() {
                return;
            }
            self.steps += 1;
            let own = self.read.layers[e.layer as usize];
            let layer = on.filter(|_| own.zero).unwrap_or(own);
            if layer.frozen || (layer.off && matches!(e.what, What::Shape(_))) {
                continue;
            }
            let colour = match e.ink {
                Ink::ByLayer => layer.colour,
                Ink::ByBlock => ink,
                Ink::Is(c) => c,
            };
            match &e.what {
                What::Shape(s) => {
                    self.points += match s {
                        Shape::Path(p) => p.len(),
                        Shape::Fill(rings, _) => rings.iter().map(Vec::len).sum(),
                        // (letters are drawn from a copy of the text in every place it has)
                        Shape::Text(t) => t.lines.len() + t.lines.iter().map(String::len).sum::<usize>() / 8,
                        _ => 0,
                    };
                    self.items.push(Item { colour, shape: moved(s, m) });
                }
                What::Insert(i) => {
                    let Some(block) = self.read.blocks.get(&i.block) else { continue };
                    if depth >= DEPTH_MAX || block.entities.is_empty() {
                        continue;
                    }
                    for row in 0..i.rows {
                        for column in 0..i.columns {
                            if self.full() {
                                return;
                            }
                            self.inserts += 1;
                            let step = Affine::shift(column as f64 * i.step[0] - block.base[0], row as f64 * i.step[1] - block.base[1]);
                            self.place(&block.entities, m.after(i.place).after(step), Some(layer), colour, depth + 1);
                        }
                    }
                }
            }
        }
    }
}

/// The drawing in a DXF file's bytes; `None` when there is nothing in it to draw, or `stop` said so.
pub fn read(bytes: &[u8], stop: &dyn Fn() -> bool) -> Option<Drawing> {
    let mut r = Reader::new(bytes);
    let mut read = Read {
        words: Words { encoding: encoding_rs::WINDOWS_1252 },
        layers: Vec::new(),
        layer_names: HashMap::new(),
        styles: HashMap::new(),
        blocks: HashMap::new(),
        unit: "",
    };
    // the drawing itself, and what is on its printed sheets
    let (mut model, mut paper): (Vec<Entity>, Vec<Entity>) = (Vec::new(), Vec::new());
    let mut section: &[u8] = b"";
    let mut block: Option<(Vec<u8>, Block)> = None;
    let mut poly: Option<Polyline> = None;
    let mut groups = Vec::new();
    let mut room = Room(KEPT_MAX);
    while let Some(name) = r.record(&mut groups) {
        if room.0 == 0 || read.layers.len() + read.blocks.len() + read.styles.len() > NAMES_MAX || stop() {
            break;
        }
        let f = Fields(&groups);
        if name == b"VERTEX" {
            if let Some(p) = &mut poly {
                p.vertex(&f);
            }
            continue;
        }
        if let Some(p) = poly.take() {
            match &mut block {
                Some((_, b)) => p.finish(&mut room, &mut b.entities),
                None if p.paper => p.finish(&mut room, &mut paper),
                None => p.finish(&mut room, &mut model),
            }
        }
        match (section, name) {
            (_, b"SECTION") => {
                section = f.get(2).map_or(b"", |g| g.name());
                if section == b"HEADER" {
                    read.header(&groups);
                }
            }
            (_, b"ENDSEC") => section = b"",
            (_, b"EOF") => break,
            (b"TABLES", b"LAYER") => read.describe_layer(&f),
            (b"TABLES", b"STYLE") => read.describe_style(&f),
            (b"BLOCKS", b"BLOCK") => {
                let name = f.get(2).map_or(b"".as_slice(), |g| g.name()).to_ascii_uppercase();
                block = Some((name, Block { base: f.point(10), entities: Vec::new() }));
            }
            (b"BLOCKS", b"ENDBLK") => {
                if let Some((name, b)) = block.take() {
                    read.blocks.insert(name, b);
                }
            }
            // (invisible)
            (b"BLOCKS" | b"ENTITIES", _) if f.whole(60, 0) & 1 != 0 => {}
            (b"BLOCKS" | b"ENTITIES", _) => {
                let layer = read.layer(f.get(8).map_or(b"0", |g| g.name()));
                let ink = match (f.get(420), f.whole(62, 256)) {
                    (Some(c), _) => Ink::Is(true_colour(c.whole())),
                    (None, 0) => Ink::ByBlock,
                    (None, 256) => Ink::ByLayer,
                    (None, i) => Ink::Is(indexed(i.saturating_abs())),
                };
                let on_paper = f.whole(67, 0) == 1;
                if name == b"POLYLINE" {
                    let side = |code| f.whole(code, 0).clamp(0, 1 << 15) as usize;
                    let flags = f.whole(70, 0);
                    // (8, 16, 64: its points are in space, not on a plane of its own)
                    let plane = if flags & (8 | 16 | 64) != 0 { Affine::ID } else { plane(&f) };
                    poly = Some(Polyline { layer, ink, paper: on_paper, plane, flags, mesh: (side(71), side(72)), points: Vec::new(), faces: Vec::new() });
                    continue;
                }
                let to = match &mut block {
                    Some((_, b)) => &mut b.entities,
                    // (between two blocks there is nothing to draw)
                    None if section == b"BLOCKS" => continue,
                    None if on_paper => &mut paper,
                    None => &mut model,
                };
                read.entity(name, &groups, &mut |what| room.keep(Entity { layer, ink, what }, to));
            }
            _ => {}
        }
    }
    // (a file cut short in the middle of a polyline: what there is of it)
    if let Some(p) = poly {
        p.finish(&mut room, &mut model);
    }
    for entities in [model, paper] {
        let mut placing = Placing { read: &read, stop, items: Vec::new(), points: 0, inserts: 0, steps: 0 };
        placing.place(&entities, Affine::ID, None, WHITE, 0);
        if stop() {
            return None;
        }
        if let Some(drawing) = sheet(placing.items, &read) {
            return Some(drawing);
        }
    }
    None
}

/// The items with the sheet they are on: what they take up, and a margin.
fn sheet(mut items: Vec<Item>, read: &Read) -> Option<Drawing> {
    let mut all = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    items.retain(|i| {
        let Some(b) = draw::bounds(&i.shape).filter(|b| b.iter().all(|v| v.abs() < FAR)) else { return false };
        all = [all[0].min(b[0]), all[1].min(b[1]), all[2].max(b[2]), all[3].max(b[3])];
        true
    });
    if items.is_empty() {
        return None;
    }
    let size = (all[2] - all[0], all[3] - all[1]);
    // (one lone point still gets a sheet, of a size that counts next to its coordinates)
    let far = all.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    let long = if size.0.max(size.1) > 0.0 { size.0.max(size.1) } else { 1.0 }.max(far * 1e-12);
    // (and one long line gets a sheet that is no thread)
    let half = |s: f64| s.max(long / 5.0) / 2.0 + long * 0.02;
    let middle = [(all[0] + all[2]) / 2.0, (all[1] + all[3]) / 2.0];
    let (w, h) = (half(size.0), half(size.1));
    Some(Drawing { items, sheet: [middle[0] - w, middle[1] - h, middle[0] + w, middle[1] + h], size, unit: read.unit, layers: read.layers.len() })
}
