//! The outlines of letters, asked of Windows (GDI) once for each letter. A drawing names its own fonts, most often AutoCAD's .shx
//! ones, which are not on the PC: its words are drawn in Arial here, and the letters Arial has not in a font that has them.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use windows::Win32::Graphics::Gdi::*;
use windows::core::HSTRING;

/// A letter in capital heights, from its place on the line, y going up.
pub struct Glyph {
    pub advance: f64,
    pub space: bool,
    pub outline: Vec<Step>,
}

#[derive(Clone, Copy, Debug)]
pub enum Step {
    Start([f32; 2]),
    Line([f32; 2]),
    /// Through a control point.
    Curve([f32; 2], [f32; 2]),
    Close,
}

/// In the order asked: Latin, Greek, Cyrillic, Hebrew and Arabic letters, then Chinese, Japanese, Korean, Thai, signs.
const FONTS: [&str; 7] = ["Arial", "Microsoft YaHei", "Yu Gothic", "Malgun Gothic", "Leelawadee UI", "Segoe UI Symbol", "Segoe UI"];
/// The size letters are asked at: big enough that rounding to whole units is not seen.
const EM: i32 = 1024;
/// How tall Arial's capitals are, of its size.
const CAPITAL: f64 = 0.716;
/// The most letters kept (a drawing in Chinese has a few thousand).
const KEPT: usize = 20_000;

/// The letters of a line, in their order.
pub fn of(line: &str) -> Vec<Arc<Glyph>> {
    static KNOWN: LazyLock<Mutex<HashMap<char, Arc<Glyph>>>> = LazyLock::new(Default::default);
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if known.len() > KEPT {
        known.clear();
    }
    let mut fonts = None;
    line.chars()
        .filter(|c| !c.is_control())
        .map(|c| known.entry(c).or_insert_with(|| Arc::new(fonts.get_or_insert_with(Fonts::new).glyph(c))).clone())
        .collect()
}

struct Fonts {
    dc: HDC,
    before: Option<HGDIOBJ>,
    made: [Option<HFONT>; FONTS.len()],
}

impl Fonts {
    fn new() -> Fonts {
        Fonts { dc: unsafe { CreateCompatibleDC(None) }, before: None, made: [None; FONTS.len()] }
    }

    fn pick(&mut self, i: usize) {
        let font = *self.made[i].get_or_insert_with(|| unsafe {
            CreateFontW(-EM, 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0, DEFAULT_CHARSET, OUT_TT_ONLY_PRECIS, CLIP_DEFAULT_PRECIS, DEFAULT_QUALITY, 0, &HSTRING::from(FONTS[i]))
        });
        let before = unsafe { SelectObject(self.dc, font.into()) };
        self.before.get_or_insert(before);
    }

    fn glyph(&mut self, c: char) -> Glyph {
        let space = c.is_whitespace();
        let mut units = [0u16; 2];
        let units = c.encode_utf16(&mut units);
        // (a letter of two units has no number to ask its outline by: a gap)
        if let [unit] = *units {
            for i in 0..FONTS.len() {
                self.pick(i);
                let mut index = 0xffffu16;
                let n = unsafe { GetGlyphIndicesW(self.dc, windows::core::PCWSTR([unit, 0].as_ptr()), 1, &mut index, GGI_MARK_NONEXISTING_GLYPHS) };
                if n == 1
                    && index != 0xffff
                    && let Some((advance, outline)) = self.outline(index)
                {
                    return Glyph { advance, space, outline };
                }
            }
        }
        Glyph { advance: 0.8, space, outline: Vec::new() }
    }

    fn outline(&self, index: u16) -> Option<(f64, Vec<Step>)> {
        let mut metrics = GLYPHMETRICS::default();
        let one = FIXED { fract: 0, value: 1 };
        let straight = MAT2 { eM11: one, eM22: one, ..Default::default() };
        let format = GET_GLYPH_OUTLINE_FORMAT(GGO_NATIVE.0 | GGO_GLYPH_INDEX.0);
        let size = unsafe { GetGlyphOutlineW(self.dc, index as u32, format, &mut metrics, 0, None, &straight) };
        if size == GDI_ERROR as u32 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        if size > 0 {
            let got = unsafe { GetGlyphOutlineW(self.dc, index as u32, format, &mut metrics, size, Some(data.as_mut_ptr().cast()), &straight) };
            if got == GDI_ERROR as u32 {
                return None;
            }
        }
        Some((metrics.gmCellIncX as f64 / (EM as f64 * CAPITAL), steps(&data)))
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            if let Some(before) = self.before {
                SelectObject(self.dc, before);
            }
            for font in self.made.into_iter().flatten() {
                let _ = DeleteObject(font.into());
            }
            let _ = DeleteDC(self.dc);
        }
    }
}

/// GDI's outline: contours (TTPOLYGONHEADER: their size, a type, their first point), each of curves (TTPOLYCURVE: a kind, a
/// number of points, the points); a number is a fraction and a whole part of 16 bits each.
fn steps(data: &[u8]) -> Vec<Step> {
    let word = |at: usize| data.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
    let scale = 1.0 / (EM as f32 * CAPITAL as f32);
    let fixed = |at: usize| (word(at + 2) as i16 as f32 + word(at) as f32 / 65536.0) * scale;
    let point = |at: usize| [fixed(at), fixed(at + 4)];
    let mut out = Vec::new();
    let mut at = 0;
    while at + 16 <= data.len() {
        let size = word(at) as usize | (word(at + 2) as usize) << 16;
        let end = at.saturating_add(size).min(data.len());
        out.push(Step::Start(point(at + 8)));
        let mut curve = at + 16;
        while curve + 4 <= end {
            let (kind, n) = (word(curve), word(curve + 2) as usize);
            let p = |i: usize| point(curve + 4 + i * 8);
            if kind as u32 == TT_PRIM_LINE {
                out.extend((0..n).map(|i| Step::Line(p(i))));
            } else {
                // control points, with the curve through the middle between two of them, and the end
                for i in 0..n.saturating_sub(1) {
                    let (c, next) = (p(i), p(i + 1));
                    let to = if i + 2 == n { next } else { [(c[0] + next[0]) / 2.0, (c[1] + next[1]) / 2.0] };
                    out.push(Step::Curve(c, to));
                }
            }
            curve += 4 + n * 8;
        }
        out.push(Step::Close);
        if size < 16 {
            break;
        }
        at = end;
    }
    out
}
