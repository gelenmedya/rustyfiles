//! The order a film's frames come in: round and round, there and back, or once; and in which direction.

use crate::settings::SequenceEnd;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Route {
    pub end: SequenceEnd,
    /// From the last frame to the first.
    pub back: bool,
}

/// Where the film is some steps on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub slot: usize,
    /// The direction from there on.
    pub back: bool,
    /// How many times an end of the film has been passed.
    pub laps: u64,
}

impl Route {
    /// The place `steps` after `from` in a film of `n` slots; `None` past the end of a film that plays once.
    pub fn after(self, from: usize, steps: u64, n: usize) -> Option<Place> {
        let last = n.saturating_sub(1);
        if last == 0 {
            return (steps == 0 || self.end != SequenceEnd::Once).then_some(Place { slot: 0, back: self.back, laps: steps });
        }
        let begun = self.seen(from.min(last), last) as u64;
        let at = begun + steps;
        Some(match self.end {
            SequenceEnd::Loop => Place { slot: self.seen((at % n as u64) as usize, last), back: self.back, laps: at / n as u64 },
            SequenceEnd::Once if at > last as u64 => return None,
            SequenceEnd::Once => Place { slot: self.seen(at as usize, last), back: self.back, laps: 0 },
            SequenceEnd::BackAndForth => {
                let (leg, into) = (at / last as u64, (at % last as u64) as usize);
                let returning = leg % 2 == 1;
                let slot = if returning { last - into } else { into };
                Place { slot: self.seen(slot, last), back: self.back != returning, laps: leg - begun / last as u64 }
            }
        })
    }

    /// How many steps it takes from `from` until `slot` is due.
    pub fn distance(self, from: usize, slot: usize, n: usize) -> usize {
        let last = n.saturating_sub(1);
        let (from, slot) = (self.seen(from.min(last), last), self.seen(slot.min(last), last));
        match self.end {
            _ if slot >= from => slot - from,
            SequenceEnd::Loop => slot + n - from,
            SequenceEnd::BackAndForth => 2 * last - from - slot,
            // never again: farther than everything that is still to come
            SequenceEnd::Once => n + from - slot,
        }
    }

    /// After this many steps every slot that will come has come.
    pub fn round(self, n: usize) -> usize {
        match self.end {
            SequenceEnd::BackAndForth => 2 * n.saturating_sub(1),
            _ => n,
        }
        .max(1)
    }

    /// How many steps a film that is at `slot` in the lap `laps` has made since the start of its first one.
    pub fn passed(self, slot: usize, laps: u64, n: usize) -> u64 {
        let last = n.saturating_sub(1);
        // (the way back begins with the frame the way there ended with)
        let lap = if self.end == SequenceEnd::BackAndForth { last } else { n };
        laps * lap as u64 + self.seen(slot.min(last), last) as u64
    }

    /// A slot counted in the direction of travel.
    fn seen(self, slot: usize, last: usize) -> usize {
        if self.back { last - slot } else { slot }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slots(end: SequenceEnd, back: bool, from: usize, n: usize) -> Vec<(usize, u64)> {
        (0..12).map_while(|k| Route { end, back }.after(from, k, n)).map(|p| (p.slot, p.laps)).collect()
    }

    fn only(v: Vec<(usize, u64)>) -> Vec<usize> {
        v.into_iter().map(|p| p.0).collect()
    }

    #[test]
    fn round_and_round_there_and_back_and_once() {
        use SequenceEnd::*;
        assert_eq!(slots(Loop, false, 3, 5)[..7], [(3, 0), (4, 0), (0, 1), (1, 1), (2, 1), (3, 1), (4, 1)]);
        assert_eq!(only(slots(Loop, true, 1, 4))[..6], [1, 0, 3, 2, 1, 0]);
        // the frame at an end is shown once and not twice
        assert_eq!(slots(BackAndForth, false, 2, 4)[..8], [(2, 0), (3, 1), (2, 1), (1, 1), (0, 2), (1, 2), (2, 2), (3, 3)]);
        assert_eq!(only(slots(BackAndForth, true, 2, 4))[..6], [2, 1, 0, 1, 2, 3]);
        assert_eq!(only(slots(BackAndForth, false, 3, 4))[..4], [3, 2, 1, 0], "begun at the end, it turns at once");
        assert_eq!(only(slots(Once, false, 2, 5)), [2, 3, 4]);
        assert_eq!(only(slots(Once, true, 2, 5)), [2, 1, 0]);
    }

    #[test]
    fn a_film_of_one_or_two_frames_does_not_fall_over() {
        for end in [SequenceEnd::Loop, SequenceEnd::BackAndForth, SequenceEnd::Once] {
            for (n, back) in [(0, false), (1, false), (1, true), (2, false), (2, true)] {
                let r = Route { end, back };
                (0..9).filter_map(|k| r.after(n, k, n)).for_each(|p| assert!(p.slot < n.max(1)));
                r.distance(1, 0, n);
            }
        }
    }

    #[test]
    fn every_step_is_counted_through_the_turns() {
        for end in [SequenceEnd::Loop, SequenceEnd::BackAndForth] {
            for back in [false, true] {
                for start in 0..7 {
                    // (as the player starts: at the end it was going to, the film is on its way back)
                    let r = Route { end, back: Route { end, back }.after(start, 0, 7).unwrap().back };
                    let begun = r.passed(start, 0, 7);
                    for k in 0..40 {
                        let p = r.after(start, k, 7).unwrap();
                        assert_eq!(Route { end, back: p.back }.passed(p.slot, p.laps, 7), begun + k, "{end:?} {back} from {start}: {p:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_distance_is_the_number_of_steps() {
        for end in [SequenceEnd::Loop, SequenceEnd::BackAndForth, SequenceEnd::Once] {
            for (back, from) in (0..7).flat_map(|f| [(false, f), (true, f)]) {
                let r = Route { end, back };
                for slot in 0..7 {
                    let first = (0..r.round(7) as u64).find(|k| r.after(from, *k, 7).is_some_and(|p| p.slot == slot));
                    match first {
                        Some(k) => assert_eq!(r.distance(from, slot, 7) as u64, k, "{r:?} {from} -> {slot}"),
                        None => assert!(r.distance(from, slot, 7) >= 7, "{r:?} {from} -> {slot}"),
                    }
                }
            }
        }
    }
}
