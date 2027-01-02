//! A picture and the name beside it on one level.
//!
//! A row centres the line of a text by its ascent and descent, not by its letters. In Segoe UI the ascent is 1.079 em, the descent
//! 0.251 and a capital 0.700, so a capital stands 0.064 em under the middle of its line, while the picture beside it stands exactly in
//! the middle: with the baseline rounded to a whole pixel the name sat 1 to 2 px lower than its icon. How far depends on the
//! font (Arial and Cascadia Mono have next to nothing of it), so it is read from the font in use, not written down here.

use gpui::{
    AbsoluteLength, AnyElement, App, Bounds, Display, Element, ElementId, Font, GlobalElementId, InspectorElementId, IntoElement, LayoutId, ParentElement, Pixels, Style,
    Styled, TextStyleRefinement, TextSystem, Window, point, px,
};

/// A picture lowered to the capitals of the text in the same row. For rows with several texts on one baseline (name, size, date):
/// they and the rename box stay where they are.
pub fn picture(child: impl IntoElement) -> OnOneLevel {
    OnOneLevel { child: child.into_any_element(), moves: Moves::Picture, text_size: None }
}

/// A box of text raised until its capitals are in the middle of the box, for a bar whose icons all stand in the middle already. The
/// box has to be as tall as the bar's row: the line's own box is rounded to whole pixels by itself and can be half a pixel off.
pub fn text(child: impl IntoElement) -> OnOneLevel {
    OnOneLevel { child: child.into_any_element(), moves: Moves::Text, text_size: None }
}

/// A name in a bar, in a box as tall as its parent (which needs a height of its own).
pub fn name(name: impl IntoElement) -> OnOneLevel {
    text(gpui::div().h_full().min_w_0().flex().items_center().child(name))
}

/// The text of a field in a bar, on the line of the names beside it: in a box as tall as theirs.
pub(crate) fn typed(field: impl IntoElement) -> OnOneLevel {
    text(gpui::div().h(px(24.)).flex_1().min_w_0().flex().items_center().child(field))
}

#[derive(Clone, Copy, PartialEq)]
enum Moves {
    Picture,
    Text,
}

pub struct OnOneLevel {
    child: AnyElement,
    moves: Moves,
    text_size: Option<AbsoluteLength>,
}

impl OnOneLevel {
    /// The name's text size, where the row sets it on the name alone.
    pub fn text_size(mut self, size: impl Into<AbsoluteLength>) -> Self {
        self.text_size = Some(size.into());
        self
    }
}

/// To a whole device pixel, a half towards zero, as GPUI places boxes and glyphs.
fn whole(v: f32) -> f32 {
    (v.abs() - 0.5).ceil().copysign(v)
}

/// How much to add to the `offset` elements are drawn with, for them to move by `shift` whole device pixels. The offset is rounded
/// by itself: in a list whose rows start at half a pixel (125 %), adding the shift alone moved them by one pixel more or less.
fn moved_by(offset: f32, shift: f32, scale: f32) -> f32 {
    (whole(offset * scale) + shift) / scale - offset
}

/// The line of text a row draws, in device pixels.
#[derive(Clone, Copy)]
pub struct Line {
    height: f32,
    ascent: f32,
    descent: f32,
    capital: f32,
}

impl Line {
    fn current(window: &Window) -> Self {
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        // (as the text measures itself; `Window::line_height` rounds to a whole pixel before the scale: 29 px for 28 at 125 %)
        let height = window.pixel_snap(style.line_height.to_pixels(font_size.into(), window.rem_size()));
        Self::new(window.text_system(), &style.font(), font_size, height, window.scale_factor())
    }

    fn new(ts: &TextSystem, font: &Font, font_size: Pixels, height: Pixels, scale: f32) -> Self {
        let font = ts.resolve_font(font);
        let device = |v: Pixels| f32::from(v) * scale;
        Self {
            height: device(height),
            ascent: device(ts.ascent(font, font_size)),
            // (a font's own descent is negative, on Windows, Linux and macOS alike; the line GPUI draws has it positive)
            descent: device(ts.descent(font, font_size)).abs(),
            capital: device(ts.cap_height(font, font_size)),
        }
    }

    /// The middle of a capital in a line whose box starts at `top`. The baseline is drawn on a whole pixel.
    fn capital_middle(&self, top: f32) -> f32 {
        let baseline = whole(top + (self.height - self.ascent - self.descent) / 2. + self.ascent);
        baseline - self.capital / 2.
    }

    /// How far a picture from `top`, `height` tall, moves to stand level with the capitals of the line that starts at `line_top`.
    fn picture_shift(&self, line_top: f32, top: f32, height: f32) -> f32 {
        // (a font that does not say how tall its capitals are: nothing moves)
        if self.capital <= 0. {
            return 0.;
        }
        whole(self.capital_middle(line_top) - height / 2. - top)
    }

    /// How far the text in a box from `top`, `height` tall, moves for its capitals to stand in the middle of the box: on the pixel
    /// where an icon of 16, 20 or 24 px has its middle there.
    fn text_shift(&self, top: f32, height: f32) -> f32 {
        if self.capital <= 0. {
            return 0.;
        }
        let middle = top + height / 2.;
        whole(whole(middle) - self.capital_middle(whole(middle - self.height / 2.)))
    }
}

impl Element for OnOneLevel {
    type RequestLayoutState = (Line, LayoutId);
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, Self::RequestLayoutState) {
        let size = self.text_size.map(|size| TextStyleRefinement { font_size: Some(size), ..Default::default() });
        let line = window.with_text_style(size, |window| Line::current(window));
        let child = self.child.request_layout(window, cx);
        let own = match self.moves {
            // (a box as tall as the text's line: the row puts both at the same height, rounding included, so the line's place is known
            // here without asking the text)
            Moves::Picture => {
                let mut style = Style { display: Display::Flex, align_items: Some(gpui::AlignItems::Center), flex_shrink: 0., ..Default::default() };
                style.size.height = px(line.height / window.scale_factor()).into();
                window.request_layout(style, [child], cx)
            }
            Moves::Text => child,
        };
        (own, (line, child))
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, (line, child): &mut Self::RequestLayoutState, window: &mut Window, cx: &mut App) {
        let scale = window.scale_factor();
        let top = f32::from(bounds.top()) * scale;
        let shift = match self.moves {
            Moves::Picture => {
                let picture = window.layout_bounds(*child);
                line.picture_shift(top, f32::from(picture.top()) * scale, f32::from(picture.size.height) * scale)
            }
            Moves::Text => line.text_shift(top, f32::from(bounds.size.height) * scale),
        };
        let down = moved_by(f32::from(window.element_offset().y), shift, scale);
        window.with_element_offset(point(px(0.), px(down)), |window| self.child.prepaint(window, cx));
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut Self::RequestLayoutState, _: &mut (), window: &mut Window, cx: &mut App) {
        self.child.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{Line, moved_by, whole};

    fn line(ascent: f32, descent: f32, capital: f32, font_px: f32, height: f32) -> Line {
        Line { height, ascent: ascent * font_px, descent: descent * font_px, capital: capital * font_px }
    }

    #[test]
    fn a_picture_is_level_with_the_capitals_at_every_size_and_scale() {
        for (ascent, descent, capital) in [(1.079, 0.251, 0.7), (0.905, 0.212, 0.716), (0.977, 0.195, 0.7)] {
            for scale in [1., 1.25, 1.5, 1.75, 2.] {
                for text in [0.87, 1., 1.06, 1.25] {
                    let font_px = 14. * text * scale;
                    let l = line(ascent, descent, capital, font_px, (font_px * 1.6).round());
                    let picture = (16. * text * scale).round();
                    for row in 0..8 {
                        // the middle of a row of 42.5 px, as at 34 px and 125 %
                        let middle = 100. + 42.5 * row as f32 + 21.25;
                        let (line_top, top) = (whole(middle - l.height / 2.), whole(middle - picture / 2.));
                        let off = l.capital_middle(line_top) - (top + l.picture_shift(line_top, top, picture) + picture / 2.);
                        assert!(off.abs() <= 0.51, "{off} px off at scale {scale}, text {text}, row {row}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_text_is_raised_to_the_middle_of_its_box() {
        // Segoe UI at 14 px and 125 %, in a line of 28 px of a 30 px box
        let l = line(1.079, 0.251, 0.7, 17.5, 28.);
        assert_eq!(l.text_shift(1., 28.), -1.);
        // Arial's capitals are in the middle already
        assert_eq!(line(0.905, 0.212, 0.716, 17.5, 28.).text_shift(1., 28.), 0.);
    }

    #[test]
    fn a_name_in_a_bar_stands_where_the_icons_do() {
        // the address bar: 24 px tall with icons of 16 px, Segoe UI at 14 px
        for (scale, shift) in [(1., 0.), (1.25, -1.), (1.5, -2.)] {
            let l = line(1.079, 0.251, 0.7, 14. * scale, whole(14. * 1.618034 * scale));
            assert_eq!(l.text_shift(0., whole(24. * scale)), shift, "at {scale}");
            let icon = whole((whole(24. * scale) - 16. * scale) / 2.) + 8. * scale;
            let off = l.capital_middle(whole((whole(24. * scale) - l.height) / 2.)) + shift - icon;
            assert!(off.abs() <= 0.51, "{off} px off at {scale}");
        }
    }

    #[test]
    fn a_shift_is_as_many_pixels_wherever_the_row_starts() {
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            for quarter in 0..400 {
                let offset = quarter as f32 / 4. / scale;
                for shift in [-2., -1., 0., 1., 2.] {
                    let moved = whole((offset + moved_by(offset, shift, scale)) * scale) - whole(offset * scale);
                    assert_eq!(moved, shift, "from {offset} at {scale}");
                }
            }
        }
    }

    #[test]
    fn nothing_moves_for_a_font_without_a_capital_height() {
        let l = line(1.079, 0.251, 0., 17.5, 28.);
        assert_eq!((l.picture_shift(1., 5., 20.), l.text_shift(1., 28.)), (0., 0.));
    }

    /// The numbers of real fonts, as the platform gives them, against the line it lays out: a sign or a unit read wrongly puts every
    /// row off by some pixels.
    #[cfg(windows)]
    #[test]
    fn the_line_is_the_one_windows_draws() {
        use gpui::{FontRun, TextSystem, font, px};
        let platform = gpui_platform_windows::text_system().unwrap();
        let ts = TextSystem::new(platform.clone());
        for family in ["Segoe UI", "Arial", "Consolas"] {
            for scale in [1., 1.25, 1.5, 1.75, 2.] {
                for font_px in [12., 14., 14.84, 17.5] {
                    let run = FontRun { len: 1, font_id: ts.resolve_font(&font(family)) };
                    let drawn = platform.layout_line("H", px(font_px * scale), &[run]);
                    let (ascent, descent) = (f32::from(drawn.ascent), f32::from(drawn.descent));
                    let height = (font_px * 1.618 * scale).round();
                    let l = Line::new(&ts, &font(family), px(font_px), px(height / scale), scale);
                    let what = format!("{family} {font_px} px at {scale}");
                    assert!((l.ascent - ascent).abs() < 0.01 && (l.descent - descent).abs() < 0.01, "{what}: {ascent} {descent}");
                    assert!(l.capital > 0.6 * font_px * scale && l.capital < 0.8 * font_px * scale, "{what}: {}", l.capital);
                    // the capitals of the drawn line end in the middle of the bar, and a picture in the middle of a row goes to them
                    let baseline = |top: f32| whole(top + (height - ascent - descent) / 2. + ascent);
                    let shift = l.text_shift(0., 40. * scale);
                    let off = baseline(whole((40. * scale - height) / 2.)) + shift - l.capital / 2. - 20. * scale;
                    assert!(off.abs() <= 0.51, "{what}: the name is {off} px off");
                    let picture = (16. * scale).round();
                    let top = whole((height - picture) / 2.);
                    let off = top + l.picture_shift(0., top, picture) + picture / 2. - (baseline(0.) - l.capital / 2.);
                    assert!(off.abs() <= 0.51, "{what}: the picture is {off} px off");
                    assert!(shift.abs() <= 0.12 * font_px * scale + 1., "{what}: the name goes {shift} px");
                }
            }
        }
    }
}
