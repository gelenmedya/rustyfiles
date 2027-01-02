//! A DXF drawing's picture, read and drawn from the file itself: Windows has no thumbnail provider or preview handler for DXF, so
//! without a CAD program installed such a file was a type icon in the list and its raw text in DirectLook (issue 1848).
//!
//! - `reader` takes the file apart into its groups (a number and a value), text or binary.
//! - `dxf` makes the drawing out of them: entities, layers, blocks.
//! - `draw` paints any part of it at any size, so that DirectLook can draw it again when it is zoomed.
//! - `glyphs` has the outlines of the letters, `words` what is written in the file for them.
//!
//! A drawing comes from anywhere, and a release build ends on a panic: every number read is checked, and what a file can ask
//! for (its size, its points, blocks inside blocks) is bounded. Reading and painting ask `stop` as they go, so that a drawing nobody
//! looks at any more is let go of.
//!
//! Not drawn: dashes (a dashed line is drawn whole), line weights, hatch patterns (their area is tinted), arrowheads of leaders,
//! solids kept as ACIS data, endless lines (XLINE, RAY), pictures and drawings outside the file. A block cut to a frame is drawn
//! whole. A drawing in three dimensions is seen from above.
//!
//! A DWG file's drawing is not read, only the picture saved in it: see `design.rs`.

use std::path::Path;

use anyhow::Context as _;

mod draw;
mod dxf;
mod glyphs;
mod reader;
mod words;

use crate::thumbs::Bgra;

/// The largest file opened for viewing. The file is read whole; its drawing takes about as much memory again.
const FILE_MAX: u64 = 256 << 20;
/// The largest file a thumbnail is made of: that runs for every row of a folder nobody clicked in.
const THUMBNAIL_FILE_MAX: u64 = 64 << 20;

/// A point of the drawing, y going up.
type P = [f64; 2];

/// x' = m0·x + m2·y + m4, y' = m1·x + m3·y + m5.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Affine([f64; 6]);

impl Affine {
    const ID: Affine = Affine([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    fn shift(x: f64, y: f64) -> Affine {
        Affine([1.0, 0.0, 0.0, 1.0, x, y])
    }

    fn scale(x: f64, y: f64) -> Affine {
        Affine([x, 0.0, 0.0, y, 0.0, 0.0])
    }

    fn turn(degrees: f64) -> Affine {
        let (s, c) = degrees.to_radians().sin_cos();
        Affine([c, s, -s, c, 0.0, 0.0])
    }

    /// `self` after `first`.
    fn after(self, first: Affine) -> Affine {
        let [x, y] = [self.dir([first.0[0], first.0[1]]), self.dir([first.0[2], first.0[3]])];
        let at = self.at([first.0[4], first.0[5]]);
        Affine([x[0], x[1], y[0], y[1], at[0], at[1]])
    }

    fn at(self, p: P) -> P {
        let d = self.dir(p);
        [d[0] + self.0[4], d[1] + self.0[5]]
    }

    /// A direction: turned and scaled, not moved.
    fn dir(self, p: P) -> P {
        [self.0[0] * p[0] + self.0[2] * p[1], self.0[1] * p[0] + self.0[3] * p[1]]
    }
}

/// A piece of an ellipse: centre + cos(t)·u + sin(t)·v, for t from `from` through `sweep`. Kept as it is instead of as lines,
/// so that a circle is round however far it is zoomed.
#[derive(Clone, Debug)]
struct Arc {
    centre: P,
    u: P,
    v: P,
    from: f64,
    sweep: f64,
}

impl Arc {
    fn at(&self, t: f64) -> P {
        let (s, c) = t.sin_cos();
        [self.centre[0] + c * self.u[0] + s * self.v[0], self.centre[1] + c * self.u[1] + s * self.v[1]]
    }

    fn point(&self, i: usize, of: usize) -> P {
        self.at(self.from + self.sweep * i as f64 / of.max(1) as f64)
    }
}

#[derive(Clone, Debug)]
struct Text {
    at: P,
    /// Along the line and up from it, each as long as a capital letter is tall (`along` also has the text's width factor).
    along: P,
    up: P,
    lines: Vec<String>,
    /// Where `at` is in the text: 0 left / bottom, 0.5 middle, 1 right / top. `None` for the first line's baseline.
    across: f64,
    height: Option<f64>,
    /// A line longer than this is broken between words (in capital heights); 0 for never.
    wrap: f64,
    /// The text is squeezed or stretched to this length (in capital heights); 0 for as it comes.
    fit: f64,
    /// Its height changes with it when it is made to fit.
    evenly: bool,
    /// From one line to the next, in capital heights.
    spacing: f64,
}

#[derive(Clone, Debug)]
enum Shape {
    Line(P, P),
    Path(Vec<P>),
    Arc(Box<Arc>),
    /// Closed outlines, filled where an odd number of them overlap. The tint is how much of its colour shows (255: all).
    Fill(Vec<Vec<P>>, u8),
    Text(Box<Text>),
}

#[derive(Clone, Debug)]
struct Item {
    colour: [u8; 3],
    shape: Shape,
}

/// A drawing in memory: its shapes, blocks already put in their places.
pub struct Drawing {
    items: Vec<Item>,
    /// Left, bottom, right, top of the sheet: the shapes with a margin around them.
    sheet: [f64; 4],
    /// The size of what is drawn, in the file's own units.
    size: (f64, f64),
    unit: &'static str,
    layers: usize,
}

/// Whether files of this type (lower case, no dot) are drawn here.
pub fn is_drawing(ext: &str) -> bool {
    ext == "dxf"
}

/// Whether a file of this type that begins with `head` is a drawing, so that a text file named .dxf is still shown as text.
pub fn sniff(ext: &str, head: &[u8]) -> bool {
    is_drawing(ext) && reader::is_dxf(head)
}

impl Drawing {
    /// Reads the file. Slow for a big one: never on the interface thread. Fails once `stop` says so.
    pub fn open(path: &Path, stop: &dyn Fn() -> bool) -> anyhow::Result<Drawing> {
        use std::io::Read;
        let file = std::fs::File::open(path).with_context(|| path.display().to_string())?;
        let mut bytes = Vec::new();
        let size = file.metadata()?.len();
        if size <= FILE_MAX {
            bytes.reserve_exact(size as usize + 1);
            // (at most that much, should the file still be growing; piece by piece, for a file on a slow share)
            let mut file = file.take(FILE_MAX + 1);
            while (&mut file).take(4 << 20).read_to_end(&mut bytes)? > 0 {
                anyhow::ensure!(!stop(), "stopped");
            }
        }
        if bytes.is_empty() || bytes.len() as u64 > FILE_MAX {
            anyhow::bail!(crate::tr::tr("Bu çizim önizleme için çok büyük ya da boş"));
        }
        dxf::read(&bytes, stop).ok_or_else(|| anyhow::anyhow!(crate::tr::tr("Bu çizimde gösterilebilecek bir şey yok")))
    }

    /// The sheet's size in pixels when its long side has `long` of them.
    pub fn pixels(&self, long: u32) -> (u32, u32) {
        let (w, h) = (self.sheet[2] - self.sheet[0], self.sheet[3] - self.sheet[1]);
        let k = long as f64 / w.max(h);
        (((w * k).round() as u32).clamp(1, long), ((h * k).round() as u32).clamp(1, long))
    }

    /// What is known about the drawing, for people: its size in its own units and how many layers it has.
    pub fn facts(&self) -> Vec<(String, String)> {
        // (as many digits as say something: 12500 × 8000, 1.25 × 0.8)
        let number = |v: f64| {
            let digits = if v >= 1000.0 { 0 } else if v >= 10.0 { 1 } else { 3 };
            let s = format!("{v:.digits$}");
            if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s }
        };
        let size = format!("{} × {} {}", number(self.size.0), number(self.size.1), self.unit);
        vec![(crate::tr::tr("Boyut").into(), size.trim_end().into()), (crate::tr::tr("Katmanlar").into(), self.layers.to_string())]
    }
}

/// The drawing of a DXF file for the list and the preview pane, its long side `size`; `None` when it cannot be read.
pub fn thumbnail(path: &Path, size: u32) -> Option<Bgra> {
    if std::fs::metadata(path).ok()?.len() > THUMBNAIL_FILE_MAX {
        return None;
    }
    // (nobody to ask whether to go on: the helper that makes these is ended when it takes too long)
    let drawing = Drawing::open(path, &|| false).ok()?;
    let (w, h) = drawing.pixels(size.clamp(16, 4096));
    drawing.draw([0.0, 0.0, 1.0, 1.0], 0, w, h, &|| false)
}

#[cfg(test)]
mod tests;
