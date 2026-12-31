//! QR codes in a picture, read here: no extra library, and nothing leaves the PC. Made for codes on the screen (any size, turned, light
//! on dark, slightly tilted in a photo); the versions 1 to 40 with all their error correction.
//!
//! `find.rs` looks for the three squares at the corners and lays a grid over the code, `decode.rs` makes the text of the grid.

use crate::thumbs::Bgra;

mod decode;
mod find;

/// A code that was read, and where it stands on the picture (pixels).
#[derive(Clone, Debug, PartialEq)]
pub struct Code {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// The dark and light modules of a code, without the quiet edge.
#[derive(Clone, Debug, PartialEq)]
struct Grid {
    size: usize,
    dark: Vec<bool>,
}

impl Grid {
    fn at(&self, x: usize, y: usize) -> bool {
        self.dark[y * self.size + x]
    }
}

/// The most codes looked for in one picture.
const MOST: usize = 16;

/// Every QR code of a picture (B G R A, top row first), from the top. Empty when there is none, or none that can be read.
pub fn read(img: &Bgra) -> Vec<Code> {
    let mut codes: Vec<Code> = Vec::new();
    if img.width < 21 || img.height < 21 || img.data.len() != img.width as usize * img.height as usize * 4 {
        return codes;
    }
    // (one dark-and-light line for the whole picture; then one for each place of it, for a code on a photo or in a shadow)
    for bits in [find::Bits::by_picture(img), find::Bits::by_place(img)] {
        for bits in [bits.turned(), bits] {
            for (grid, (l, t, r, b)) in find::grids(&bits) {
                let Some(text) = decode::text(&grid) else { continue };
                let again = codes.iter().any(|c| c.x < r && l < c.x + c.w && c.y < b && t < c.y + c.h);
                if !again && codes.len() < MOST {
                    codes.push(Code { text, x: l, y: t, w: r - l, h: b - t });
                }
            }
        }
        if !codes.is_empty() {
            break;
        }
    }
    codes.sort_by(|a, b| a.y.total_cmp(&b.y));
    codes
}

#[cfg(test)]
mod tests;
