//! The motion of a list whose rows come and go while it is looked at (the networks in range, in the control centre): a new row
//! fades in at its place, one that is gone fades out where it stood, one that changes places glides there, and the list's height
//! follows, which is what moves the rows under it. Everything runs on the spring the panel's details open with, shorter.
//!
//! Pure: the time is the caller's, in ms, and places are counted in rows of one line (a row with a second line is more than one:
//! [`RowGlide::set_sized`]). At rest it holds nothing but the rows.

use super::cc_model::UNFOLD_BOUNCE;
use rf_win::dock::spring::Spring;

/// The time the motion is felt to take. (The spring first reaches its end after about 0.6 of it, 170 ms.)
const GLIDE_MS: f32 = 280.0;
/// A row, or a share of one, this close to its end is there (under a tenth of a pixel).
const EPS: f32 = 0.002;

/// The height a row of `h` logical px has on the screen. (The layout rounds every length it is given to whole device px, a half
/// down: at 125 % a row of 30 is 37 px tall and not 37.5, and a place counted in rows of 30 was 2 px off after four of them.)
pub fn row_height(h: f32, scale: f32) -> f32 {
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    (h * scale - 0.5).ceil() / scale
}

/// How much of its second line a row `h` rows tall has room for (0 to 1), where one with both lines is `two` rows tall.
pub fn second_line(h: f32, two: f32) -> f32 {
    if two > 1.0 { ((h - 1.0) / (two - 1.0)).clamp(0.0, 1.0) } else { 1.0 }
}

/// One number on its way: turned round in mid flight it goes on from where it is, as fast as it is.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Track {
    from: f32,
    vel: f32,
    to: f32,
    started_ms: u64,
    settle_ms: u64,
}

impl Track {
    const fn at(x: f32) -> Track {
        Track { from: x, vel: 0.0, to: x, started_ms: 0, settle_ms: 0 }
    }

    fn state(&self, now_ms: u64) -> (f32, f32) {
        if self.settled(now_ms) {
            return (self.to, 0.0);
        }
        let (e, v) = Spring::new(GLIDE_MS, UNFOLD_BOUNCE).at(self.from - self.to, self.vel, now_ms.saturating_sub(self.started_ms) as f32);
        (self.to + e, v)
    }

    fn go(&mut self, to: f32, now_ms: u64) {
        if self.to == to {
            return;
        }
        let (x, v) = self.state(now_ms);
        let settle = Spring::new(GLIDE_MS, UNFOLD_BOUNCE).settle_ms(x - to, v, EPS).ceil().min(3_000.0) as u64;
        *self = Track { from: x, vel: v, to, started_ms: now_ms, settle_ms: settle };
    }

    fn settled(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.started_ms) >= self.settle_ms
    }
}

#[derive(Clone, Debug)]
struct Item<R> {
    row: R,
    y: Track,
    h: Track,
    seen: Track,
    gone: bool,
}

/// A row as it is drawn now: its top edge and its height (in rows, from the list's top) and how much of it is seen (0 to 1).
#[derive(Clone, Debug, PartialEq)]
pub struct Drawn<'a, R> {
    pub row: &'a R,
    pub y: f32,
    pub h: f32,
    pub opacity: f32,
    /// Its place in the list; `None` for a row that is gone and only fading: it is no choice any more.
    pub index: Option<usize>,
}

/// The list. While nothing has been shown yet (`height` is `None`) the next rows are simply there.
#[derive(Clone, Debug)]
pub struct RowGlide<R> {
    items: Vec<Item<R>>,
    height: Option<Track>,
}

impl<R> RowGlide<R> {
    pub const fn new() -> RowGlide<R> {
        RowGlide { items: Vec::new(), height: None }
    }

    /// The list is not shown any more: the next rows do not come from these.
    pub fn clear(&mut self) {
        *self = RowGlide::new();
    }

    /// The rows to show from now on, in their order; `key` says which are the same as before. The same rows again start nothing
    /// (their words may have changed). Without `animate`, and the first time, they are there at once.
    pub fn set<K: PartialEq>(&mut self, rows: Vec<R>, key: impl Fn(&R) -> K, now_ms: u64, animate: bool) {
        self.set_sized(rows.into_iter().map(|row| (row, 1.0)).collect(), key, now_ms, animate);
    }

    /// [`Self::set`] for rows that are not all as tall: each with its height. A row that grows moves the ones under it.
    pub fn set_sized<K: PartialEq>(&mut self, rows: Vec<(R, f32)>, key: impl Fn(&R) -> K, now_ms: u64, animate: bool) {
        let mut end = 0.0;
        let rows: Vec<(R, f32, f32)> = rows
            .into_iter()
            .map(|(row, h)| {
                let y = end;
                end += h;
                (row, y, h)
            })
            .collect();
        let Some(height) = self.height.as_mut().filter(|_| animate) else {
            self.height = Some(Track::at(end));
            self.items = rows.into_iter().map(|(row, y, h)| Item { row, y: Track::at(y), h: Track::at(h), seen: Track::at(1.0), gone: false }).collect();
            return;
        };
        height.go(end, now_ms);
        let mut old = std::mem::take(&mut self.items);
        old.retain(|it| !(it.gone && it.seen.settled(now_ms)));
        for (row, y, h) in rows {
            let k = key(&row);
            // (one that was fading out and is back comes back from where it is)
            let mut item = match old.iter().position(|it| key(&it.row) == k) {
                Some(at) => Item { row, ..old.remove(at) },
                None => Item { row, y: Track::at(y), h: Track::at(h), seen: Track::at(0.0), gone: false },
            };
            item.gone = false;
            item.y.go(y, now_ms);
            item.h.go(h, now_ms);
            item.seen.go(1.0, now_ms);
            self.items.push(item);
        }
        for mut item in old {
            item.gone = true;
            item.seen.go(0.0, now_ms);
            self.items.push(item);
        }
    }

    /// Nothing moves: the rows can be laid out one under the other, and no frame is needed.
    pub fn settled(&self, now_ms: u64) -> bool {
        self.height.is_none_or(|h| h.settled(now_ms)) && self.items.iter().all(|it| it.y.settled(now_ms) && it.h.settled(now_ms) && it.seen.settled(now_ms))
    }

    /// The list's height, in rows.
    pub fn height(&self, now_ms: u64) -> f32 {
        self.height.map_or(0.0, |h| h.state(now_ms).0.max(0.0))
    }

    /// The rows from the bottom one of the pile to the top one: those that are gone lie under the ones that are there.
    pub fn drawn(&self, now_ms: u64) -> Vec<Drawn<'_, R>> {
        // (`set` keeps the rows that are there first, in their order)
        let there = self.items.iter().take_while(|it| !it.gone).count();
        let gone = self.items[there..].iter().filter(|it| !it.seen.settled(now_ms)).map(|it| (it, None));
        gone.chain(self.items[..there].iter().enumerate().map(|(i, it)| (it, Some(i))))
            .map(|(it, index)| Drawn { row: &it.row, y: it.y.state(now_ms).0, h: it.h.state(now_ms).0.max(0.0), opacity: it.seen.state(now_ms).0.clamp(0.0, 1.0), index })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(rows: &[&'static str]) -> RowGlide<&'static str> {
        let mut g = RowGlide::new();
        g.set(rows.to_vec(), |r| *r, 0, true);
        g
    }

    fn at(g: &RowGlide<&'static str>, row: &str, now: u64) -> (f32, f32, Option<usize>) {
        g.drawn(now).iter().find(|d| *d.row == row).map(|d| (d.y, d.opacity, d.index)).unwrap_or_else(|| panic!("{row} is not drawn at {now}"))
    }

    #[test]
    fn a_row_is_as_tall_as_the_layout_makes_it() {
        for (scale, px) in [(1.0, 30.0), (1.25, 37.0), (1.5, 45.0), (1.75, 52.0), (2.0, 60.0), (2.25, 67.0)] {
            assert_eq!(row_height(30.0, scale) * scale, px, "at {scale}");
        }
        assert_eq!(row_height(30.0, 0.0), 30.0);
    }

    #[test]
    fn the_first_rows_and_the_rows_without_animations_are_there_at_once() {
        let mut g = list(&["a", "b"]);
        assert!(g.settled(0));
        assert_eq!((g.height(0), at(&g, "b", 0)), (2.0, (1.0, 1.0, Some(1))));
        g.set(vec!["b", "c", "d"], |r| *r, 10, false);
        assert!(g.settled(10));
        assert_eq!(g.height(10), 3.0);
        assert_eq!(g.drawn(10).iter().map(|d| (*d.row, d.y, d.opacity)).collect::<Vec<_>>(), [("b", 0.0, 1.0), ("c", 1.0, 1.0), ("d", 2.0, 1.0)]);
    }

    #[test]
    fn a_list_that_was_cleared_starts_at_rest() {
        let mut g = list(&["a"]);
        g.clear();
        g.set(vec!["b", "c"], |r| *r, 50, true);
        assert!(g.settled(50));
        assert_eq!(g.height(50), 2.0);
    }

    #[test]
    fn the_same_rows_again_start_nothing_and_take_the_new_words() {
        let mut g: RowGlide<(u8, &str)> = RowGlide::new();
        g.set(vec![(1, "saved")], |r| r.0, 0, true);
        g.set(vec![(1, "connected")], |r| r.0, 100, true);
        assert!(g.settled(100));
        assert_eq!(*g.drawn(100)[0].row, (1, "connected"));
    }

    #[test]
    fn found_networks_fade_in_at_their_places_while_the_list_grows() {
        let mut g = list(&["searching"]);
        g.set(vec!["a", "b", "c", "d"], |r| *r, 1_000, true);
        // nothing jumps at the moment of the change
        assert_eq!(g.height(1_000), 1.0);
        assert_eq!(at(&g, "searching", 1_000), (0.0, 1.0, None));
        assert_eq!(at(&g, "d", 1_000), (3.0, 0.0, Some(3)));
        // the largest step of a 60 Hz frame is well under the whole way
        let mut last = 1.0;
        for t in (1_000..2_000).step_by(16) {
            let h = g.height(t);
            assert!((h - last).abs() < 0.7, "at {t}: {last} to {h}");
            last = h;
        }
        assert!((g.height(1_170) - 4.0).abs() < 0.15, "there after about 170 ms: {}", g.height(1_170));
        assert!(!g.settled(1_170) && g.settled(1_500));
        assert_eq!(g.height(1_500), 4.0);
        assert_eq!(g.drawn(1_500).iter().map(|d| (*d.row, d.y, d.opacity)).collect::<Vec<_>>(), [("a", 0.0, 1.0), ("b", 1.0, 1.0), ("c", 2.0, 1.0), ("d", 3.0, 1.0)]);
    }

    #[test]
    fn networks_out_of_range_fade_where_they_stood_and_are_no_choice() {
        let mut g = list(&["a", "b", "c", "d"]);
        g.set(vec!["b", "d"], |r| *r, 0, true);
        let (y, seen, index) = at(&g, "c", 60);
        assert_eq!((y, index), (2.0, None));
        assert!(seen > 0.0 && seen < 1.0);
        // they lie under the rows that are there
        assert_eq!(g.drawn(60).iter().map(|d| d.index).collect::<Vec<_>>(), [None, None, Some(0), Some(1)]);
        // the ones that stay glide up, whole
        let (y, seen, index) = at(&g, "d", 60);
        assert!(y > 1.0 && y < 3.0);
        assert_eq!((seen, index), (1.0, Some(1)));
        assert_eq!(g.drawn(2_000).len(), 2);
    }

    #[test]
    fn a_change_in_mid_flight_goes_on_from_where_everything_is() {
        let mut g = list(&["a", "b", "c", "d"]);
        g.set(vec!["a", "b"], |r| *r, 0, true);
        let (h, c) = (g.height(70), at(&g, "c", 70));
        g.set(vec!["a", "b", "c"], |r| *r, 70, true);
        assert!((g.height(70) - h).abs() < 1e-4);
        assert!((at(&g, "c", 70).1 - c.1).abs() < 1e-4);
        assert_eq!(at(&g, "c", 70).2, Some(2));
        // (and as fast as it was: the next ms is no jump either)
        assert!((g.height(71) - h).abs() < 0.05);
        assert!(g.settled(2_000));
        assert_eq!((g.height(2_000), g.drawn(2_000).len()), (3.0, 3));
    }

    #[test]
    fn a_row_that_gets_a_second_line_moves_the_ones_under_it() {
        let tall = 1.4;
        let mut g = RowGlide::new();
        g.set_sized(vec![("a", 1.0), ("b", 1.0), ("c", 1.0)], |r| *r, 0, true);
        g.set_sized(vec![("a", 1.0), ("b", tall), ("c", 1.0)], |r| *r, 100, true);
        assert!(!g.settled(100));
        for t in [100, 130, 180, 250, 2_000] {
            let rows = g.drawn(t);
            // each row ends where the next one begins, and the last one where the list ends
            for (row, next) in rows.iter().zip(rows[1..].iter().map(|d| d.y).chain([g.height(t)])) {
                assert!((row.y + row.h - next).abs() < 0.01, "at {t}: {} ends at {}, not at {next}", row.row, row.y + row.h);
            }
        }
        assert!(g.settled(2_000));
        assert_eq!(g.drawn(2_000).iter().map(|d| (d.y, d.h)).collect::<Vec<_>>(), [(0.0, 1.0), (1.0, tall), (1.0 + tall, 1.0)]);
        // the same rows again start nothing
        g.set_sized(vec![("a", 1.0), ("b", tall), ("c", 1.0)], |r| *r, 3_000, true);
        assert!(g.settled(3_000));
    }

    /// At both ends the row looks as it does at rest, on the way its second line comes and goes with the height, and the swing past
    /// the end adds nothing.
    #[test]
    fn the_second_line_comes_and_goes_with_the_height() {
        for two in [52.0 / 37.0, 1.4, 63.0 / 45.0] {
            let share = |g: &RowGlide<&str>, t| second_line(g.drawn(t)[0].h, two);
            let mut g = RowGlide::new();
            g.set_sized(vec![("a", 1.0)], |r| *r, 0, true);
            assert_eq!(share(&g, 0), 0.0);
            for (from, tall, end) in [(0, two, 1.0), (2_000, 1.0, 0.0)] {
                g.set_sized(vec![("a", tall)], |r| *r, from, true);
                let mut last = 1.0 - end;
                assert!((share(&g, from) - last).abs() < 1e-4, "nothing jumps");
                for t in (from..from + 170).step_by(8) {
                    let now = share(&g, t);
                    assert!((now - last) * (2.0 * end - 1.0) >= -1e-4 && (now - last).abs() < 0.2, "at {t}: {last} to {now}");
                    last = now;
                }
                assert_eq!(share(&g, from + 1_900), end);
            }
        }
    }

    #[test]
    fn rows_that_came_and_went_do_not_pile_up() {
        let mut g = list(&["a"]);
        for n in 0..50u64 {
            g.set(if n % 2 == 0 { vec!["a", "b"] } else { vec!["a", "c"] }, |r| *r, n * 1_000, true);
        }
        assert!(g.items.len() <= 3);
    }
}
