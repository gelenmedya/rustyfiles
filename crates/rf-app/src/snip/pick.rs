//! Picking words of the area drawn for its text ("Metin"): the overlay stays, the words that were read are marked where they stand on
//! the frozen screen, and the ones dragged over are copied, or all of them. Pure: the overlay feeds the pointer in and draws what
//! comes out. Points and rectangles are DEVICE pixels of the virtual screen.

use rf_core::desktop::geom::Rect;
use rf_win::ocr::{At, Text};
use rf_win::snip::geom::Pt;

/// How far from a word a click still means it, in heights of that word.
const NEAR: f32 = 0.6;

/// How far from the area (px) a press ends the picking.
const AWAY: i32 = 32;

#[derive(Clone, Debug)]
pub struct Pick {
    /// Which reading this is: an answer that comes after another area was drawn is not this one's.
    pub id: u64,
    pub area: Rect,
    /// `None` while the area is read.
    text: Option<Text>,
    /// The first and the last word picked, either way round.
    picked: Option<(At, At)>,
    /// What was picked when the button came up the last time.
    before: Option<(At, At)>,
    /// The word the drag began at.
    from: Option<At>,
}

impl Pick {
    pub fn new(id: u64, area: Rect) -> Pick {
        Pick { id, area, text: None, picked: None, before: None, from: None }
    }

    pub fn set_text(&mut self, text: Text) {
        self.text = Some(text);
    }

    pub fn reading(&self) -> bool {
        self.text.is_none()
    }

    pub fn has_picked(&self) -> bool {
        self.picked.is_some()
    }

    pub fn dragging(&self) -> bool {
        self.from.is_some()
    }

    fn local(&self, p: Pt) -> (f32, f32) {
        ((p.0 - self.area.left) as f32, (p.1 - self.area.top) as f32)
    }

    /// The button went down at `p`, for the `clicks`th time in a row: the word there, its line at a double click, all of it at a third.
    /// A press away from every word lets the picked ones go, and a drag that begins there picks from the nearest word on.
    pub fn press(&mut self, p: Pt, clicks: usize) {
        let (x, y) = self.local(p);
        let Some(text) = &self.text else { return };
        let Some(near) = text.nearest(x, y) else { return };
        let word = &text.lines[near.0][near.1];
        let on_word = text.word_under(x, y, word.h * NEAR);
        self.from = Some(on_word.unwrap_or(near));
        self.picked = match (on_word, clicks) {
            (None, _) => None,
            (Some(at), 0 | 1) => Some((at, at)),
            (Some(at), 2) => Some(((at.0, 0), (at.0, text.lines[at.0].len() - 1))),
            (Some(_), _) => text.bounds(),
        };
        if clicks > 1 {
            // (the line stays picked when the hand shakes)
            self.from = None;
        }
    }

    /// The pointer moved to `p`. Whether what is picked changed.
    pub fn moved(&mut self, p: Pt) -> bool {
        let (Some(from), Some(text)) = (self.from, &self.text) else { return false };
        let (x, y) = self.local(p);
        let Some(to) = text.nearest(x, y) else { return false };
        // (a click beside the words is not a drag yet: its own word is not picked by it)
        if self.picked.is_none() && to == from {
            return false;
        }
        let new = Some((from, to));
        std::mem::replace(&mut self.picked, new) != new
    }

    /// The button came up. Whether words are picked now that were not when it went down.
    pub fn release(&mut self) -> bool {
        self.from = None;
        std::mem::replace(&mut self.before, self.picked) != self.picked
    }

    /// Whether `p` is well beside the area. (Close to its edge a press may be the start of a drag over its words.)
    pub fn is_away(&self, p: Pt) -> bool {
        let a = &self.area;
        p.0 < a.left - AWAY || p.0 >= a.right + AWAY || p.1 < a.top - AWAY || p.1 >= a.bottom + AWAY
    }

    pub fn pick_all(&mut self) {
        self.picked = self.text.as_ref().and_then(Text::bounds);
    }

    /// What is copied: the picked words, or all of the text when none is picked. `None` while it is read.
    pub fn wanted(&self) -> Option<String> {
        let text = self.text.as_ref()?;
        Some(match self.picked {
            Some((a, b)) => text.between(a, b),
            None => text.all(),
        })
    }

    /// The box of every word that was read, for the light mark.
    pub fn words(&self) -> Vec<Rect> {
        let Some(text) = &self.text else { return Vec::new() };
        text.words().map(|(_, w)| self.on_screen(w.x, w.y, w.x + w.w, w.y + w.h)).collect()
    }

    /// The boxes of the words the engine was not sure of.
    pub fn doubts(&self) -> Vec<Rect> {
        let Some(text) = &self.text else { return Vec::new() };
        text.words().filter(|(_, w)| w.doubt).map(|(_, w)| self.on_screen(w.x, w.y, w.x + w.w, w.y + w.h)).collect()
    }

    /// The boxes of the picked words: as high as their line, and together with the word before when that stands beside it. (Not one box
    /// from the first to the last word: in a line of Arabic with an English name in it the words between need not stand between.)
    pub fn marks(&self) -> Vec<Rect> {
        let (Some(text), Some((a, b))) = (&self.text, self.picked) else { return Vec::new() };
        let mut out = Vec::new();
        for (l, words) in text.lines.iter().enumerate() {
            let top = words.iter().map(|w| w.y).fold(f32::INFINITY, f32::min);
            let bottom = words.iter().map(|w| w.y + w.h).fold(f32::NEG_INFINITY, f32::max);
            let mut run: Option<(f32, f32)> = None;
            for (_, w) in words.iter().enumerate().filter(|(i, _)| Text::is_between((l, *i), a, b)) {
                let (left, right) = (w.x, w.x + w.w);
                run = match run {
                    Some((l0, r0)) if left - r0 < bottom - top && l0 - right < bottom - top => Some((l0.min(left), r0.max(right))),
                    Some((l0, r0)) => {
                        out.push(self.on_screen(l0, top, r0, bottom));
                        Some((left, right))
                    }
                    None => Some((left, right)),
                };
            }
            if let Some((l0, r0)) = run {
                out.push(self.on_screen(l0, top, r0, bottom));
            }
        }
        out
    }

    fn on_screen(&self, l: f32, t: f32, r: f32, b: f32) -> Rect {
        let (x, y) = (self.area.left, self.area.top);
        Rect::new(x + l.floor() as i32 - 1, y + t.floor() as i32 - 1, x + r.ceil() as i32 + 1, y + b.ceil() as i32 + 1)
    }
}

#[cfg(test)]
mod tests {
    use rf_win::ocr::Word;

    use super::*;

    fn word(text: &str, x: f32, y: f32) -> Word {
        Word { text: text.into(), x, y, w: 40.0, h: 12.0, doubt: false }
    }

    /// Two lines in an area at (100, 200): "one two three" and an Arabic one with a name in it, which is read from the right.
    fn pick() -> Pick {
        let mut p = Pick::new(1, Rect::new(100, 200, 400, 300));
        assert!(p.reading() && p.wanted().is_none() && p.words().is_empty());
        let lines = vec![
            vec![word("one", 10.0, 10.0), word("two", 55.0, 10.0), word("three", 100.0, 10.0)],
            vec![word("افتح", 200.0, 40.0), word("Visual", 110.0, 40.0), word("Studio", 155.0, 40.0), word("الآن", 65.0, 40.0)],
        ];
        p.set_text(Text { lines, spaced: true, ..Text::default() });
        p
    }

    #[test]
    fn nothing_picked_is_all_of_it() {
        let p = pick();
        assert!(!p.has_picked() && p.marks().is_empty());
        assert_eq!(p.wanted().unwrap(), "one two three\r\nافتح Visual Studio الآن");
        assert_eq!(p.words().len(), 7);
        assert_eq!(p.words()[0], Rect::new(109, 209, 151, 223), "on the screen, not in the area");
    }

    #[test]
    fn a_click_is_a_word_two_its_line_and_three_all() {
        let mut p = pick();
        p.press((175, 215), 1);
        p.release();
        assert_eq!(p.wanted().unwrap(), "two");
        assert!(!p.moved((250, 215)), "the button is up");
        p.press((175, 215), 2);
        assert!(!p.moved((115, 215)), "a shaking hand does not undo the line");
        p.release();
        assert_eq!(p.wanted().unwrap(), "one two three");
        p.press((175, 215), 3);
        assert_eq!(p.wanted().unwrap(), "one two three\r\nافتح Visual Studio الآن");
        // away from the words: nothing is picked again
        p.press((390, 295), 1);
        p.release();
        assert!(!p.has_picked());
    }

    #[test]
    fn a_drag_picks_from_word_to_word_either_way_and_over_lines() {
        let mut p = pick();
        p.press((175, 215), 1);
        assert!(p.dragging() && p.moved((230, 215)) && !p.moved((231, 215)));
        assert_eq!(p.wanted().unwrap(), "two three");
        assert!(p.moved((90, 100)), "beyond the area: the nearest word");
        assert_eq!(p.wanted().unwrap(), "one two");
        assert!(p.moved((320, 246)));
        assert_eq!(p.wanted().unwrap(), "two three\r\nافتح");
        p.release();
        assert!(!p.dragging());
    }

    #[test]
    fn a_drag_that_begins_beside_the_words_picks_too() {
        let mut p = pick();
        p.press((102, 201), 1);
        assert!(!p.has_picked() || p.wanted().unwrap() == "one");
        p.press((390, 212), 1);
        assert!(!p.has_picked() && !p.moved((388, 213)), "a click there is not a word");
        assert!(p.moved((160, 213)));
        assert_eq!(p.wanted().unwrap(), "two three");
    }

    #[test]
    fn the_marks_of_a_right_to_left_line_leave_out_what_is_not_picked() {
        let mut p = pick();
        // from the first word read (on the right) to "Visual": "Studio" stands between them on the screen and is not picked
        p.press((310, 246), 1);
        p.moved((215, 246));
        assert_eq!(p.wanted().unwrap(), "افتح Visual");
        assert_eq!(p.marks(), [Rect::new(299, 239, 341, 253), Rect::new(209, 239, 251, 253)]);
        p.pick_all();
        assert_eq!(p.marks()[0], Rect::new(109, 209, 241, 223), "words side by side have one mark");
    }

    #[test]
    fn the_button_coming_up_tells_whether_other_words_are_picked() {
        let mut p = pick();
        p.press((175, 215), 1);
        assert!(p.release());
        p.press((175, 215), 1);
        assert!(!p.release(), "the same word: it is on the clipboard");
        p.press((390, 295), 1);
        assert!(p.release(), "let go: all of the text again");
        assert!(!p.release());
    }

    #[test]
    fn a_press_well_beside_the_area_is_away() {
        let p = Pick::new(1, Rect::new(100, 200, 400, 300));
        assert!(!p.is_away((100, 200)) && !p.is_away((80, 190)) && !p.is_away((431, 331)));
        assert!(p.is_away((60, 250)) && p.is_away((432, 250)) && p.is_away((200, 160)) && p.is_away((200, 332)));
    }

    #[test]
    fn an_empty_reading_picks_nothing() {
        let mut p = Pick::new(1, Rect::new(0, 0, 10, 10));
        p.press((5, 5), 1);
        p.set_text(Text::default());
        p.press((5, 5), 1);
        assert!(!p.moved((9, 9)) && !p.has_picked() && p.marks().is_empty());
        assert_eq!(p.wanted().unwrap(), "");
    }
}
