//! Cards that float over the window (a copy's card, the "update ready" card): how they come, and how they go.
//!
//! What a card shows is gone from the state the moment it is closed, so the last look at it is kept here and drawn for a moment more.
//! It is a picture by then: nothing on it can be pressed again (its "Undo" would undo twice).

use std::time::Instant;

use gpui::*;
use rf_ui::tokens::motion;

pub struct Leaving<T> {
    here: Vec<(u64, T)>,
    /// (its place among the others, its id, itself, since when)
    going: Vec<(usize, u64, T, Instant)>,
}

impl<T> Default for Leaving<T> {
    fn default() -> Self {
        Self { here: Vec::new(), going: Vec::new() }
    }
}

impl<T> Leaving<T> {
    /// `here`: what is shown now, by id. What was shown at the last draw and is not in it any more goes from now on, unless something
    /// else took its place.
    pub fn step(&mut self, here: Vec<(u64, T)>, now: Instant, animate: bool) {
        let fewer = here.len() < self.here.len();
        let before = std::mem::replace(&mut self.here, here);
        if fewer {
            for (at, (id, what)) in before.into_iter().enumerate() {
                self.going.push((at, id, what, now));
            }
        }
        let here = &self.here;
        self.going.retain(|(_, id, _, since)| animate && now.saturating_duration_since(*since) < motion::QUICK && !here.iter().any(|(h, _)| h == id));
    }

    pub fn here(&self) -> impl Iterator<Item = (u64, &T)> {
        self.here.iter().map(|(id, what)| (*id, what))
    }

    /// What goes: its place, itself and how much of it is still seen.
    pub fn going(&self, now: Instant) -> impl Iterator<Item = (usize, &T, f32)> {
        self.going.iter().map(move |(at, _, what, since)| (*at, what, rf_ui::motion::fade(1., 0., now.saturating_duration_since(*since), motion::QUICK, true)))
    }

    /// Whether another frame is needed.
    pub fn moves(&self) -> bool {
        !self.going.is_empty()
    }
}

/// How a card comes in.
pub fn enter() -> Animation {
    let length = motion::STANDARD;
    Animation::new(length).with_easing(move |t| rf_ui::motion::fade(0., 1., length.mul_f32(t), length, true))
}

/// The last look at a card, `seen` from 1 to 0. A press on it does nothing, and does not reach the file under it either: a second press on
/// "Close" would.
pub fn last_look(card: impl IntoElement, seen: f32) -> Div {
    div().relative().opacity(seen).child(card).child(div().absolute().inset_0().occlude())
}

#[cfg(test)]
mod tests {
    use super::Leaving;
    use rf_ui::tokens::motion::QUICK;
    use std::time::Instant;

    fn going(l: &Leaving<&'static str>, now: Instant) -> Vec<(usize, &'static str)> {
        l.going(now).map(|(at, what, _)| (at, *what)).collect()
    }

    #[test]
    fn a_closed_card_is_seen_for_a_moment_and_then_asks_for_no_more_frames() {
        let t = Instant::now();
        let mut l = Leaving::default();
        l.step(vec![(1, "a"), (2, "b")], t, true);
        assert!(!l.moves());
        l.step(vec![(2, "b")], t, true);
        assert_eq!(going(&l, t), [(0, "a")]);
        l.step(vec![(2, "b")], t + QUICK / 2, true);
        assert!(l.going(t + QUICK / 2).all(|(_, _, seen)| seen > 0. && seen < 0.5));
        l.step(vec![(2, "b")], t + QUICK, true);
        assert!(!l.moves());
    }

    #[test]
    fn a_card_whose_place_is_taken_makes_room_at_once() {
        let t = Instant::now();
        let mut l = Leaving::default();
        l.step(vec![(1, "a"), (2, "b")], t, true);
        l.step(vec![(2, "b"), (3, "c")], t, true);
        assert!(!l.moves());
    }

    #[test]
    fn one_that_comes_back_is_not_drawn_twice() {
        let t = Instant::now();
        let mut l = Leaving::default();
        l.step(vec![(1, "a")], t, true);
        l.step(vec![], t, true);
        assert!(l.moves());
        l.step(vec![(1, "a")], t, true);
        assert!(!l.moves());
    }

    #[test]
    fn without_animations_it_is_gone_at_once() {
        let t = Instant::now();
        let mut l = Leaving::default();
        l.step(vec![(1, "a")], t, false);
        l.step(vec![], t, false);
        assert!(!l.moves());
    }
}
