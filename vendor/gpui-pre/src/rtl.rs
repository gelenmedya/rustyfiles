//! Right-to-left layout. While it is on, every element is placed mirrored inside its parent (the first child of a row
//! stands at the right, a sidebar on the left goes to the right) and text that is aligned to one side goes to the other. The
//! application turns it on for a right-to-left interface language (Arabic, Hebrew, Persian); it is read at every layout, so the
//! next frame is drawn the new way.
//!
//! What is not mirrored, as in CSS, where `left` and `right` keep their physical meaning in a right-to-left page: an absolutely
//! positioned element with a `left` or `right` offset of its own (a selection rectangle, a caret, a thumb on a slider: places
//! worked out from the mouse or from measured text), and what an element paints itself at coordinates it computes (glyphs, canvases).

use std::sync::atomic::{AtomicBool, Ordering};

use crate::TextAlign;

static LAYOUT_RTL: AtomicBool = AtomicBool::new(false);

/// Lays every window out right to left (true) or left to right (false). Refresh the windows after a change.
pub fn set_layout_rtl(on: bool) {
    LAYOUT_RTL.store(on, Ordering::Relaxed);
}

/// Whether windows are laid out right to left.
pub fn layout_rtl() -> bool {
    LAYOUT_RTL.load(Ordering::Relaxed)
}

/// The alignment text is drawn with: left and right swap places in a right-to-left layout.
pub fn mirrored_text_align(align: TextAlign) -> TextAlign {
    if !layout_rtl() {
        return align;
    }
    match align {
        TextAlign::Left => TextAlign::Right,
        TextAlign::Right => TextAlign::Left,
        TextAlign::Center => TextAlign::Center,
    }
}

/// The x of a child's outer box inside its parent, mirrored: `container` is the width it is mirrored across (the parent's, or
/// the width of its content when that is wider, so that content which scrolls sideways stays where the scrolling can reach it).
pub(crate) fn mirrored_x(x: f32, width: f32, container: f32) -> f32 {
    container - x - width
}

/// Whether `c` is a letter of a right-to-left script (Hebrew, Arabic, Syriac, Thaana, N'Ko and their presentation forms).
pub(crate) fn is_rtl_char(c: char) -> bool {
    matches!(c as u32, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF)
}

/// Where a paragraph holding right-to-left text is cut into lines no wider than `wrap_width`, as the byte offsets of the spaces
/// that become line ends. GPUI wraps a line by the x of its glyphs in storage order, which only grows in left-to-right text: an
/// Arabic run is placed from right to left, so its line never measured too wide and ran out of its box. Here the line is cut in
/// reading order at spaces, each candidate measured whole by `width` (its real shaped width), the most words a line can hold.
/// A word wider than the line alone gets a line of its own. `text` is one paragraph (no `\n`).
pub(crate) fn rtl_breaks(text: &str, wrap_width: f32, mut width: impl FnMut(std::ops::Range<usize>) -> f32) -> Vec<usize> {
    let mut breaks = Vec::new();
    if width(0..text.len()) <= wrap_width {
        return breaks;
    }
    let spaces = text.bytes().enumerate().filter(|(_, b)| *b == b' ').map(|(i, _)| i);
    let mut start = 0;
    let mut last_fit: Option<usize> = None;
    for end in spaces.chain(std::iter::once(text.len())) {
        if end <= start {
            continue;
        }
        loop {
            if width(start..end) <= wrap_width {
                last_fit = Some(end);
                break;
            }
            if let Some(fit) = last_fit.take() {
                // the line up to the last space that fitted is full: the next one starts after that space
                breaks.push(fit);
                start = fit + 1;
                continue;
            }
            // one word wider than the whole line: it stands alone
            if end < text.len() {
                breaks.push(end);
                start = end + 1;
            }
            break;
        }
    }
    breaks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_right_to_left_paragraph_is_cut_at_spaces_in_reading_order() {
        // every byte 1 wide: "aaa bbb ccc dd" in lines of at most 7
        let text = "aaa bbb ccc dd";
        let breaks = rtl_breaks(text, 7.0, |r| r.len() as f32);
        assert_eq!(breaks, vec![7], "\"aaa bbb\" and \"ccc dd\"");
        // what fits stays whole
        assert!(rtl_breaks(text, 14.0, |r| r.len() as f32).is_empty());
        // a word longer than the line stands alone, the rest goes on
        assert_eq!(rtl_breaks("aaaaaaaaaa bb cc", 5.0, |r| r.len() as f32), vec![10]);
        assert_eq!(rtl_breaks("a bb cc dd", 4.0, |r| r.len() as f32), vec![4, 7]);
    }

    #[test]
    fn a_child_is_mirrored_inside_its_parent() {
        // a 20 wide child at 10 in a 100 wide parent ends 10 before the right edge
        assert_eq!(mirrored_x(10.0, 20.0, 100.0), 70.0);
        // a child that fills the parent stays where it is
        assert_eq!(mirrored_x(0.0, 100.0, 100.0), 0.0);
        // mirrored twice: back where it was
        assert_eq!(mirrored_x(mirrored_x(15.0, 30.0, 200.0), 30.0, 200.0), 15.0);
    }
}
