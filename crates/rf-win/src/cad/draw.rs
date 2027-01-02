//! Paints a drawing, or a part of it, on a dark sheet: the colours of a drawing are chosen for one (yellow and cyan lines are lost
//! on white).
//!
//! Every line is one pixel wide at any size, and everything is cut to the sheet before it reaches the rasteriser, so a drawing
//! zoomed far in costs no more than what is seen of it.

use resvg::tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, PremultipliedColorU8, Stroke, Transform};

use super::{Affine, Arc, Drawing, P, Shape, Text, glyphs};
use crate::thumbs::Bgra;

const SHEET: [u8; 3] = [33, 40, 48];
/// Letters lower than this many pixels are a line where the words are.
const READABLE: f64 = 2.5;
/// How far outside the sheet lines are cut, so that their ends are not seen.
const EDGE: f64 = 4.0;
/// Lines gathered for one call of the rasteriser.
const BATCH: usize = 1 << 14;

/// The box around a shape (left, bottom, right, top); a text's by a guess of its width. `None` without a point,
/// or with one that is nowhere.
pub fn bounds(shape: &Shape) -> Option<[f64; 4]> {
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    let mut whole = true;
    let mut add = |p: P| {
        // (min and max pass over what is not a number)
        whole &= p[0].is_finite() && p[1].is_finite();
        b = [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])];
    };
    match shape {
        Shape::Line(p, q) => [*p, *q].into_iter().for_each(add),
        Shape::Path(points) => points.iter().copied().for_each(add),
        Shape::Arc(a) => (0..=32).for_each(|i| add(a.point(i, 32))),
        Shape::Fill(rings, _) => rings.iter().flatten().copied().for_each(add),
        Shape::Text(t) => {
            let long = t.lines.iter().map(|l| l.chars().count()).max().unwrap_or(0) as f64 * 0.85;
            let long = if t.fit > 0.0 { t.fit } else if t.wrap > 0.0 { long.min(t.wrap) } else { long };
            let high = 1.0 + (t.lines.len().max(1) - 1) as f64 * t.spacing;
            let (x, y) = (-long * t.across, -high * t.height.unwrap_or(0.0));
            [(x, y), (x + long, y), (x, y + high), (x + long, y + high)].into_iter().for_each(|(x, y)| add(t.point(x, y)));
        }
    }
    (whole && b[0] <= b[2]).then_some(b)
}

impl Text {
    /// The place `x` along the text and `y` up from it, in capital heights.
    fn point(&self, x: f64, y: f64) -> P {
        [self.at[0] + x * self.along[0] + y * self.up[0], self.at[1] + x * self.along[1] + y * self.up[1]]
    }
}

impl Drawing {
    /// Paints `part` of the sheet (left, top, right, bottom, each from 0 to 1 of the whole) on `w` × `h` pixels, the sheet turned
    /// clockwise by this many quarters first. `None` once `stop` says so.
    pub fn draw(&self, part: [f64; 4], quarters: u8, w: u32, h: u32, stop: &dyn Fn() -> bool) -> Option<Bgra> {
        let [left, bottom, right, top] = self.sheet;
        let whole = Affine([1.0 / (right - left), 0.0, 0.0, -1.0 / (top - bottom), -left / (right - left), top / (top - bottom)]);
        let turned = Affine(match quarters % 4 {
            1 => [0.0, 1.0, -1.0, 0.0, 1.0, 0.0],
            2 => [-1.0, 0.0, 0.0, -1.0, 1.0, 1.0],
            3 => [0.0, -1.0, 1.0, 0.0, 0.0, 1.0],
            _ => Affine::ID.0,
        });
        let (kx, ky) = (w as f64 / (part[2] - part[0]), h as f64 / (part[3] - part[1]));
        let to = Affine([kx, 0.0, 0.0, ky, -part[0] * kx, -part[1] * ky]).after(turned).after(whole);
        if to.0.iter().any(|v| !v.is_finite()) {
            return None;
        }
        let mut brush = Brush {
            sheet: Pixmap::new(w, h)?,
            w: w as f64,
            h: h as f64,
            colour: SHEET,
            lines: PathBuilder::new(),
            pen: None,
            letters: PathBuilder::new(),
        };
        // (the colours are given to the brush with red and blue changed places, so the pixels come out as Windows wants them)
        brush.sheet.fill(Color::from_rgba8(SHEET[2], SHEET[1], SHEET[0], 255));
        // filled areas under everything else: a hatch is often stored after the lines and the words on it
        for i in &self.items {
            if stop() {
                return None;
            }
            if let Shape::Fill(rings, tint) = &i.shape {
                brush.area(rings, to, i.colour, *tint);
            }
        }
        for i in &self.items {
            if stop() {
                return None;
            }
            brush.take(i.colour);
            match &i.shape {
                Shape::Line(a, b) => brush.path([to.at(*a), to.at(*b)].into_iter()),
                Shape::Path(points) => brush.path(points.iter().map(|p| to.at(*p))),
                Shape::Arc(a) => brush.arc(&Arc { centre: to.at(a.centre), u: to.dir(a.u), v: to.dir(a.v), ..(**a).clone() }),
                Shape::Fill(..) => {}
                Shape::Text(t) => {
                    if bounds(&i.shape).is_some_and(|b| brush.sees(b, to)) {
                        brush.text(t, to);
                    }
                }
            }
        }
        brush.flush();
        Some(Bgra { width: w, height: h, data: brush.sheet.take() })
    }
}

struct Brush {
    sheet: Pixmap,
    w: f64,
    h: f64,
    colour: [u8; 3],
    lines: PathBuilder,
    /// Where the last line ended, so that the next one goes on from there.
    pen: Option<(f32, f32)>,
    letters: PathBuilder,
}

impl Brush {
    fn paint(&self, alpha: u8) -> Paint<'static> {
        let mut paint = Paint::default();
        paint.set_color_rgba8(self.colour[2], self.colour[1], self.colour[0], alpha);
        paint
    }

    fn take(&mut self, colour: [u8; 3]) {
        if self.colour != colour {
            self.flush();
            self.colour = colour;
        }
    }

    fn flush(&mut self) {
        self.pen = None;
        let paint = self.paint(255);
        if let Some(path) = std::mem::replace(&mut self.lines, PathBuilder::new()).finish() {
            self.sheet.stroke_path(&path, &paint, &Stroke::default(), Transform::identity(), None);
        }
        if let Some(path) = std::mem::replace(&mut self.letters, PathBuilder::new()).finish() {
            self.sheet.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
        }
    }

    /// Whether any of a box of the drawing is on the sheet.
    fn sees(&self, b: [f64; 4], to: Affine) -> bool {
        let c = [[b[0], b[1]], [b[2], b[1]], [b[0], b[3]], [b[2], b[3]]].map(|p| to.at(p));
        let beyond = |axis: usize, edge: f64| c.iter().all(|p| p[axis] < 0.0) || c.iter().all(|p| p[axis] > edge);
        !beyond(0, self.w) && !beyond(1, self.h)
    }

    /// What is smaller than a pixel: a dot.
    fn dot(&mut self, p: P) {
        if p[0] >= 0.0 && p[1] >= 0.0 && p[0] < self.w && p[1] < self.h {
            let at = p[1] as usize * self.sheet.width() as usize + p[0] as usize;
            let c = self.colour;
            if let (Some(px), Some(c)) = (self.sheet.pixels_mut().get_mut(at), PremultipliedColorU8::from_rgba(c[2], c[1], c[0], 255)) {
                *px = c;
            }
        }
    }

    /// The part of a line that is on the sheet.
    fn line(&mut self, a: P, b: P) {
        let d = [b[0] - a[0], b[1] - a[1]];
        let (mut from, mut to) = (0.0f64, 1.0f64);
        for (way, room) in [(-d[0], a[0] + EDGE), (d[0], self.w + EDGE - a[0]), (-d[1], a[1] + EDGE), (d[1], self.h + EDGE - a[1])] {
            if way == 0.0 {
                if room < 0.0 {
                    return;
                }
            } else if way < 0.0 {
                from = from.max(room / way);
            } else {
                to = to.min(room / way);
            }
        }
        if !(from <= to) || a.iter().chain(&d).any(|v| !v.is_finite()) {
            return;
        }
        let at = |t: f64| ((a[0] + d[0] * t) as f32, (a[1] + d[1] * t) as f32);
        let (p, q) = (at(from), at(to));
        if self.pen != Some(p) {
            if self.lines.len() > BATCH {
                self.flush();
            }
            self.lines.move_to(p.0, p.1);
        }
        self.lines.line_to(q.0, q.1);
        self.pen = Some(q);
    }

    /// Lines from point to point; steps too small to see are taken together.
    fn path(&mut self, mut points: impl Iterator<Item = P>) {
        let Some(first) = points.next() else { return };
        let (mut last, mut behind, mut drawn) = (first, None, false);
        for p in points {
            if (p[0] - last[0]).abs() + (p[1] - last[1]).abs() < 0.5 {
                behind = Some(p);
                continue;
            }
            self.line(last, p);
            (last, behind, drawn) = (p, None, true);
        }
        match behind {
            Some(p) if drawn => self.line(last, p),
            _ if !drawn => self.dot(first),
            _ => {}
        }
    }

    fn arc(&mut self, a: &Arc) {
        let r = a.u[0].hypot(a.u[1]) + a.v[0].hypot(a.v[1]);
        let [x, y] = a.centre;
        if !(x + r >= 0.0 && y + r >= 0.0 && x - r <= self.w && y - r <= self.h) {
            return;
        }
        // as many pieces as keep them within a fifth of a pixel of the curve
        let n = (a.sweep.abs() / (1.6 / r.max(0.1)).sqrt()).ceil().clamp(2.0, 8192.0) as usize;
        self.path((0..=n).map(|i| a.point(i, n)));
    }

    fn area(&mut self, rings: &[Vec<P>], to: Affine, colour: [u8; 3], tint: u8) {
        self.colour = colour;
        let mut path = PathBuilder::new();
        let mut around: Option<[f64; 4]> = None;
        for ring in rings {
            let ring = self.cut(ring.iter().map(|p| to.at(*p)).collect());
            if ring.len() < 3 {
                continue;
            }
            for (i, p) in ring.iter().enumerate() {
                let b = around.unwrap_or([p[0], p[1], p[0], p[1]]);
                around = Some([b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]);
                if i == 0 { path.move_to(p[0] as f32, p[1] as f32) } else { path.line_to(p[0] as f32, p[1] as f32) }
            }
            path.close();
        }
        let Some(b) = around else { return };
        if b[2] - b[0] < 1.0 && b[3] - b[1] < 1.0 {
            return self.dot([b[0], b[1]]);
        }
        if let Some(path) = path.finish() {
            self.sheet.fill_path(&path, &self.paint(tint), FillRule::EvenOdd, Transform::identity(), None);
        }
    }

    /// A closed outline cut to the sheet, side by side (Sutherland and Hodgman).
    fn cut(&self, mut ring: Vec<P>) -> Vec<P> {
        for (axis, edge, way) in [(0, -EDGE, 1.0), (0, self.w + EDGE, -1.0), (1, -EDGE, 1.0), (1, self.h + EDGE, -1.0)] {
            let inside = |p: &P| (p[axis] - edge) * way >= 0.0;
            if ring.iter().all(inside) {
                continue;
            }
            let mut out = Vec::with_capacity(ring.len() + 4);
            for (i, b) in ring.iter().enumerate() {
                let a = &ring[(i + ring.len() - 1) % ring.len()];
                if inside(a) != inside(b) {
                    let t = (edge - a[axis]) / (b[axis] - a[axis]);
                    let mut p = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
                    p[axis] = edge;
                    out.push(p);
                }
                if inside(b) {
                    out.push(*b);
                }
            }
            ring = out;
        }
        ring
    }

    fn text(&mut self, t: &Text, to: Affine) {
        let t = &Text { at: to.at(t.at), along: to.dir(t.along), up: to.dir(t.up), ..t.clone() };
        let high = t.up[0].hypot(t.up[1]);
        let small = !(high >= READABLE);
        let first = |lines: usize| t.height.map_or(0.0, |h| (1.0 + (lines - 1) as f64 * t.spacing) * (1.0 - h) - 1.0);
        if small {
            // (without asking for the letters: a sheet full of small print is the slowest thing to draw)
            let y = first(t.lines.len().max(1));
            for (i, line) in t.lines.iter().enumerate() {
                let long = if t.fit > 0.0 { t.fit } else { line.trim_end().chars().count() as f64 * 0.8 };
                let long = if t.wrap > 0.0 { long.min(t.wrap) } else { long };
                let y = y - i as f64 * t.spacing + 0.5;
                if long > 0.0 {
                    self.path([t.point(-long * t.across, y), t.point(long * (1.0 - t.across), y)].into_iter());
                }
            }
            return;
        }
        // (the words are not needed below: what is left of the text is copied for each of its lines)
        let words = t;
        let t = &Text { at: words.at, along: words.along, up: words.up, lines: Vec::new(), ..*words };
        let mut lines = Vec::new();
        for line in &words.lines {
            broken(glyphs::of(line), t.wrap, &mut lines);
        }
        let mut y = first(lines.len().max(1));
        for (line, long) in &lines {
            let squeeze = if t.fit > 0.0 && *long > 0.0 { t.fit / long } else { 1.0 };
            let mut x = -long * squeeze * t.across;
            let t = &if t.evenly { Text { up: t.up.map(|v| v * squeeze), lines: Vec::new(), ..*t } } else { Text { lines: Vec::new(), ..*t } };
            for g in line {
                self.letter(t, g, x, y, squeeze);
                x += g.advance * squeeze;
            }
            y -= t.spacing;
        }
    }

    fn letter(&mut self, t: &Text, g: &glyphs::Glyph, x: f64, y: f64, squeeze: f64) {
        // (a letter reaches a little out of its own box: twice the box, to be sure)
        let near = [(x - 1.0, y - 1.0), (x + 3.0, y - 1.0), (x - 1.0, y + 2.0), (x + 3.0, y + 2.0)].map(|(x, y)| t.point(x, y));
        let beyond = |axis: usize, edge: f64| near.iter().all(|p| p[axis] < 0.0) || near.iter().all(|p| p[axis] > edge);
        if g.outline.is_empty() || beyond(0, self.w) || beyond(1, self.h) || near.iter().flatten().any(|v| !(v.abs() < 1e6)) {
            return;
        }
        if self.letters.len() > BATCH {
            self.flush();
        }
        let at = |p: [f32; 2]| {
            let p = t.point(x + p[0] as f64 * squeeze, y + p[1] as f64);
            (p[0] as f32, p[1] as f32)
        };
        use glyphs::Step;
        for step in &g.outline {
            match *step {
                Step::Start(p) => {
                    let p = at(p);
                    self.letters.move_to(p.0, p.1);
                }
                Step::Line(p) => {
                    let p = at(p);
                    self.letters.line_to(p.0, p.1);
                }
                Step::Curve(c, p) => {
                    let (c, p) = (at(c), at(p));
                    self.letters.quad_to(c.0, c.1, p.0, p.1);
                }
                Step::Close => self.letters.close(),
            }
        }
    }
}

type Letters = Vec<std::sync::Arc<glyphs::Glyph>>;

/// A line of letters broken between words where it gets longer than `wrap`, each part with its length (without the spaces at its end:
/// they do not move a line that ends at the right).
fn broken(letters: Letters, wrap: f64, out: &mut Vec<(Letters, f64)>) {
    let long = |l: &[std::sync::Arc<glyphs::Glyph>]| {
        let end = l.iter().rposition(|g| !g.space).map_or(0, |i| i + 1);
        l[..end].iter().map(|g| g.advance).sum::<f64>()
    };
    let whole = long(&letters);
    if wrap <= 0.0 || whole <= wrap * 1.01 {
        return out.push((letters, whole));
    }
    let (mut start, mut space, mut x) = (0, None, 0.0);
    for (i, g) in letters.iter().enumerate() {
        if g.space {
            space = Some(i);
        } else if x + g.advance > wrap * 1.01
            && let Some(s) = space.take()
        {
            out.push((letters[start..s].to_vec(), long(&letters[start..s])));
            start = s + 1;
            x = long(&letters[start..i]);
        }
        x += g.advance;
    }
    out.push((letters[start..].to_vec(), long(&letters[start..])));
}
