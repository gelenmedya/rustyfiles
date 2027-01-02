//! What stands over the line of time while the pointer is on it: the number of the frame a click goes to and, when the film has that
//! frame in memory anyway, a small picture of it.

use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Weak};

use gpui::{
    AnyElement, App, AppContext as _, AvailableSpace, Bounds, Context, DevicePixels, IntoElement as _, ParentElement as _, Pixels, RenderImage, SharedString, Size, Styled as _, canvas, deferred, div,
    img, point, px,
};
use rf_ui::FluentBuilder as _;
use rf_ui::tokens::typography;

use super::player::Player;
use super::reader::Shot;

/// The room for the picture; its pixels are twice as many, for a screen at 200 %.
const PICTURE: (f32, f32) = (160., 90.);

/// So many small pictures are kept: 320 x 180 pixels of four bytes each, 7 MB together.
const KEPT: usize = 32;

/// How far the bubble stays away from the ends of the strip, and its foot from the middle of the line.
const MARGIN: f32 = 4.;
const FOOT: f32 = 13.;

/// The frame under the pointer.
pub struct Under {
    pub slot: usize,
    /// Its number, or what is wrong with it.
    pub text: SharedString,
    pub wrong: bool,
    pub picture: Option<Picture>,
}

/// The small picture of a frame that is in memory. Its room is there before the picture is, so that the bubble does not change its size a
/// moment later; the number under it stands at the same place with a picture and without one.
pub struct Picture {
    size: (f32, f32),
    image: Option<Arc<RenderImage>>,
}

/// The small picture of the frame with this number, and what it was made from.
struct Small {
    number: i64,
    from: Weak<Shot>,
    size: (f32, f32),
    image: Arc<RenderImage>,
}

/// The small pictures of a film, while the pointer is on its line. They are made one at a time and away from the interface thread, only
/// from frames the film has in memory anyway. Nothing waits in line: when one is done, the next is that of the frame the pointer is on by
/// then.
#[derive(Default)]
pub struct Smalls {
    made: VecDeque<Small>,
    making: bool,
}

impl Smalls {
    /// Takes in a new one, and gives back what has to go for it: the same frame's older one, or the oldest of all.
    fn keep(&mut self, small: Small) -> Option<Arc<RenderImage>> {
        let older = self.made.iter().position(|s| s.number == small.number);
        self.made.push_back(small);
        let gone = older.or((self.made.len() > KEPT).then_some(0))?;
        self.made.remove(gone).map(|s| s.image)
    }

    /// Gives all of them back.
    pub fn let_go(&mut self, cx: &mut App) {
        self.made.drain(..).for_each(|s| cx.drop_image(s.image, None));
    }
}

/// The room a picture of this size takes in the bubble.
fn room_of(size: Size<DevicePixels>) -> (f32, f32) {
    let (w, h) = ((size.width.0 as f32).max(1.), (size.height.0 as f32).max(1.));
    let by = (PICTURE.0 / w).min(PICTURE.1 / h);
    (w * by, h * by)
}

impl Player {
    /// The picture for the bubble over the frame `number`. `shot` is that frame when it is in memory: only then can its picture be made.
    /// A picture made before stays when the film has let go of the frame since.
    pub(super) fn small_picture(&mut self, number: i64, shot: Option<&Arc<Shot>>, cx: &mut Context<Self>) -> Option<Picture> {
        let small = self.smalls.made.iter().find(|s| s.number == number);
        // (no room is kept for a frame that is not in memory: an empty box would stand there for as long as the pointer does)
        let size = small.map(|s| s.size).or_else(|| shot.map(|s| room_of(s.image.size(0))));
        let image = small.map(|s| s.image.clone());
        // (a frame that was written over, or read again, has another picture)
        let made = small.zip(shot).is_some_and(|(small, shot)| std::ptr::eq(small.from.as_ptr(), Arc::as_ptr(shot)));
        if let Some(shot) = shot.filter(|_| !made && !self.smalls.making).cloned() {
            self.smalls.making = true;
            let made = cx.background_spawn(async move { small_of(number, &shot) });
            cx.spawn(async move |this, cx| {
                let made = made.await;
                let _ = this.update(cx, |p, cx| {
                    p.smalls.making = false;
                    if let Some(small) = made {
                        if let Some(old) = p.smalls.keep(small) {
                            cx.drop_image(old, None);
                        }
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        size.map(|size| Picture { size, image })
    }
}

fn small_of(number: i64, shot: &Arc<Shot>) -> Option<Small> {
    let size = shot.image.size(0);
    let room = (PICTURE.0 as usize * 2, PICTURE.1 as usize * 2);
    let (w, h, pixels) = shrunk(shot.image.as_bytes(0)?, (size.width.0 as usize, size.height.0 as usize), room)?;
    let buffer = image::RgbaImage::from_raw(w as u32, h as u32, pixels)?;
    Some(Small { number, from: Arc::downgrade(shot), size: room_of(size), image: Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])) })
}

/// A picture made to fit into `room`, never larger than it is: four of its pixels make one. That is not the finest way, but it takes
/// the same short time for a 4K frame as for a small one (half a millisecond), so it takes next to nothing from the running film.
fn shrunk(from: &[u8], (width, height): (usize, usize), room: (usize, usize)) -> Option<(usize, usize, Vec<u8>)> {
    if width == 0 || height == 0 || from.len() < width * height * 4 {
        return None;
    }
    let by = (width as f32 / room.0 as f32).max(height as f32 / room.1 as f32).max(1.);
    let fit = |side: usize, most: usize| ((side as f32 / by).round() as usize).clamp(1, most);
    let (w, h) = (fit(width, room.0), fit(height, room.1));
    // (the two places in the old picture, a quarter and three quarters into the new pixel)
    let places = |i: usize, new: usize, old: usize| [(4 * i + 1) * old / (4 * new), (4 * i + 3) * old / (4 * new)];
    let columns: Vec<[usize; 2]> = (0..w).map(|x| places(x, w, width).map(|c| c * 4)).collect();
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let rows = places(y, h, height).map(|r| &from[r * width * 4..][..width * 4]);
        for &[a, b] in &columns {
            out.extend((0..4).map(|c| ((rows[0][a + c] as u16 + rows[0][b + c] as u16 + rows[1][a + c] as u16 + rows[1][b + c] as u16 + 2) / 4) as u8));
        }
    }
    Some((w, h, out))
}

/// Where the left side of the bubble is: its middle over `x`, but all of it between the two ends of the strip. (A bubble wider than the
/// strip begins at the strip's left end.)
fn left_side(x: f32, bubble: f32, strip: (f32, f32)) -> f32 {
    (x - bubble / 2.).min(strip.1 - MARGIN - bubble).max(strip.0 + MARGIN)
}

/// The bubble over the strip it is a child of. `at` is the frame's place on the line, from 0 to 1.
pub fn bubble(under: Under, at: f32, line: &Rc<Cell<Option<Bounds<Pixels>>>>, wrong: gpui::Hsla, cx: &App) -> AnyElement {
    let Under { text, picture, wrong: is_wrong, .. } = under;
    let card = typography::BODY.apply(rf_ui::tooltip::card(cx)).when(is_wrong, |d| d.text_color(wrong));
    let line = line.clone();
    // (it is drawn over everything, so the line has found its place by then)
    deferred(
        canvas(
            move |strip, window, cx| {
                let line = line.get()?;
                let mut card = card
                    .flex()
                    .flex_col()
                    .items_center()
                    .whitespace_nowrap()
                    .when_some(picture, |d, Picture { size: (w, h), image }| {
                        d.child(div().w(px(w)).h(px(h)).my_1().children(image.map(|image| img(image).size_full().rounded(px(3.)))))
                    })
                    .child(div().child(text))
                    .into_any_element();
                let size = card.layout_as_root(AvailableSpace::min_size(), window, cx);
                let x = f32::from(line.origin.x) + at * f32::from(line.size.width);
                let left = left_side(x, f32::from(size.width), (f32::from(strip.left()), f32::from(strip.right())));
                let top = (line.center().y - px(FOOT) - size.height).max(px(0.));
                card.prepaint_at(point(px(left), top), window, cx);
                Some(card)
            },
            |_, card, window, cx| {
                if let Some(mut card) = card {
                    card.paint(window, cx);
                }
            },
        )
        .absolute()
        .inset_0(),
    )
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rf_win::look::frame;
    use rf_win::thumbs::Bgra;

    use super::{KEPT, MARGIN, Smalls, left_side, shrunk, small_of};
    use crate::sequence::reader::{Shape, Shot, shot};

    #[test]
    fn a_long_way_along_the_line_keeps_only_the_last_pictures() {
        let shots: Vec<Arc<Shot>> = (0..KEPT + 3)
            .map(|n| {
                let pixels = Bgra { width: 4, height: 2, data: vec![n as u8; 32] };
                let picture = frame::Picture { pixels, width: 4, height: 2, see_through: false, exif: vec![] };
                Arc::new(shot(picture, Shape { max_side: 4, turned: 0, inverted: false }).unwrap())
            })
            .collect();
        let mut smalls = Smalls::default();
        let gone = shots.iter().enumerate().filter_map(|(n, shot)| smalls.keep(small_of(n as i64, shot).unwrap())).count();
        assert_eq!((gone, smalls.made.len()), (3, KEPT));
        assert_eq!((smalls.made[0].number, smalls.made[0].image.as_bytes(0).unwrap()[0]), (3, 3), "the first three went");
        // the frame was written over: its new picture takes the place of the old one, and no other goes for it
        let old = smalls.keep(small_of(10, &shots[20]).unwrap()).unwrap();
        assert_eq!((old.as_bytes(0).unwrap()[0], smalls.made.len()), (10, KEPT));
        assert_eq!(smalls.made.iter().filter(|s| s.number == 10).map(|s| s.image.as_bytes(0).unwrap()[0]).collect::<Vec<_>>(), [20]);
    }

    #[test]
    fn the_bubble_stands_over_its_frame_and_never_leaves_the_strip() {
        let strip = (300., 900.);
        assert_eq!(left_side(600., 40., strip), 580.);
        assert_eq!([300., 310., 324.].map(|x| left_side(x, 40., strip)), [300. + MARGIN; 3]);
        assert_eq!([900., 890., 876.].map(|x| left_side(x, 40., strip)), [900. - MARGIN - 40.; 3]);
        // a long sentence in a narrow pane is cut on its right, where it ends
        assert_eq!(left_side(350., 200., (300., 400.)), 300. + MARGIN);
    }

    #[test]
    fn the_small_picture_keeps_its_shape_and_its_colours() {
        let two_halves: Vec<u8> = (0..400 * 200).flat_map(|i| if i % 400 < 200 { [10, 20, 30, 255] } else { [200, 100, 50, 255] }).collect();
        let (w, h, out) = shrunk(&two_halves, (400, 200), (100, 100)).unwrap();
        assert_eq!((w, h, out.len()), (100, 50, 100 * 50 * 4));
        assert_eq!((&out[..4], &out[99 * 4..100 * 4]), (&[10, 20, 30, 255][..], &[200, 100, 50, 255][..]));
        // a picture smaller than the room stays as it is, a thin one keeps a pixel
        assert_eq!(shrunk(&two_halves[..4 * 6], (3, 2), (100, 100)), Some((3, 2, two_halves[..4 * 6].to_vec())));
        assert_eq!(shrunk(&two_halves[..4 * 400], (400, 1), (100, 100)).map(|p| (p.0, p.1)), Some((100, 1)));
        assert_eq!(shrunk(&[], (400, 1), (100, 100)), None);
    }
}
