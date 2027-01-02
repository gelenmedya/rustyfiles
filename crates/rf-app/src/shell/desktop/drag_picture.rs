//! The picture that follows the pointer once dragged icons leave the desktop's window and the system's drag takes over.
//!
//! WHY (issue 6418): with no picture of ours Windows makes its own, always 96 x 96 pixels and grabbed at its lower edge, so an icon
//! dragged to another monitor grew and jumped, and a file's thumbnail came with a white ground. The icons are handed over as they
//! are drawn here: their own size, their own see-through parts, and where they stood around the pointer.

use rf_win::thumbs::Bgra;

/// How far from the pointer an icon is still part of the picture (pixels): dragging the whole desktop is not a screen-wide picture.
const REACH: i32 = 256;

/// One icon of the drag: its pixels (straight BGRA) and the square it is drawn in.
pub struct Piece<'a> {
    pub data: &'a [u8],
    pub size: (u32, u32),
    /// The square's left upper corner on the canvas, and its side.
    pub at: (i32, i32),
    pub side: u32,
    /// The name under it, line by line.
    pub name: Vec<Line>,
}

/// One line of a name: how much of each pixel its letters cover, and where it stands on the canvas.
pub struct Line {
    pub mask: Vec<u8>,
    pub size: (u32, u32),
    pub at: (i32, i32),
}

impl Line {
    fn whole(&self) -> bool {
        self.size.0 > 0 && self.size.1 > 0 && self.mask.len() == self.size.0 as usize * self.size.1 as usize
    }
}

/// An icon of the drag as the desktop last drew it, before its pixels are asked for (`input::leave_window_with_the_drag`).
pub struct Shown {
    pub image: std::sync::Arc<gpui::RenderImage>,
    pub at: (i32, i32),
    pub side: u32,
    pub name: Name,
}

/// The lines of its name, all in canvas pixels.
pub struct Name {
    pub lines: Vec<gpui::SharedString>,
    pub family: gpui::SharedString,
    pub font: u32,
    pub at: (i32, i32),
    /// One line's width and height.
    pub line: (u32, u32),
}

impl Name {
    /// The lines as masks. It draws text: not on the interface thread.
    pub fn draw(&self) -> Vec<Line> {
        crate::ui_font::for_gdi(&self.family);
        let line = |(n, text): (usize, &gpui::SharedString)| {
            let mask = rf_win::text_mask::line(text, &self.family, self.font, self.line, crate::rtl::first_strong_is_rtl(text), true)?;
            Some(Line { mask, size: self.line, at: (self.at.0, self.at.1 + (n as u32 * self.line.1) as i32) })
        };
        self.lines.iter().enumerate().filter_map(line).collect()
    }
}

/// How big the picture of an item dragged out of a list may be, in the interface's pixels: as big as Windows' own. A tile of 768 px would
/// hide the place it is dragged to.
pub const HELD_MOST: f32 = 96.;

/// How big an item is in the hand that a list shows small, in the interface's pixels: the 16 px of a row can hardly be seen at the pointer.
pub const HELD_ROW: u32 = 48;

/// An item dragged out of a list, as the list has its picture at hand. WHY: without one Windows makes its own, on a white ground.
pub struct Held {
    image: Option<std::sync::Arc<gpui::RenderImage>>,
    /// Whose icon Windows is asked for when no picture has come yet ([`icon_source`]).
    icon_of: std::path::PathBuf,
    /// The screen's pixels to one of the interface's.
    scale: f32,
    /// How many items are dragged: from two on their number stands on the picture.
    count: usize,
    /// The number's ground and its letters.
    colors: (gpui::Hsla, gpui::Hsla),
    family: gpui::SharedString,
}

/// The file whose icon stands for the item at `path`: its own, but of an item in an archive or on a server a stand-in of its type.
/// Asked for its own icon, Windows would read the archive or the server. By the names alone.
fn icon_source(path: std::path::PathBuf, is_dir: Option<bool>) -> std::path::PathBuf {
    let far = rf_win::ftp::is_remote(&path) || path.parent().is_some_and(crate::archive_view::is_browsable_path_by_name);
    if !far {
        return path;
    }
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    rf_win::thumbs::stand_in(is_dir.unwrap_or(ext.is_empty()), &ext)
}

impl Held {
    /// `image`: the picture at hand of the grabbed item, which is at `path` (`is_dir`: `None` when that is not known).
    pub fn new(image: Option<std::sync::Arc<gpui::RenderImage>>, path: std::path::PathBuf, is_dir: Option<bool>, count: usize, window: &gpui::Window, cx: &gpui::App) -> Self {
        let p = crate::theme::Palette::for_window(window);
        let family = cx.global::<crate::settings::InterfaceFont>().0.clone();
        Self { image, icon_of: icon_source(path, is_dir), scale: window.scale_factor(), count, colors: (p.accent, p.accent_text), family }
    }

    /// The picture, and where in it the pointer is: right under the item, which so hides neither the place under the pointer nor what
    /// Windows writes beside it. Only the grabbed item is drawn, however many go with it. With no picture at hand
    /// its icon is made here, as Windows would make it for a picture of its own. Not on the interface thread.
    pub fn draw(&self) -> Option<(Bgra, (i32, i32))> {
        let count = (self.count > 1).then(|| {
            crate::ui_font::for_gdi(&self.family);
            Count::new(self.count, self.scale, |text, font, size| rf_win::text_mask::line(text, &self.family, font, size, false, true), self.colors)
        });
        let most = (HELD_MOST * self.scale).round() as u32;
        if let Some(image) = &self.image {
            let size = image.size(0);
            return held(image.as_bytes(0)?, (size.width.0 as u32, size.height.0 as u32), most, count.as_ref());
        }
        let icon = rf_win::thumbs::get_image(&self.icon_of, (HELD_ROW as f32 * self.scale).round() as u32, rf_win::thumbs::Kind::Icon).ok()?;
        held(&icon.data, (icon.width, icon.height), most, count.as_ref())
    }
}

/// The number of the dragged items on its round ground.
struct Count {
    size: (u32, u32),
    /// The letters' cover, one byte a pixel of `size`.
    letters: Vec<u8>,
    ground: [u8; 3],
    ink: [u8; 3],
}

impl Count {
    fn new(n: usize, scale: f32, line: impl FnOnce(&str, u32, (u32, u32)) -> Option<Vec<u8>>, (ground, ink): (gpui::Hsla, gpui::Hsla)) -> Self {
        let text = if n > 9999 { "9999+".to_string() } else { n.to_string() };
        let h = (20. * scale).round().max(1.) as u32;
        let size = (h.max(((text.len() as f32 * 7.5 + 11.) * scale).round() as u32), h);
        let bgr = |c: gpui::Hsla| {
            let c = gpui::Rgba::from(c);
            [c.b, c.g, c.r].map(|v| (v * 255.).round() as u8)
        };
        let letters = line(&text, (12. * scale).round().max(1.) as u32, size).unwrap_or_default();
        Self { size, letters, ground: bgr(ground), ink: bgr(ink) }
    }

    /// How much of the pixel at (`x`, `y`) the ground covers: a bar with round ends.
    fn cover(&self, x: u32, y: u32) -> u32 {
        let r = self.size.1 as f32 / 2.;
        let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
        let from_middle = (cx - cx.clamp(r, self.size.0 as f32 - r)).hypot(cy - r);
        ((r - from_middle + 0.5).clamp(0., 1.) * 255.) as u32
    }
}

/// `data` (straight BGRA) at its own size, made smaller where it is over `most`, with `count` over its right upper corner.
fn held(data: &[u8], size: (u32, u32), most: u32, count: Option<&Count>) -> Option<(Bgra, (i32, i32))> {
    if size.0 == 0 || size.1 == 0 || data.len() != size.0 as usize * size.1 as usize * 4 {
        return None;
    }
    let (pw, ph, px) = fitted(&Piece { data, size, at: (0, 0), side: size.0.max(size.1).min(most), name: Vec::new() })?;
    // (the number stands out over the corner by a third of its height, and to the left where it is wider than the picture)
    let (cw, ch) = count.map_or((0, 0), |c| (c.size.0 as usize, c.size.1 as usize));
    let out = ch / 3;
    let left = cw.saturating_sub(pw + out);
    let (w, h) = (left + pw + out, (out + ph).max(ch));
    let mut all = vec![0u8; w * h * 4];
    for (y, row) in px.chunks_exact(pw * 4).enumerate() {
        let i = ((out + y) * w + left) * 4;
        all[i..i + pw * 4].copy_from_slice(row);
    }
    if let Some(c) = count {
        for (y, x) in (0..ch).flat_map(|y| (0..cw).map(move |x| (y, x))) {
            let i = (y * w + w - cw + x) * 4;
            lay_over(&mut all, i, c.ground, c.cover(x as u32, y as u32));
            if let Some(&letter) = c.letters.get(y * cw + x).filter(|a| **a > 0) {
                lay_over(&mut all, i, c.ink, letter as u32);
            }
        }
    }
    Some((Bgra { width: w as u32, height: h as u32, data: all }, ((left + pw / 2) as i32, (out + ph) as i32)))
}

/// `color` (BGR) laid over the straight BGRA pixel at `i`, `cover` of 255 thick.
fn lay_over(data: &mut [u8], i: usize, color: [u8; 3], cover: u32) {
    let below = data[i + 3] as u32;
    let kept = below * (255 - cover) / 255;
    let alpha = cover + kept;
    if alpha == 0 {
        return;
    }
    for (c, color) in data[i..i + 3].iter_mut().zip(color) {
        *c = ((color as u32 * cover + *c as u32 * kept) / alpha) as u8;
    }
    data[i + 3] = alpha.min(255) as u8;
}

/// The icons near the pointer on one see-through picture, and where in it the pointer is. None with nothing to show.
pub fn compose(pieces: &[Piece], pointer: (i32, i32)) -> Option<(Bgra, (i32, i32))> {
    let near = |p: &&Piece| {
        let side = p.side as i32;
        let inside = |at: i32, pointer: i32| at >= pointer - REACH && at + side <= pointer + REACH;
        inside(p.at.0, pointer.0) && inside(p.at.1, pointer.1) && p.size.0 > 0 && p.size.1 > 0 && p.data.len() == p.size.0 as usize * p.size.1 as usize * 4
    };
    let shown: Vec<&Piece> = pieces.iter().filter(near).collect();
    if shown.is_empty() {
        return None;
    }
    // (the pointer is part of it: a press on the name is below the icon)
    let lines = || shown.iter().flat_map(|p| p.name.iter()).filter(|l| l.whole());
    let boxes = || shown.iter().map(|p| (p.at, (p.side, p.side))).chain(lines().map(|l| (l.at, (l.size.0, l.size.1 + 1))));
    let left = boxes().map(|(at, _)| at.0).min()?.min(pointer.0);
    let top = boxes().map(|(at, _)| at.1).min()?.min(pointer.1);
    let right = boxes().map(|(at, size)| at.0 + size.0 as i32).max()?.max(pointer.0 + 1);
    let bottom = boxes().map(|(at, size)| at.1 + size.1 as i32).max()?.max(pointer.1 + 1);
    let (w, h) = ((right - left) as usize, (bottom - top) as usize);
    let mut data = vec![0u8; w * h * 4];
    for p in &shown {
        let (pw, ph, px) = fitted(p)?;
        // (a picture that is not square stands in the middle of its square, as on the desktop)
        let x0 = (p.at.0 - left) as usize + (p.side as usize - pw) / 2;
        let y0 = (p.at.1 - top) as usize + (p.side as usize - ph) / 2;
        for (y, row) in px.chunks_exact(pw * 4).enumerate() {
            for (x, s) in row.chunks_exact(4).enumerate() {
                let i = ((y0 + y) * w + x0 + x) * 4;
                // (icons that stand on top of each other: the more solid one wins)
                if s[3] > 0 && s[3] >= data[i + 3] {
                    data[i..i + 4].copy_from_slice(s);
                }
            }
        }
    }
    // the names, white on a dark copy one pixel lower, as on the desktop: all the shadows first, so none lies on another line's letters
    for (color, thick, down) in [(0u8, 160u32, 1usize), (255, 255, 0)] {
        for l in shown.iter().flat_map(|p| p.name.iter()).filter(|l| l.whole()) {
            let (x0, y0) = ((l.at.0 - left) as usize, (l.at.1 - top) as usize + down);
            for (n, &a) in l.mask.iter().enumerate().filter(|(_, a)| **a > 0) {
                let (x, y) = (n % l.size.0 as usize, n / l.size.0 as usize);
                lay_over(&mut data, ((y0 + y) * w + x0 + x) * 4, [color; 3], a as u32 * thick / 255);
            }
        }
    }
    Some((Bgra { width: w as u32, height: h as u32, data }, (pointer.0 - left, pointer.1 - top)))
}

/// The pixels of `p`, made to fit its square with their proportions kept.
fn fitted(p: &Piece) -> Option<(usize, usize, Vec<u8>)> {
    let (w, h) = p.size;
    let scale = p.side as f32 / w.max(h) as f32;
    let fit = |v: u32| ((v as f32 * scale).round() as u32).clamp(1, p.side.max(1));
    let (nw, nh) = (fit(w), fit(h));
    if (nw, nh) == (w, h) {
        return Some((w as usize, h as usize, p.data.to_vec()));
    }
    // (four channels, whichever order they stand in)
    let img = image::RgbaImage::from_raw(w, h, p.data.to_vec())?;
    Some((nw as usize, nh as usize, image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle).into_raw()))
}

#[cfg(test)]
mod tests {
    use super::{Count, Line, Piece, compose, held};

    fn solid(w: u32, h: u32) -> Vec<u8> {
        [10, 20, 30, 255].repeat((w * h) as usize)
    }

    #[test]
    fn an_icon_keeps_its_size_and_its_place_under_the_pointer() {
        let px = solid(48, 48);
        let (pic, grab) = compose(&[Piece { data: &px, size: (48, 48), at: (100, 200), side: 48, name: Vec::new() }], (110, 230)).unwrap();
        assert_eq!((pic.width, pic.height, grab), (48, 48, (10, 30)));
        assert_eq!(pic.data, px);
    }

    #[test]
    fn a_press_on_the_name_leaves_see_through_room_down_to_the_pointer() {
        let px = solid(48, 48);
        let (pic, grab) = compose(&[Piece { data: &px, size: (48, 48), at: (100, 200), side: 48, name: Vec::new() }], (124, 260)).unwrap();
        assert_eq!((pic.width, pic.height, grab), (48, 61, (24, 60)));
        assert_eq!(&pic.data[(60 * 48 + 24) * 4..][..4], &[0, 0, 0, 0]);
    }

    #[test]
    fn a_wide_picture_is_fitted_and_nothing_white_is_put_behind_it() {
        let px = solid(96, 48);
        let (pic, _) = compose(&[Piece { data: &px, size: (96, 48), at: (0, 0), side: 48, name: Vec::new() }], (24, 24)).unwrap();
        assert_eq!((pic.width, pic.height), (48, 48));
        assert_eq!(&pic.data[..4], &[0, 0, 0, 0], "above it");
        assert_eq!(&pic.data[(24 * 48 + 24) * 4..][..4], &[10, 20, 30, 255], "in it");
    }

    #[test]
    fn the_name_stands_under_the_icon_white_on_its_shadow() {
        let px = solid(48, 48);
        // one covered pixel in a line that is wider than the icon
        let mut mask = vec![0u8; 80 * 16];
        mask[8 * 80 + 40] = 255;
        let line = Line { mask, size: (80, 16), at: (84, 250) };
        let broken = Line { mask: vec![255; 3], size: (80, 16), at: (0, 0) };
        let (pic, grab) = compose(&[Piece { data: &px, size: (48, 48), at: (100, 200), side: 48, name: vec![line, broken] }], (110, 230)).unwrap();
        assert_eq!((pic.width, pic.height, grab), (80, 67, (26, 30)), "as wide as the name, and the shadow's row below it");
        let at = |x: usize, y: usize| pic.data[(y * 80 + x) * 4..][..4].to_vec();
        assert_eq!(at(40, 58), [255, 255, 255, 255]);
        assert_eq!(at(40, 59), [0, 0, 0, 160]);
        assert_eq!(at(39, 58), [0, 0, 0, 0]);
        assert_eq!(at(16, 0), [10, 20, 30, 255], "the icon keeps its place over the middle of the name");
    }

    fn number(n: usize, scale: f32) -> Count {
        // (letters that cover the middle pixel alone)
        let line = |_: &str, _: u32, (w, h): (u32, u32)| {
            let mut mask = vec![0u8; (w * h) as usize];
            mask[(h / 2 * w + w / 2) as usize] = 255;
            Some(mask)
        };
        Count::new(n, scale, line, (gpui::red(), gpui::white()))
    }

    #[test]
    fn an_item_of_a_list_is_held_right_above_the_pointer_with_nothing_white_behind_it() {
        let mut px = solid(48, 48);
        px[..4].copy_from_slice(&[0, 0, 0, 0]);
        let (pic, grab) = held(&px, (48, 48), 96, None).unwrap();
        assert_eq!((pic.width, pic.height, grab), (48, 48, (24, 48)));
        assert_eq!(pic.data, px, "its own pixels, see-through ones too");
        // a wide thumbnail: made to fit, and the pointer is right under it, not under the square around it
        let (pic, grab) = held(&solid(256, 128), (256, 128), 96, None).unwrap();
        assert_eq!((pic.width, pic.height, grab), (96, 48, (48, 48)));
        assert!(held(&px[..8], (48, 48), 96, None).is_none());
        assert!(held(&[], (0, 0), 96, None).is_none());
    }

    #[test]
    fn the_number_of_the_items_stands_over_the_corner() {
        for scale in [1., 1.5] {
            let side = (48. * scale) as u32;
            let c = number(5, scale);
            let h = (20. * scale) as u32;
            assert_eq!(c.size, (h, h), "one digit: a circle");
            let (pic, grab) = held(&solid(side, side), (side, side), 144, Some(&c)).unwrap();
            let out = h / 3;
            assert_eq!((pic.width, pic.height), (side + out, side + out));
            assert_eq!(grab, (side as i32 / 2, (side + out) as i32), "the pointer keeps its place under the item");
            let at = |x: u32, y: u32| pic.data[((y * pic.width + x) * 4) as usize..][..4].to_vec();
            assert_eq!(at(pic.width - h / 2, h / 2), [255, 255, 255, 255], "a letter");
            assert_eq!(at(pic.width - h / 2, 2), [0, 0, 255, 255], "its ground");
            assert_eq!(at(pic.width - 1, 0), [0, 0, 0, 0], "round");
            assert_eq!(at(0, pic.height - 1), [10, 20, 30, 255], "the item");
        }
    }

    #[test]
    fn an_archive_and_a_server_are_not_asked_for_an_icon() {
        use rf_win::thumbs::stand_in;
        use std::path::PathBuf;
        let of = |path: &str, is_dir| super::icon_source(PathBuf::from(path), is_dir);
        assert_eq!(of(r"C:\Demo\plan.TXT", None), PathBuf::from(r"C:\Demo\plan.TXT"));
        assert_eq!(of(r"C:\Demo\trip.zip", Some(false)), PathBuf::from(r"C:\Demo\trip.zip"), "the archive itself");
        assert_eq!(of(r"C:\Demo\trip.zip\day 1\plan.TXT", None), stand_in(false, "txt"));
        assert_eq!(of(r"C:\Demo\trip.zip\day 1", Some(true)), stand_in(true, ""));
        assert_eq!(of("sftp://example.com/trip/a.jpg", Some(false)), stand_in(false, "jpg"));
        assert_eq!(of("ftp://example.com/trip/day 1", None), stand_in(true, ""), "with no extension a folder, as the Shelf shows it");
    }

    #[test]
    fn thousands_of_items_are_one_picture_with_a_number_that_fits() {
        let c = number(250_000, 1.);
        assert!(c.size.0 > number(12, 1.).size.0);
        // wider than the small icon of a row: room is made on the left, and the pointer stays under the icon
        let (pic, grab) = held(&solid(16, 16), (16, 16), 96, Some(&c)).unwrap();
        assert_eq!(pic.width, c.size.0);
        assert_eq!(grab, (pic.width as i32 - 6 - 8, 6 + 16));
    }

    #[test]
    fn icons_far_from_the_pointer_and_broken_ones_are_left_out() {
        let px = solid(48, 48);
        let piece = |at, data| Piece { data, size: (48, 48), at, side: 48, name: Vec::new() };
        let (pic, grab) = compose(&[piece((0, 0), &px), piece((80, 0), &px), piece((2000, 0), &px)], (20, 20)).unwrap();
        assert_eq!((pic.width, pic.height, grab), (128, 48, (20, 20)));
        assert!(compose(&[piece((2000, 0), &px)], (20, 20)).is_none());
        assert!(compose(&[piece((0, 0), &px[..8])], (20, 20)).is_none());
    }
}
