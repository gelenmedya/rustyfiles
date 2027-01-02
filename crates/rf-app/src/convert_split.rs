//! The convert window's picture: before on the left of a line that can be moved, after on its right, the whole of it or one pixel of the
//! result on one pixel of the screen.
//!
//! All sizes here are in the screen's own pixels, so that a result shown one to one is copied and not resampled: the difference between
//! two qualities is in single pixels. What a part of the result looks like is asked with [`Placed::view`]; until the answer is there, the
//! part that was shown is drawn where it belongs now.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::*;

use crate::convert_preview::View;

const WHOLE: [f64; 4] = [0.0, 0.0, 1.0, 1.0];

/// How the picture is looked at.
pub(crate) struct Split {
    /// One to one, else the whole picture.
    pub one_to_one: bool,
    /// What is in the middle of the room when the picture is larger than it, as shares of its sides.
    centre: [f64; 2],
    /// Where the line is, as a share of the room's width.
    pub line: f32,
    /// The room for the picture, as it was drawn last.
    pub room: Rc<Cell<Bounds<Pixels>>>,
    grab: Option<Grab>,
}

/// What the pressed mouse button moves.
#[derive(Clone, Copy)]
enum Grab {
    Line,
    /// The picture, from where the pointer was last.
    Picture(Point<Pixels>),
}

impl Default for Split {
    fn default() -> Self {
        Split { one_to_one: false, centre: [0.5; 2], line: 0.5, room: Rc::default(), grab: None }
    }
}

impl Split {
    /// Where a result of this size is; `None` before the room was drawn for the first time. While the size is not known the whole of it
    /// is looked at.
    pub fn placed(&self, size: Option<(u32, u32)>, scale: f32) -> Option<Placed> {
        let room = self.room.get().size;
        let side = |v: Pixels| (f32::from(v) * scale).floor() as u32;
        let room = (side(room.width), side(room.height));
        (room.0 > 0 && room.1 > 0).then(|| Placed::new(self.one_to_one && size.is_some(), self.centre, size.unwrap_or((1, 1)), room))
    }

    /// The button went down: on the line, or anywhere in a picture that is there whole, it takes the line; else the picture.
    pub fn press(&mut self, at: Point<Pixels>) {
        let room = self.room.get();
        let to_line = f32::from(at.x - room.left()) - self.line * f32::from(room.size.width);
        if self.one_to_one && to_line.abs() > 16.0 {
            self.grab = Some(Grab::Picture(at));
        } else {
            self.grab = Some(Grab::Line);
            self.line_to(at);
        }
    }

    /// The pointer moved. Whether something moved with it.
    pub fn drag(&mut self, ev: &MouseMoveEvent, placed: Option<Placed>, scale: f32) -> bool {
        // (the button can be let go outside the window)
        let Some(grab) = self.grab.filter(|_| ev.pressed_button == Some(MouseButton::Left)) else {
            self.grab = None;
            return false;
        };
        match grab {
            Grab::Line => self.line_to(ev.position),
            Grab::Picture(last) => {
                self.grab = Some(Grab::Picture(ev.position));
                let by = ev.position - last;
                if let Some(placed) = placed {
                    self.centre = placed.moved(self.centre, [f32::from(by.x) * scale, f32::from(by.y) * scale]);
                }
            }
        }
        true
    }

    fn line_to(&mut self, at: Point<Pixels>) {
        let room = self.room.get();
        self.line = (f32::from(at.x - room.left()) / f32::from(room.size.width).max(1.0)).clamp(0.0, 1.0);
    }
}

/// Where the result is on the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Placed {
    /// Its left and top edge from the room's; below 0 when it begins outside.
    at: [i64; 2],
    /// How large all of it is drawn.
    size: [u32; 2],
    room: [u32; 2],
}

impl Placed {
    fn new(one_to_one: bool, centre: [f64; 2], size: (u32, u32), room: (u32, u32)) -> Placed {
        // (a small picture is not made larger: its pixels are what is looked at)
        let drawn = if one_to_one { size } else { View { part: WHOLE, room }.cut(size).1 };
        let at = |centre: f64, drawn: u32, room: u32| {
            if drawn <= room { i64::from((room - drawn) / 2) } else { -((centre * f64::from(drawn) - f64::from(room) / 2.0).round().clamp(0.0, f64::from(drawn - room)) as i64) }
        };
        Placed { at: [at(centre[0], drawn.0, room.0), at(centre[1], drawn.1, room.1)], size: [drawn.0, drawn.1], room: [room.0, room.1] }
    }

    /// The part of the result that is on the screen.
    pub fn view(&self) -> View {
        let along = |i: usize| {
            let (size, start) = (f64::from(self.size[i]), (-self.at[i]).max(0) as f64);
            (start / size, f64::from(self.size[i].min(self.room[i])) / size)
        };
        let ((x, w), (y, h)) = (along(0), along(1));
        View { part: [x, y, w, h], room: (self.room[0], self.room[1]) }
    }

    /// The middle after the picture was dragged by `by`; it stops where the picture's edge meets the room's.
    fn moved(&self, centre: [f64; 2], by: [f32; 2]) -> [f64; 2] {
        std::array::from_fn(|i| {
            let (size, room) = (f64::from(self.size[i]), f64::from(self.room[i]));
            let edge = (room / size / 2.0).min(0.5);
            (centre[i].clamp(edge, 1.0 - edge) - f64::from(by[i]) / size).clamp(edge, 1.0 - edge)
        })
    }

    /// Where a part of the result (shares of its sides) is: left, top, width and height.
    fn of(&self, part: [f64; 4]) -> [f64; 4] {
        let along = |i: usize| ((self.at[i] as f64 + part[i] * f64::from(self.size[i])).round(), (part[i + 2] * f64::from(self.size[i])).round());
        let ((x, w), (y, h)) = (along(0), along(1));
        [x, y, w, h]
    }
}

/// What is drawn: a part of the picture before and after.
#[derive(Clone)]
pub(crate) struct Pictures {
    /// The part of the result, as shares of its sides.
    pub part: [f64; 4],
    pub before: Arc<RenderImage>,
    /// `None` when the result cannot be shown: before is drawn on both sides of the line.
    pub after: Option<Arc<RenderImage>>,
}

/// The edge of the line and of its handle.
pub(crate) fn line_edge() -> Hsla {
    black().opacity(0.35)
}

/// Draws the pictures into `room`, on a checkerboard where they are see-through, and the line.
pub(crate) fn paint(room: Bounds<Pixels>, placed: Placed, pictures: &Pictures, line: f32, dark: bool, window: &mut Window) {
    let scale = window.scale_factor();
    // (from whole pixels of the screen, or a picture shown one to one would lie between them)
    let origin = room.origin.map(|v| (f32::from(v) * scale).round());
    let bounds = |[x, y, w, h]: [f64; 4]| {
        Bounds::new(point(px((origin.x + x as f32) / scale), px((origin.y + y as f32) / scale)), size(px(w as f32 / scale), px(h as f32 / scale)))
    };
    let picture = bounds(placed.of(pictures.part));
    let split = room.left() + px((f32::from(room.size.width) * line * scale).round() / scale);
    let left = Bounds::from_corners(room.origin, point(split, room.bottom()));
    let right = Bounds::from_corners(point(split, room.top()), room.bottom_right());

    let seen = room.intersect(&picture);
    let tile = crate::look::viewers::image::checker(dark);
    let step = 1024.0 / scale;
    for row in 0..(f32::from(seen.size.height) / step).ceil().max(0.0) as u32 {
        for column in 0..(f32::from(seen.size.width) / step).ceil().max(0.0) as u32 {
            let at = seen.origin + point(px(column as f32 * step), px(row as f32 * step));
            let _ = window.paint_image(seen, Bounds::new(at, size(px(step), px(step))), Corners::default(), tile.clone(), 0, false);
        }
    }
    let after = pictures.after.as_ref().unwrap_or(&pictures.before);
    for (half, image) in [(left, &pictures.before), (right, after)] {
        let _ = window.paint_image(half, picture, Corners::default(), image.clone(), 0, false);
    }
    if pictures.after.is_some() {
        // (white with a thin dark edge: it is seen on a white picture too)
        for (half, color) in [(2., line_edge()), (1., white())] {
            window.paint_quad(fill(Bounds::new(point(split - px(half), room.top()), size(px(2. * half), room.size.height)), color));
        }
    }
}

#[cfg(test)]
mod tests {
    // named one by one: `super::*` would bring in GPUI's `test` attribute
    use super::{Placed, View};

    #[test]
    fn the_whole_picture_is_in_the_middle_and_not_made_larger() {
        let p = Placed::new(false, [0.5; 2], (3840, 2160), (960, 960));
        assert_eq!((p.at, p.size), ([0, 210], [960, 540]));
        assert_eq!(p.view(), View { part: [0.0, 0.0, 1.0, 1.0], room: (960, 960) });
        let p = Placed::new(false, [0.5; 2], (64, 48), (960, 960));
        assert_eq!((p.at, p.size), ([448, 456], [64, 48]));
    }

    #[test]
    fn one_to_one_every_pixel_of_the_result_is_one_of_the_screen() {
        for (size, room) in [((3840, 2160), (961, 540)), ((1001, 333), (400, 500)), ((7, 5), (400, 500))] {
            for centre in [[0.5, 0.5], [0.0, 1.0], [0.337, 0.71]] {
                let p = Placed::new(true, centre, size, room);
                let ([x, y, w, h], shown) = p.view().cut(size);
                assert_eq!((w, h), shown, "copied, not resampled");
                assert_eq!((w, h), (size.0.min(room.0), size.1.min(room.1)));
                // and it is drawn where it belongs, at its size
                assert_eq!(p.of(p.view().part), [p.at[0].max(0) as f64, p.at[1].max(0) as f64, f64::from(w), f64::from(h)]);
                assert_eq!([i64::from(x), i64::from(y)], p.at.map(|v| (-v).max(0)));
            }
        }
    }

    #[test]
    fn a_dragged_picture_stops_at_its_edge_and_comes_back_at_once() {
        let size = (1000, 1000);
        let p = Placed::new(true, [0.5; 2], size, (400, 2000));
        let end = p.moved([0.5; 2], [-5000.0, 300.0]);
        assert_eq!(end, [0.8, 0.5], "the right edge; it fits in the height");
        assert_eq!(Placed::new(true, end, size, (400, 2000)).at, [-600, 500]);
        assert_eq!(Placed::new(true, p.moved(end, [100.0, 0.0]), size, (400, 2000)).at[0], -500);
        // (a middle left outside by a larger window does not have to be dragged back first)
        assert!((p.moved([0.0, 0.5], [-100.0, 0.0])[0] - 0.3).abs() < 1e-9);
    }

    #[test]
    fn an_older_part_is_drawn_where_it_belongs_now() {
        let p = Placed::new(true, [0.5; 2], (2000, 1000), (1000, 1000));
        assert_eq!(p.of([0.0, 0.0, 1.0, 1.0]), [-500.0, 0.0, 2000.0, 1000.0]);
        assert_eq!(p.of([0.5, 0.5, 0.25, 0.5]), [500.0, 500.0, 500.0, 500.0]);
    }
}
