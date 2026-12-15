use std::ops::Range;

use gpui_kit::{
    AbsoluteLength, AnyElement, App, Bounds, ContentMask, Context, Element, ElementId, Entity, GlobalElementId, Hsla, InspectorElementId,
    IntoElement, KeyDownEvent, LayoutId, Pixels, TextRun, Window,
    base::input::{InputBaseState, InputModeKind},
    fill, point, size,
};
use unicode_bidi::{BidiClass, BidiInfo, Level, bidi_class};
use unicode_segmentation::UnicodeSegmentation;

pub fn display_text(text: &str) -> String {
    if text.starts_with('\u{2067}') && text.ends_with('\u{2069}') {
        return text.to_owned();
    }
    if first_strong_is_rtl(text) {
        format!("\u{2067}{text}\u{2069}")
    } else {
        text.to_owned()
    }
}

/// The drive card capacity line with its free word between the two sizes. The line opens with the free size and its Latin unit is the first strong character. A plain line is then laid out left to right and the Arabic free word pulls the number and unit pairs apart. Each pair keeps its own left to right isolate here. The whole line takes a right to left isolate when the free word needs one so it reads in Arabic order. (issue 2588)
pub fn capacity_line(free: &str, free_word: &str, total: &str) -> String {
    if has_rtl(free_word) {
        format!("\u{2067}\u{2066}{free}\u{2069} {free_word} / \u{2066}{total}\u{2069}\u{2069}")
    } else {
        format!("{free} {free_word} / {total}")
    }
}

pub fn handle_key_down<T: 'static, M: InputModeKind>(
    state: &Entity<InputBaseState<M>>,
    ev: &KeyDownEvent,
    cx: &mut Context<T>,
) {
    let modifiers = &ev.keystroke.modifiers;
    if modifiers.control || modifiers.alt || modifiers.platform {
        return;
    }

    let key = match ev.keystroke.key.as_str() {
        "left" => VisualDirection::Left,
        "right" => VisualDirection::Right,
        _ => return,
    };
    let text = state.read(cx).value();
    let Some((range, reversed)) = move_selection(
        &text,
        state.read(cx).selected_range(),
        state.read(cx).cursor(),
        state.read(cx).is_selection_reversed(),
        key,
        modifiers.shift,
    ) else {
        return;
    };

    state.update(cx, |input, cx| {
        input.set_selected_range_with_direction(range, reversed, cx)
    });
    cx.stop_propagation();
}

#[derive(Clone, Copy)]
enum VisualDirection {
    Left,
    Right,
}

pub fn first_strong_is_rtl(text: &str) -> bool {
    text.chars()
        .find_map(|c| match bidi_class(c) {
            BidiClass::R | BidiClass::AL => Some(true),
            BidiClass::L => Some(false),
            _ => None,
        })
        .unwrap_or(false)
}

pub fn has_rtl(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(bidi_class(c), BidiClass::R | BidiClass::AL))
}

fn visual_boundaries(text: &str) -> Vec<usize> {
    let base_level = if first_strong_is_rtl(text) {
        Level::rtl()
    } else {
        Level::ltr()
    };
    let bidi = BidiInfo::new(text, Some(base_level));
    if bidi.paragraphs.is_empty() {
        return vec![0];
    }
    let mut boundaries = Vec::with_capacity(text.len() + 1);
    for paragraph in &bidi.paragraphs {
        let mut line_end = paragraph.range.end;
        while line_end > paragraph.range.start {
            let Some(ch) = text[paragraph.range.start..line_end].chars().next_back() else {
                break;
            };
            if bidi_class(ch) == BidiClass::B {
                line_end -= ch.len_utf8();
            } else {
                break;
            }
        }
        let line_range = paragraph.range.start..line_end;
        if line_range.is_empty() {
            if boundaries.last() != Some(&line_range.start) {
                boundaries.push(line_range.start);
            }
            continue;
        }
        let levels = bidi.reordered_levels(paragraph, line_range.clone());
        let para_text = &text[line_range.clone()];
        let graphemes: Vec<(usize, usize, Level)> = para_text
            .grapheme_indices(true)
            .map(|(rel_start, grapheme)| {
                let start = line_range.start + rel_start;
                (start, start + grapheme.len(), levels[start])
            })
            .collect();
        let g_levels: Vec<Level> = graphemes.iter().map(|(_, _, level)| *level).collect();
        let order = BidiInfo::reorder_visual(&g_levels);

        for index in order {
            let (start, end, level) = graphemes[index];
            let pair = if level.is_rtl() {
                [end, start]
            } else {
                [start, end]
            };
            for boundary in pair {
                if boundaries.last() != Some(&boundary) {
                    boundaries.push(boundary);
                }
            }
        }
    }
    if boundaries.is_empty() {
        boundaries.push(0);
    }
    boundaries
}

fn move_selection(
    text: &str,
    range: Range<usize>,
    cursor: usize,
    reversed: bool,
    direction: VisualDirection,
    extend: bool,
) -> Option<(Range<usize>, bool)> {
    if !has_rtl(text) {
        return None;
    }

    let boundaries = visual_boundaries(text);
    let step = match direction {
        VisualDirection::Left => -1isize,
        VisualDirection::Right => 1,
    };

    if !extend && !range.is_empty() {
        let edge = boundaries
            .iter()
            .enumerate()
            .filter(|(_, offset)| range.start <= **offset && **offset <= range.end)
            .map(|(position, offset)| (position, *offset));
        let edge = match step {
            -1 => edge.min_by_key(|(position, _)| *position),
            _ => edge.max_by_key(|(position, _)| *position),
        }
        .map(|(_, offset)| offset)
        .unwrap_or(cursor);
        return Some((edge..edge, false));
    }

    let positions: Vec<usize> = boundaries
        .iter()
        .enumerate()
        .filter_map(|(i, offset)| (*offset == cursor).then_some(i))
        .collect();
    let position = if step < 0 {
        positions.iter().rev().copied().find(|i| *i > 0)
    } else {
        positions
            .iter()
            .copied()
            .find(|i| *i + 1 < boundaries.len())
    };
    let next = position
        .and_then(|i| i.checked_add_signed(step))
        .map(|i| boundaries[i])
        .unwrap_or(cursor);

    let anchor = if extend {
        if range.is_empty() {
            cursor
        } else if reversed {
            range.end
        } else {
            range.start
        }
    } else {
        next
    };
    let (start, end) = if extend {
        (anchor.min(next), anchor.max(next))
    } else {
        (next, next)
    };
    Some((start..end, extend && next < anchor))
}

/// The selection of a text box whose text has right-to-left letters, drawn by us (see [`selection_spans`]).
///
/// gpui-base paints a selection as one band from the x of its first byte to the x of its last (`layout_range_corners`,
/// through `x_for_index`). In right-to-left text reading order runs the other way on the screen, so F2 on
/// "מסמך חדש 2.png" lit only the "מ" beside ".png" although the whole name was selected (typing replaced all of it).
/// This wraps the box: under it, the selected letters are lit where they are drawn, and the toolkit's band is made clear
/// for that frame. Boxes without right-to-left letters are left to the toolkit as before.

// Click-to-caret mapping probe (issue 2863): the rename box's click resolution, end to end.
//
// The Details/List/Columns and Cards rename boxes wrap the kit input in this module's
// `selection` and lift it by 2 px (`RENAME_TEXT_LIFT`); the reporter finds the caret a glyph
// short of where the click was made, as if the click's x were read against a text origin
// shifted right of the drawn one. The kit's scan (`closest_index_for_x`) itself was measured
// correct, so the probe drives the real stack: it shapes the text in the box's own font,
// places the selection at every caret position in turn, reads the caret's painted x from the
// toolkit's published geometry, then clicks at the painted position of each boundary (and at
// three-quarter points inside each glyph) and reads back the landed index. The painted x is
// the ground truth a user clicks on; any systematic shift between the two shows up here.
// The caret x is taken from `range_to_bounds` of the collapsed caret range, which the toolkit
// computes as text origin plus `x_for_index` of the same shaped line it paints.
#[cfg(test)]
mod click_probe {
    use gpui_pre::{TestAppContext, VisualTestContext};
    use gpui_kit::base::input::{InputBaseState, InputModeKind};
    use gpui_kit::component::{Sizable as _, input::{InputState, TextareaState}};
    use gpui_kit::{
        AbsoluteLength, AnyElement, App, AppContext, Context, Entity, IntoElement, Modifiers, MouseButton, ParentElement, Styled, Window, WindowHandle, div, point, px,
    };

    use super::selection;

    /// The probe window's root: the rename editor in a fixed 500x40 frame. The editor element is
    /// rebuilt on every render (as the rows rebuild it each frame), so the root holds the input
    /// entity and rebuilds the element from it, through the same `rtl::selection` wrap the rows use.
    struct ProbeRoot<M: InputModeKind> {
        input: Entity<InputBaseState<M>>,
        element: fn(&Entity<InputBaseState<M>>) -> AnyElement,
        boxed: bool,
    }

    impl<M: InputModeKind> gpui_kit::Render for ProbeRoot<M> {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            if self.boxed {
                // The Details/List/Columns and Cards rename container, verbatim from
                // folder_view.rs (border, RENAME_INSET padding, negative margins): the
                // negative margins shift the box left of its slot, so the painted text and
                // the input's own bounds must still agree after the shift (issue 2863).
                const RENAME_INSET: f32 = 5.;
                div()
                    .w(px(500.))
                    .h(px(64.))
                    .pt(px(20.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(24.))
                            .ml(px(-RENAME_INSET))
                            .mr(px(-(RENAME_INSET + 2.)))
                            .px(px(RENAME_INSET - 1.))
                            .border_1()
                            .child((self.element)(&self.input)),
                    )
            } else {
                div().w(px(500.)).h(px(40.)).child((self.element)(&self.input))
            }
        }
    }

    fn rename_box<M: InputModeKind>(
        cx: &mut TestAppContext,
        make: impl FnOnce(&mut Window, &mut App) -> Entity<InputBaseState<M>> + 'static,
        element: fn(&Entity<InputBaseState<M>>) -> AnyElement,
        boxed: bool,
    ) -> (Entity<InputBaseState<M>>, WindowHandle<ProbeRoot<M>>)
    where
        M: 'static,
    {
        let mut made: Option<Entity<InputBaseState<M>>> = None;
        let window = cx.update(|cx| {
            crate::init(cx);
            cx.open_window(Default::default(), |window, cx| {
                let state = make(window, cx);
                made = Some(state.clone());
                cx.new(|_| ProbeRoot { input: state, element, boxed })
            })
            .unwrap()
        });
        (made.unwrap(), window)
    }

    fn rename_single_element(state: &Entity<InputState>) -> AnyElement {
        selection(state, AbsoluteLength::from(px(14.)), crate::text_menu::input(state).appearance(false).small().px_0().text_size(px(14.)).mt(px(-2.))).into_any_element()
    }

    fn rename_single(cx: &mut TestAppContext, text: &str) -> (Entity<InputState>, WindowHandle<ProbeRoot<gpui_kit::component::input::InputMode>>) {
        rename_box_in(cx, text, false)
    }

    fn rename_boxed_single(cx: &mut TestAppContext, text: &str) -> (Entity<InputState>, WindowHandle<ProbeRoot<gpui_kit::component::input::InputMode>>) {
        rename_box_in(cx, text, true)
    }

    fn rename_box_in(cx: &mut TestAppContext, text: &str, boxed: bool) -> (Entity<InputState>, WindowHandle<ProbeRoot<gpui_kit::component::input::InputMode>>) {
        let text = text.to_string();
        rename_box(
            cx,
            move |window, cx| cx.new(|cx| InputState::new(window, cx).default_value(text.to_string())),
            rename_single_element,
            boxed,
        )
    }

    fn rename_multi_element(state: &Entity<TextareaState>) -> AnyElement {
        selection(state, AbsoluteLength::from(px(14.)), crate::text_menu::textarea(state).appearance(false).small().px_0().text_size(px(14.)).mt(px(-2.))).into_any_element()
    }

    fn rename_multi(cx: &mut TestAppContext, text: &str) -> (Entity<TextareaState>, WindowHandle<ProbeRoot<gpui_kit::component::input::TextareaMode>>) {
        let text = text.to_string();
        rename_box(
            cx,
            move |window, cx| cx.new(|cx| TextareaState::new(window, cx).default_value(text.to_string())),
            rename_multi_element,
            false,
        )
    }

    /// The painted x of the caret at byte offset `index`, and the y of the text's line centre:
    /// `range_to_bounds` of the collapsed range is the toolkit's own caret geometry.
    fn caret_x<M: InputModeKind>(
        cx: &mut VisualTestContext,
        input: &Entity<InputBaseState<M>>,
        index: usize,
    ) -> (f32, f32) {
        input.read_with(cx, |state, _| {
            let b = state.range_to_bounds(&(index..index)).expect("caret bounds after a draw");
            (f32::from(b.origin.x), f32::from(b.origin.y + b.size.height / 2.))
        })
    }

    fn click<M: InputModeKind>(cx: &mut VisualTestContext, input: &Entity<InputBaseState<M>>, x: f32, y: f32) -> usize {
        let at = point(px(x), px(y));
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
        input.read_with(cx, |state, _| state.cursor())
    }

    fn sweep<M: InputModeKind>(
        cx: &mut TestAppContext,
        handle: WindowHandle<ProbeRoot<M>>,
        input: &Entity<InputBaseState<M>>,
        text: &str,
        label: &str,
    ) {
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.update(|window, cx| window.draw(cx).clear(cx));
        // Place the caret at the end so every boundary can be read, then sweep the clicks.
        visual.update(|window, cx| {
            input.update(cx, |state, cx| state.focus(window, cx));
        });
        let mut painted: Vec<f32> = Vec::new();
        for index in 0..=text.len() {
            visual.update(|window, cx| {
                input.update(cx, |state, cx| state.set_selected_range(index..index, cx));
            });
            visual.update(|window, cx| window.draw(cx).clear(cx));
            painted.push(caret_x(&mut visual, input, index).0);
        }
        let y = caret_x(&mut visual, input, 0).1;
        for index in 0..text.len() {
            let at = painted[index] + (painted[index + 1] - painted[index]) * 0.75;
            let landed = click(&mut visual, input, at, y);
            assert_eq!(
                landed,
                index + 1,
                "{label}: click at x={at:.2} (75% across glyph {index} of {text:?}, painted boundaries {painted:?}) landed at {landed}"
            );
        }
        for index in 1..=text.len() {
            let landed = click(&mut visual, input, painted[index], y);
            assert_eq!(
                landed, index,
                "{label}: click exactly on painted boundary {index} of {text:?} (x={:.2}, boundaries {painted:?}) landed at {landed}",
                painted[index]
            );
        }
    }

    #[gpui_pre::test]
    fn a_click_past_a_glyphs_midpoint_lands_after_it_in_the_single_line_rename_box(cx: &mut TestAppContext) {
        let (input, handle) = rename_single(cx, "TESTFILE");
        sweep(cx, handle, &input, "TESTFILE", "single-line rename");
    }

    #[gpui_pre::test]
    fn a_click_past_a_glyphs_midpoint_lands_after_it_in_the_boxed_rename(cx: &mut TestAppContext) {
        let (input, handle) = rename_boxed_single(cx, "TESTFILE");
        sweep(cx, handle, &input, "TESTFILE", "boxed single-line rename");
    }

    #[gpui_pre::test]
    fn a_click_past_a_glyphs_midpoint_lands_after_it_in_the_multiline_rename_box(cx: &mut TestAppContext) {
        let (input, handle) = rename_multi(cx, "TESTFILE");
        sweep(cx, handle, &input, "TESTFILE", "multi-line rename");
    }
}

pub fn selection<M: InputModeKind, E: IntoElement>(
    state: &Entity<InputBaseState<M>>,
    font_size: impl Into<AbsoluteLength>,
    input: E,
) -> RtlSelection<M> {
    RtlSelection { state: state.clone(), font_size: font_size.into(), child: input.into_any_element() }
}

pub struct RtlSelection<M: InputModeKind> {
    state: Entity<InputBaseState<M>>,
    /// The box's text size (the kit's box takes the size given to it, which its parent does not see).
    font_size: AbsoluteLength,
    child: AnyElement,
}

impl<M: InputModeKind> IntoElement for RtlSelection<M> {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl<M: InputModeKind> Element for RtlSelection<M> {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        // (the box's own layout: this element adds none)
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) {
        self.child.prepaint(window, cx);
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut (), _: &mut (), window: &mut Window, cx: &mut App) {
        // (after the box's prepaint, which placed its text for this frame, and before its paint, so the band lies under the letters)
        if let Some((bands, view)) = self.bands(window, cx) {
            let color = gpui_kit::component::theme::Theme::global(cx).selection;
            // (a long name scrolled in its box: only the part inside the box)
            window.with_content_mask(Some(ContentMask { bounds: view }), |window| {
                for band in bands {
                    window.paint_quad(fill(band, color));
                }
            });
            let style = kit_input_style(Hsla { a: 0.001, ..color }, cx);
            self.state.update(cx, |s, _| s.set_editor_style(style));
        }
        self.child.paint(window, cx);
    }
}

impl<M: InputModeKind> RtlSelection<M> {
    /// Where the selected letters are drawn, in window coordinates, and the box's text area; `None` leaves the
    /// selection to the toolkit.
    fn bands(&self, window: &mut Window, cx: &App) -> Option<(Vec<Bounds<Pixels>>, Bounds<Pixels>)> {
        let s = self.state.read(cx);
        let text = s.value();
        let range = s.selected_range();
        // (the toolkit shows a selection only in the active window and while the box or its menu has the keyboard)
        if range.is_empty() || !has_rtl(&text) || !window.is_window_active() || !s.has_selection_focus(window, cx) {
            return None;
        }
        // The caret of this frame gives the line's place (scroll and alignment included): the toolkit puts it at the
        // line's origin plus `x_for_index(cursor)` of the same shaped line.
        let caret = s.prepaint_caret_geometry()?;
        let style = window.text_style();
        let run = TextRun { len: text.len(), font: style.font(), color: style.color, background_color: None, underline: None, strikethrough: None };
        let font_size = self.font_size.to_pixels(window.rem_size());
        let line = window.text_system().shape_line(text, font_size, &[run], None);
        let origin_x = caret.cursor_bounds().left() - line.x_for_index(s.cursor());
        let top = caret.cursor_bounds().center().y - caret.line_height() / 2.;
        let glyphs = line.runs.iter().flat_map(|r| r.glyphs.iter().map(|g| (g.index, g.position.x)));
        let bands = selection_spans(glyphs, line.width, range)
            .into_iter()
            .map(|span| Bounds::new(point(origin_x + span.start, top), size(span.end - span.start, caret.line_height())))
            .collect();
        Some((bands, caret.input_bounds()))
    }
}

/// The style gpui-component's `Input` gives its box on every render (gpui-component 0.9.0, `input.rs`), with another
/// selection colour: gpui-base offers no way to read the style back, only to set all of it.
fn kit_input_style(selection: Hsla, cx: &App) -> gpui_kit::base::input::InputEditorStyle {
    let t = gpui_kit::component::theme::Theme::global(cx);
    let hl = &t.highlight_theme;
    gpui_kit::base::input::InputEditorStyle {
        foreground: t.foreground,
        muted_foreground: t.muted_foreground,
        background: hl.style.editor_background.unwrap_or_else(|| t.input_background()),
        border: t.border,
        selection,
        caret: t.caret,
        diagnostics: gpui_kit::base::input::DiagnosticColors {
            error: hl.style.status.error(cx),
            warning: hl.style.status.warning(cx),
            info: hl.style.status.info(cx),
            hint: hl.style.status.hint(cx),
        },
        highlight_styles: hl.clone(),
        editor_invisible: hl.style.editor_invisible,
        editor_active_line: hl.style.editor_active_line,
        editor_gutter_background: hl.style.editor_gutter_background,
        // (a one-line box has nothing to fold)
        fold_icon_renderer: None,
    }
}

/// The x ranges (from the line's origin) where the glyphs of the byte range `range` are drawn, left to right, joined
/// where they touch.
///
/// `glyphs` are the shaped line's (byte index, left x) pairs. A glyph reaches to the next glyph's left edge on the
/// screen, or to the line's end: in a right-to-left run the shaper gives each glyph's left edge too, so this holds in
/// both directions without knowing the runs' levels.
fn selection_spans(glyphs: impl Iterator<Item = (usize, Pixels)>, width: Pixels, range: Range<usize>) -> Vec<Range<Pixels>> {
    let glyphs: Vec<(usize, Pixels)> = glyphs.collect();
    let mut edges: Vec<Pixels> = glyphs.iter().map(|(_, x)| *x).collect();
    edges.push(width);
    edges.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    edges.dedup();
    let mut spans: Vec<Range<Pixels>> = glyphs
        .iter()
        .filter(|(index, _)| range.contains(index))
        .map(|(_, x)| *x..edges.iter().copied().find(|e| e > x).unwrap_or(width))
        .filter(|span| span.end > span.start)
        .collect();
    spans.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));
    let mut joined: Vec<Range<Pixels>> = Vec::with_capacity(spans.len());
    for span in spans {
        match joined.last_mut() {
            Some(last) if span.start <= last.end => last.end = last.end.max(span.end),
            _ => joined.push(span),
        }
    }
    joined
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::px;

    /// (byte index, left x) of a line drawn with every glyph 10 px wide, given in the order the shaper lists them.
    fn line(order: &[usize]) -> Vec<(usize, Pixels)> {
        order.iter().enumerate().map(|(i, ix)| (*ix, px(10. * i as f32))).collect()
    }

    #[test]
    fn a_right_to_left_name_is_lit_where_its_letters_are_drawn() {
        // "אבג.png": the shaper lists the Hebrew run in reading order with its x running right to left
        // (bytes 0, 2, 4 drawn at 20, 10, 0), then ".png" left to right
        let glyphs = vec![(0, px(20.)), (2, px(10.)), (4, px(0.)), (6, px(30.)), (7, px(40.)), (8, px(50.)), (9, px(60.))];
        // the name without its extension: all three letters, one band (the toolkit drew only the "א", 20..30)
        assert_eq!(selection_spans(glyphs.clone().into_iter(), px(70.), 0..6), vec![px(0.)..px(30.)]);
        // one letter in the middle: where it is drawn
        assert_eq!(selection_spans(glyphs.clone().into_iter(), px(70.), 2..4), vec![px(10.)..px(20.)]);
        // the last letter and the extension, side by side in reading order but apart on the screen: two bands
        assert_eq!(selection_spans(glyphs.into_iter(), px(70.), 4..10), vec![px(0.)..px(10.), px(30.)..px(70.)]);
    }

    #[test]
    fn a_left_to_right_name_keeps_one_band_from_start_to_end() {
        let glyphs = line(&[0, 1, 2, 3, 4, 5]);
        assert_eq!(selection_spans(glyphs.clone().into_iter(), px(60.), 0..3), vec![px(0.)..px(30.)]);
        // the last glyph reaches the line's end
        assert_eq!(selection_spans(glyphs.into_iter(), px(60.), 4..6), vec![px(40.)..px(60.)]);
    }

    #[test]
    fn a_selection_split_by_the_screen_order_gives_two_bands() {
        // "ab אב": bytes 3 and 5 are drawn in the reverse order, a selection of "b א" lies in two places
        let glyphs = vec![(0, px(0.)), (1, px(10.)), (2, px(20.)), (3, px(40.)), (5, px(30.))];
        assert_eq!(selection_spans(glyphs.into_iter(), px(50.), 1..5), vec![px(10.)..px(30.), px(40.)..px(50.)]);
    }

    #[test]
    fn isolates_only_rtl_first_strong_display_text() {
        assert_eq!(display_text("سلام"), "\u{2067}سلام\u{2069}");
        assert_eq!(display_text("\u{2067}سلام\u{2069}"), "\u{2067}سلام\u{2069}");
        assert_eq!(display_text("Folder سلام"), "Folder سلام");
        assert_eq!(display_text("123 سلام"), "\u{2067}123 سلام\u{2069}");
    }

    #[test]
    fn a_capacity_line_keeps_each_size_with_its_unit_in_arabic() {
        assert_eq!(capacity_line("120 GB", "فارغ", "1.00 TB"), "\u{2067}\u{2066}120 GB\u{2069} فارغ / \u{2066}1.00 TB\u{2069}\u{2069}");
        assert_eq!(capacity_line("120 GB", "free", "1.00 TB"), "120 GB free / 1.00 TB");
    }

    #[test]
    fn horizontal_caret_moves_in_visual_order_for_rtl_and_mixed_text() {
        let arabic = "ابت";
        assert_eq!(visual_boundaries(arabic), vec![arabic.len(), 4, 2, 0]);
        assert_eq!(
            move_selection(
                arabic,
                arabic.len()..arabic.len(),
                arabic.len(),
                false,
                VisualDirection::Right,
                false
            ),
            Some((4..4, false))
        );

        let mixed = "a אב";
        let boundaries = visual_boundaries(mixed);
        assert_eq!(boundaries.first(), Some(&0));
        assert!(
            boundaries
                .iter()
                .all(|offset| mixed.is_char_boundary(*offset))
        );
        assert!(move_selection(mixed, 0..0, 0, false, VisualDirection::Right, false).is_some());

        let combining = "שָ";
        assert_eq!(visual_boundaries(combining), vec![combining.len(), 0]);

        // Multi-paragraph RTL text must keep each paragraph in logical top-to-bottom order
        // without duplicating newline offsets or inverting paragraph 2 ahead of paragraph 1.
        let multiline = "ابت\nجحخ";
        assert_eq!(visual_boundaries(multiline), vec![6, 4, 2, 0, 13, 11, 9, 7]);
    }

    #[test]
    fn shift_and_selection_keep_the_active_caret_endpoint() {
        let text = "אב";
        let (range, reversed) =
            move_selection(text, 0..0, 0, false, VisualDirection::Left, true).unwrap();
        assert_eq!(range, 0..2);
        assert!(!reversed);

        let (collapsed, reversed) =
            move_selection(text, 0..2, 2, false, VisualDirection::Left, false).unwrap();
        assert_eq!(collapsed, 2..2);
        assert!(!reversed);
    }
}
