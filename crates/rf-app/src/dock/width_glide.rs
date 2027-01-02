//! The motion of the middle island when an app comes or goes: the icons that stay glide from where they were drawn to their new places,
//! the new one grows in, the one that is gone shrinks away, and the glass goes to its new width with them. All of it runs on one curve,
//! so the icons, the glass and the side islands that follow it (`host::set_glide`) never part.
//!
//! Pure: the time is the caller's, in ms. Lengths are dock units along the dock, measured from the SCREEN's origin and not the
//! window's: the island's window can be another one after the change.

use rf_win::dock::magnify::ease_in_out;

/// How long the motion takes at the usual speed.
pub const GLIDE_MS: u32 = 320;

/// One item as it is drawn: `seen` is how much of it there is (1 at rest, less while it comes in or goes).
#[derive(Clone, Debug, PartialEq)]
pub struct Seat {
    pub key: String,
    /// What its picture is kept under, for the time it is shown after its app has gone.
    pub icon: Option<String>,
    pub x: f32,
    pub w: f32,
    pub seen: f32,
}

/// The island as it is drawn at one moment: the items, those on their way out, and the glass's two ends.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Standing {
    pub seats: Vec<Seat>,
    pub going: Vec<Seat>,
    pub glass: (f32, f32),
}

#[derive(Clone, Debug, PartialEq)]
struct Going {
    seat: Seat,
    /// How far the middle of its gap goes while the gap closes: it stays there, so its neighbours do not run over it while it shrinks.
    drift: f32,
}

#[derive(Clone, Debug)]
pub struct Glide {
    begun: u64,
    dur: u32,
    /// Per item now: how far from its place it started, and how much of it was seen then.
    from: Vec<(f32, f32)>,
    going: Vec<Going>,
    /// How far the glass's two ends started from where they go.
    glass: (f32, f32),
}

/// Whether the same items stand in both, in whatever order (a drop moves them, and has slides of its own).
pub fn same_items<'a>(before: impl Iterator<Item = &'a str>, now: impl Iterator<Item = &'a str>) -> bool {
    let (mut a, mut b): (Vec<&str>, Vec<&str>) = (before.collect(), now.collect());
    a.sort_unstable();
    b.sort_unstable();
    a == b
}

/// The share of the way that is left `ms` after a motion of `dur` ms began.
pub fn left_after(ms: f32, dur: u32) -> f32 {
    if ms < dur as f32 { 1.0 - ease_in_out(ms / dur as f32) } else { 0.0 }
}

impl Glide {
    /// From `before`, as it was drawn last, to the items `now` (key, x, width) in a glass from `glass.0` to `glass.1`.
    pub fn start(before: Standing, now: &[(&str, f32, f32)], glass: (f32, f32), now_ms: u64, dur: u32) -> Glide {
        let mut old: Vec<Option<Seat>> = before.seats.into_iter().map(Some).collect();
        let mut going: Vec<Option<Seat>> = before.going.into_iter().map(Some).collect();
        let take = |list: &mut Vec<Option<Seat>>, key: &str| list.iter_mut().find(|s| s.as_ref().is_some_and(|s| s.key == key)).and_then(Option::take);
        // where the ones that stay were (by the old index too: what is left in `old` is gone)
        let was: Vec<Option<(usize, Seat)>> = now
            .iter()
            .map(|(key, ..)| {
                let at = old.iter().position(|s| s.as_ref().is_some_and(|s| s.key == *key))?;
                Some((at, old[at].take()?))
            })
            .collect();
        let mut drifts: Vec<(usize, f32)> = was.iter().zip(now).filter_map(|(w, n)| w.as_ref().map(|(at, s)| (*at, n.1 - s.x))).collect();
        drifts.sort_unstable_by_key(|d| d.0);
        // (between the neighbours it has on either side, or the glass's end where there is none)
        let ends = (before.glass.0 - glass.0, before.glass.1 - glass.1);
        let drift_at = |at: usize| {
            let first = drifts.iter().rev().find(|d| d.0 < at).map_or(-ends.0, |d| d.1);
            let last = drifts.iter().find(|d| d.0 > at).map_or(-ends.1, |d| d.1);
            (first + last) / 2.0
        };
        let mut from: Vec<(f32, f32)> = Vec::with_capacity(now.len());
        for (i, (key, x, _)) in now.iter().enumerate() {
            from.push(match &was[i] {
                Some((_, s)) => (s.x - x, s.seen),
                // one that was on its way out and is back goes on from where it is
                None => match take(&mut going, key) {
                    Some(s) => (s.x - x, s.seen),
                    None => {
                        // a new one grows in the middle of the gap that opens for it
                        let by = |ix: usize| was[ix].as_ref().map(|(_, s)| s.x - now[ix].1);
                        let first = (0..i).rev().find_map(by).unwrap_or(ends.0);
                        let last = (i + 1..now.len()).find_map(by).unwrap_or(ends.1);
                        ((first + last) / 2.0, 0.0)
                    }
                },
            });
        }
        let gone = old.into_iter().enumerate().filter_map(|(at, s)| s.map(|seat| Going { drift: drift_at(at), seat }));
        let going = going.into_iter().flatten().map(|seat| Going { drift: 0.0, seat }).chain(gone).collect();
        Glide {
            begun: now_ms,
            dur,
            from,
            going,
            glass: ends,
        }
    }

    pub fn running(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.begun) < u64::from(self.dur)
    }

    /// The share of the way that is left, for what goes along with the island: 1 at the start, 0 at the end, slow at both. Nothing
    /// swings past its place, with the livelier motions neither: the whole Dock would sway.
    pub fn left(&self, now_ms: u64) -> f32 {
        left_after(now_ms.saturating_sub(self.begun) as f32, self.dur)
    }

    /// Whether it was started for this many items.
    pub fn is_for(&self, items: usize) -> bool {
        self.from.len() == items
    }

    /// How far item `ix` is from its place, and how much of it is seen.
    pub fn item(&self, ix: usize, now_ms: u64) -> (f32, f32) {
        self.item_at(ix, self.left(now_ms))
    }

    /// The same with `left` of the way to go, for a row that goes along with another one's motion.
    pub fn item_at(&self, ix: usize, left: f32) -> (f32, f32) {
        self.from.get(ix).map_or((0.0, 1.0), |&(from, seen)| (from * left, (1.0 - (1.0 - seen) * left).clamp(0.0, 1.0)))
    }

    /// How far the glass's two ends are from where they go.
    pub fn glass(&self, now_ms: u64) -> (f32, f32) {
        let left = self.left(now_ms);
        (self.glass.0 * left, self.glass.1 * left)
    }

    /// How far they are at the start, the furthest they get.
    pub fn reach(&self) -> (f32, f32) {
        self.glass
    }

    /// The items on their way out, as they are drawn now.
    pub fn going(&self, now_ms: u64) -> impl Iterator<Item = Seat> + '_ {
        self.going_at(self.left(now_ms))
    }

    pub fn going_at(&self, left: f32) -> impl Iterator<Item = Seat> + '_ {
        let left = left.clamp(0.0, 1.0);
        self.going.iter().map(move |g| Seat { x: g.seat.x + g.drift * (1.0 - left), seen: g.seat.seen * left, ..g.seat.clone() })
    }
}

/// The right island's own row (the tray icons, their chevron and line, the island's buttons) while its glass goes to another width. It has
/// no clock: how much of the way is left is the island's (`host::stretch_of`). Places are measured from the island's far end, where
/// the clock and the bell are.
#[derive(Default)]
pub struct Row {
    places: Vec<(String, f32, f32)>,
    drawn: Standing,
    /// The motion, and how much of the island's way was left when it began.
    glide: Option<(Glide, f32)>,
    /// The number of the island's motion this goes with.
    run: u32,
}

impl Row {
    /// The row stands at `places` (key, x, width) with `left` of the way to go of the island's motion number `run`. When that starts
    /// anew the row goes on from what is drawn too, whether its places are others or not.
    pub fn sync(&mut self, places: Vec<(String, f32, f32)>, left: f32, run: u32) {
        if places != self.places || (run != self.run && self.glide.is_some()) {
            let now: Vec<(&str, f32, f32)> = places.iter().map(|(k, x, w)| (k.as_str(), *x, *w)).collect();
            let start = || (Glide::start(std::mem::take(&mut self.drawn), &now, (0.0, 0.0), 0, GLIDE_MS), left);
            self.glide = (left > 0.0 && !self.places.is_empty()).then(start);
            self.places = places;
        }
        self.run = run;
        if left == 0.0 {
            self.glide = None;
        }
        let left = self.share(left);
        let seat = |ix: usize, (key, x, w): &(String, f32, f32)| {
            let (by, seen) = self.glide.as_ref().map_or((0.0, 1.0), |(g, _)| g.item_at(ix, left));
            Seat { key: key.clone(), icon: None, x: x + by, w: *w, seen }
        };
        let seats = self.places.iter().enumerate().map(|(ix, p)| seat(ix, p)).collect();
        let going = self.glide.iter().flat_map(|(g, _)| g.going_at(left)).collect();
        self.drawn = Standing { seats, going, glass: (0.0, 0.0) };
    }

    fn share(&self, left: f32) -> f32 {
        self.glide.as_ref().map_or(0.0, |(_, begun)| left / begun)
    }

    /// How far from its place this one is drawn, and how much of it is seen.
    pub fn of(&self, key: &str) -> (f32, f32) {
        let at = self.places.iter().position(|(k, ..)| k == key);
        at.map_or((0.0, 1.0), |ix| (self.drawn.seats[ix].x - self.places[ix].1, self.drawn.seats[ix].seen))
    }

    /// The place of one of them at the end, from the island's far end.
    pub fn place(&self, key: &str) -> Option<f32> {
        self.places.iter().find(|(k, ..)| k == key).map(|p| p.1)
    }

    /// Those that have gone, where they are drawn now.
    pub fn going(&self) -> &[Seat] {
        &self.drawn.going
    }
}

#[cfg(test)]
mod tests {
    use super::{GLIDE_MS, Glide, Row, Seat, Standing, same_items};

    #[test]
    fn a_tray_icon_that_comes_moves_the_others_from_where_they_were() {
        let places = |list: &[(&str, f32)]| list.iter().map(|&(k, x)| (k.to_string(), x, 28.0)).collect::<Vec<_>>();
        let (one, two) = (places(&[("a", -228.0), ("line", -192.0)]), places(&[("a", -256.0), ("b", -228.0), ("line", -192.0)]));
        let mut row = Row::default();
        row.sync(one.clone(), 0.0, 1);
        assert_eq!(row.of("a"), (0.0, 1.0));
        row.sync(two.clone(), 1.0, 1);
        assert_eq!((row.of("a"), row.of("b").1, row.of("line")), ((28.0, 1.0), 0.0, (0.0, 1.0)));
        row.sync(two.clone(), 0.5, 1);
        assert_eq!((row.of("a"), row.of("b").1), ((14.0, 1.0), 0.5));
        // it goes again before it was there: everything goes on from where it is drawn
        row.sync(one.clone(), 1.0, 1);
        assert_eq!((row.of("a"), row.going().len(), row.going()[0].seen), ((-14.0, 1.0), 1, 0.5));
        row.sync(one.clone(), 0.0, 1);
        assert_eq!((row.of("a"), row.going().len()), ((0.0, 1.0), 0));
        // a change of its order, with the island as wide as before, is there at once
        row.sync(places(&[("line", -228.0), ("a", -192.0)]), 0.0, 1);
        assert_eq!(row.of("a"), (0.0, 1.0));
    }

    #[test]
    fn a_motion_that_starts_anew_does_not_take_the_row_back() {
        let places = |list: &[(&str, f32)]| list.iter().map(|&(k, x)| (k.to_string(), x, 28.0)).collect::<Vec<_>>();
        let two = places(&[("a", -256.0), ("b", -228.0)]);
        let mut row = Row::default();
        row.sync(places(&[("a", -228.0)]), 0.0, 0);
        row.sync(two.clone(), 1.0, 1);
        row.sync(two.clone(), 0.5, 1);
        assert_eq!((row.of("a"), row.of("b").1), ((14.0, 1.0), 0.5));
        // the island is laid out for another reason half way: all of the way is left again, from here
        row.sync(two.clone(), 1.0, 2);
        assert_eq!((row.of("a"), row.of("b").1), ((14.0, 1.0), 0.5));
        row.sync(two.clone(), 0.5, 2);
        assert_eq!((row.of("a"), row.of("b").1), ((7.0, 1.0), 0.75));
        row.sync(two, 0.0, 2);
        assert_eq!(row.of("a"), (0.0, 1.0));
    }

    fn standing(items: &[(&str, f32)], glass: (f32, f32)) -> Standing {
        let seats = items.iter().map(|&(key, x)| Seat { key: key.into(), icon: Some(key.into()), x, w: 44.0, seen: 1.0 }).collect();
        Standing { seats, going: Vec::new(), glass }
    }

    /// What is drawn at `t` of a glide to `now`.
    fn drawn(g: &Glide, now: &[(&str, f32, f32)], glass: (f32, f32), t: u64) -> Standing {
        let seats = now
            .iter()
            .enumerate()
            .map(|(i, &(key, x, w))| {
                let (by, seen) = g.item(i, t);
                Seat { key: key.into(), icon: Some(key.into()), x: x + by, w, seen }
            })
            .collect();
        let by = g.glass(t);
        Standing { seats, going: g.going(t).collect(), glass: (glass.0 + by.0, glass.1 + by.1) }
    }

    #[test]
    fn an_app_that_opens_moves_nothing_at_that_moment_and_everything_arrives_together() {
        let before = standing(&[("a", 100.0), ("b", 154.0)], (90.0, 208.0));
        let (now, glass) = ([("a", 73.0, 44.0), ("b", 127.0, 44.0), ("c", 181.0, 44.0)], (63.0, 235.0));
        let g = Glide::start(before.clone(), &now, glass, 1_000, GLIDE_MS);
        let first = drawn(&g, &now, glass, 1_000);
        assert_eq!(first.glass, before.glass);
        assert_eq!(first.seats[..2], before.seats[..]);
        assert_eq!((first.seats[2].x, first.seats[2].seen), (181.0, 0.0), "the new one grows in between its neighbour and the glass's end");
        let mut last = first;
        for t in 1_000..=1_000 + u64::from(GLIDE_MS) {
            let d = drawn(&g, &now, glass, t);
            assert!((d.seats[0].x - d.glass.0 - 10.0).abs() < 1e-3, "at {t} the first icon keeps its distance from the glass's end");
            let half = (1.0 - d.seats[2].seen) * 22.0;
            assert!(d.seats[2].x + half >= d.seats[1].x + 44.0 - 1e-3 && d.seats[2].x + 44.0 - half <= d.glass.1 + 1e-3, "at {t} the new one is in its gap");
            assert!(d.seats[0].x <= last.seats[0].x + 1e-4 && d.seats[2].seen >= last.seats[2].seen - 1e-4);
            last = d;
        }
        assert!(!g.running(1_000 + u64::from(GLIDE_MS)));
        assert_eq!((last.seats[0].x, last.seats[2].x, last.seats[2].seen, last.glass), (73.0, 181.0, 1.0, glass));
    }

    #[test]
    fn an_app_that_closes_shrinks_away_in_the_gap_that_closes() {
        let before = standing(&[("a", 73.0), ("b", 127.0), ("c", 181.0)], (63.0, 235.0));
        let (now, glass) = ([("a", 100.0, 44.0), ("c", 154.0, 44.0)], (90.0, 208.0));
        let g = Glide::start(before, &now, glass, 0, GLIDE_MS);
        let start: Vec<Seat> = g.going(0).collect();
        assert_eq!((start.len(), start[0].key.as_str(), start[0].x, start[0].seen), (1, "b", 127.0, 1.0));
        let mid: Vec<Seat> = g.going(60).collect();
        assert!(mid[0].seen > 0.0 && mid[0].seen < 1.0);
        let (a, c, half) = (100.0 + g.item(0, 60).0, 154.0 + g.item(1, 60).0, (1.0 - mid[0].seen) * 22.0);
        assert!(mid[0].x + half >= a + 44.0 - 1e-3 && mid[0].x + 44.0 - half <= c + 1e-3, "its neighbours do not run over it");
        assert_eq!(g.item(1, 0), (27.0, 1.0));
        assert_eq!(g.going(u64::from(GLIDE_MS)).next().map(|s| s.seen), Some(0.0));
    }

    #[test]
    fn a_second_change_goes_on_from_what_is_drawn() {
        let before = standing(&[("a", 100.0)], (90.0, 154.0));
        let (two, wide) = ([("a", 73.0, 44.0), ("b", 127.0, 44.0)], (63.0, 181.0));
        let g = Glide::start(before, &two, wide, 0, GLIDE_MS);
        let mid = drawn(&g, &two, wide, 50);
        // it closes again while it comes in
        let (one, narrow) = ([("a", 100.0, 44.0)], (90.0, 154.0));
        let back = Glide::start(mid.clone(), &one, narrow, 50, GLIDE_MS);
        let d = drawn(&back, &one, narrow, 50);
        assert!((d.seats[0].x - mid.seats[0].x).abs() < 1e-3 && (d.glass.0 - mid.glass.0).abs() < 1e-3);
        assert!((d.going[0].x - mid.seats[1].x).abs() < 1e-3 && (d.going[0].seen - mid.seats[1].seen).abs() < 1e-4);
        // and opens once more while it goes
        let mid = drawn(&back, &one, narrow, 90);
        let again = Glide::start(mid.clone(), &two, wide, 90, GLIDE_MS);
        let d = drawn(&again, &two, wide, 90);
        assert!((d.seats[1].seen - mid.going[0].seen).abs() < 1e-4 && (d.seats[1].x - mid.going[0].x).abs() < 1e-3);
        assert!(d.going.is_empty());
    }

    #[test]
    fn it_starts_and_ends_softly_and_never_goes_past() {
        let g = Glide::start(standing(&[("a", 100.0)], (90.0, 154.0)), &[("a", 127.0, 44.0)], (117.0, 181.0), 0, GLIDE_MS);
        let left: Vec<f32> = (0..=u64::from(GLIDE_MS)).map(|t| g.left(t)).collect();
        assert_eq!((left[0], left[GLIDE_MS as usize]), (1.0, 0.0));
        assert!(left.windows(2).all(|w| w[1] <= w[0]) && left.iter().all(|l| (0.0..=1.0).contains(l)));
        // (a frame of a 60 Hz display at either end, and in the middle)
        let (first, half, last) = (left[0] - left[16], left[152] - left[168], left[GLIDE_MS as usize - 16] - left[GLIDE_MS as usize]);
        assert!(first < half / 4.0 && last < half / 4.0, "{first} {half} {last}");
    }

    #[test]
    fn without_animations_everything_is_there_at_once() {
        let g = Glide::start(standing(&[("a", 100.0)], (90.0, 154.0)), &[("a", 73.0, 44.0)], (63.0, 181.0), 5, 0);
        assert!(!g.running(5));
        assert_eq!((g.item(0, 5), g.glass(5)), ((0.0, 1.0), (0.0, 0.0)));
    }

    #[test]
    fn another_order_is_no_app_that_came_or_went() {
        assert!(same_items(["a", "b"].into_iter(), ["b", "a"].into_iter()));
        assert!(!same_items(["a", "b"].into_iter(), ["a"].into_iter()));
        assert!(!same_items(["a", "a"].into_iter(), ["a", "b"].into_iter()), "two windows' icons under one key count twice");
    }
}
