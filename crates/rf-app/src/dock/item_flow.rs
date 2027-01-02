//! An app opened or closed: the middle island's icons slide from where they stood to their new places, the new icon grows in at its
//! place, the one that is gone shrinks away where it stood, and the glass gets wider or narrower in the same motion. Before this they
//! all took their new places in one frame, half a slot further along (the island is centred).
//!
//! Pure: the time, the places and the targets are the caller's (`middle.rs`). An icon is known by its app and not by its index. The
//! places a motion starts from are the SCREEN's, along the dock in dock units: the island gets another width and begins
//! somewhere else at the same moment, and an icon has to start where the eye last saw it. (Its window stays: `host::with_spare`.) The targets are asked for in every frame, so the magnification and
//! a dock that turns thin meanwhile go on under the motion. At rest there is no [`Flow`] at all.

/// How long the icons take, at the Dock's normal speed (`plan::paced`).
pub const FLOW_MS: u32 = 200;

/// An icon as it was drawn: which one, where along the dock, how wide, and how much of it was to be seen (0 to 1).
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    pub key: String,
    pub x: f32,
    pub w: f32,
    pub shown: f32,
}

impl Seen {
    fn centre(&self) -> f32 {
        self.x + self.w / 2.0
    }
}

/// An icon that is gone from the island: how it was last drawn, and the items (by index) that close over its place.
#[derive(Clone, Debug, PartialEq)]
pub struct Leaving {
    pub seen: Seen,
    before: Option<usize>,
    after: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Flow {
    /// Set by the first frame: the work between the change and that frame is not part of the motion.
    t0: Option<u64>,
    dur: u32,
    bounce: f32,
    /// Where each item starts, in the order of the items.
    from: Vec<Seen>,
    /// The glass's two ends at the start.
    glass: (f32, f32),
    pub leaving: Vec<Leaving>,
}

/// Every item's own key: the same app twice (two separators, too) is told apart by its place among its equals.
pub fn unique(keys: impl Iterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut count = std::collections::HashMap::new();
    for key in keys {
        let n = count.entry(key.clone()).or_insert(0u32);
        *n += 1;
        out.push(format!("{key}\u{0}{n}"));
    }
    out
}

/// The middle of the room between an item that ends at `left` and one that begins at `right`; with only one of them, half a gap from it.
fn between(left: Option<f32>, right: Option<f32>, gap: f32) -> Option<f32> {
    match (left, right) {
        (Some(l), Some(r)) => Some((l + r) / 2.0),
        (Some(l), None) => Some(l + gap / 2.0),
        (None, Some(r)) => Some(r - gap / 2.0),
        (None, None) => None,
    }
}

impl Flow {
    /// The motion from what was drawn (`items`, the icons on their way out `leaving`, the glass's ends) to the items `keys`. `None`:
    /// nothing moves (the same items, nothing drawn yet, animations off: `dur` 0).
    pub fn begin(items: Vec<Seen>, leaving: Vec<Seen>, glass: (f32, f32), keys: &[String], gap: f32, dur: u32, bounce: f32) -> Option<Flow> {
        if dur == 0 || items.is_empty() || keys.is_empty() || items.iter().map(|s| &s.key).eq(keys) {
            return None;
        }
        let stood = |key: &String| items.iter().find(|s| s.key == *key);
        let from: Vec<Seen> = keys
            .iter()
            .enumerate()
            .map(|(ix, key)| {
                // (an app that comes back while its icon is still shrinking grows again from there)
                if let Some(seen) = stood(key).or_else(|| leaving.iter().find(|s| s.key == *key)) {
                    return seen.clone();
                }
                let left = keys[..ix].iter().rev().find_map(stood).map(|s| s.x + s.w);
                let right = keys[ix + 1..].iter().find_map(stood).map(|s| s.x);
                Seen { key: key.clone(), x: between(left, right, gap).unwrap_or((glass.0 + glass.1) / 2.0), w: 0.0, shown: 0.0 }
            })
            .collect();
        let gone = items.iter().chain(&leaving).filter(|s| !keys.contains(&s.key) && s.shown > 0.0);
        let leaving = gone
            .map(|seen| Leaving {
                before: from.iter().rposition(|f| stood(&f.key).is_some() && f.centre() < seen.centre()),
                after: from.iter().position(|f| stood(&f.key).is_some() && f.centre() > seen.centre()),
                seen: seen.clone(),
            })
            .collect();
        Some(Flow { t0: None, dur, bounce, from, glass, leaving })
    }

    /// How much of the way is still to go at `now`: 1 at the start, 0 at the end (a little under 0 with the livelier motion).
    pub fn left(&mut self, now: u64) -> f32 {
        let t0 = *self.t0.get_or_insert(now);
        1.0 - rf_win::dock::spring::curve_with(now.saturating_sub(t0) as f32 / self.dur as f32, self.bounce)
    }

    pub fn done(&self, now: u64) -> bool {
        self.t0.is_some_and(|t| now.saturating_sub(t) >= u64::from(self.dur))
    }

    pub fn len(&self) -> usize {
        self.from.len()
    }

    /// `left` made less, for everything alike, when the glass as it stood does not fit into the window it has now (`room`, the
    /// window's two ends; several apps closed at once): the motion then begins a little on the way instead of being cut off.
    pub fn fitted(&self, left: f32, target: (f32, f32), room: (f32, f32)) -> f32 {
        let share = |over: f32, free: f32| if over > free { free.max(0.0) / over } else { 1.0 };
        left * share(target.0 - self.glass.0, target.0 - room.0).min(share(self.glass.1 - target.1, room.1 - target.1))
    }

    /// The glass's ends with `left` of the way to go.
    pub fn glass(&self, target: (f32, f32), left: f32) -> (f32, f32) {
        (target.0 + (self.glass.0 - target.0) * left, target.1 + (self.glass.1 - target.1) * left)
    }

    /// Item `ix` with its place at `x`, `w` wide: where it is drawn, how wide, and how much of it is to be seen.
    pub fn item(&self, ix: usize, (x, w): (f32, f32), left: f32) -> (f32, f32, f32) {
        let from = &self.from[ix];
        let centre = x + w / 2.0;
        let c = centre + (from.centre() - centre) * left;
        let w = (w + (from.w - w) * left).max(0.0);
        (c - w / 2.0, w, (1.0 + (from.shown - 1.0) * left).clamp(0.0, 1.0))
    }

    /// The same for an icon on its way out; `targets` are the places of the items.
    pub fn gone(&self, l: &Leaving, targets: &[(f32, f32)], gap: f32, left: f32) -> (f32, f32, f32) {
        let end = between(l.before.map(|i| targets[i].0 + targets[i].1), l.after.map(|i| targets[i].0), gap).unwrap_or(l.seen.centre());
        let c = end + (l.seen.centre() - end) * left;
        let w = (l.seen.w * left).max(0.0);
        (c - w / 2.0, w, (l.seen.shown * left).clamp(0.0, 1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAP: f32 = 10.0;

    /// Icons of 44 with a gap of 10 around the middle of the screen (1000), 12 of glass at each end, as the island stands them.
    fn island(names: &[&str]) -> (Vec<Seen>, (f32, f32)) {
        let w = names.len() as f32 * 54.0 - 10.0;
        let x0 = 1000.0 - w / 2.0;
        (names.iter().enumerate().map(|(i, n)| Seen { key: n.to_string(), x: x0 + i as f32 * 54.0, w: 44.0, shown: 1.0 }).collect(), (x0 - 12.0, x0 + w + 12.0))
    }

    fn keys(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    fn places(names: &[&str]) -> Vec<(f32, f32)> {
        island(names).0.iter().map(|s| (s.x, s.w)).collect()
    }

    fn begin(old: &[&str], new: &[&str]) -> Flow {
        let (items, glass) = island(old);
        Flow::begin(items, Vec::new(), glass, &keys(new), GAP, 200, 0.0).expect("something moves")
    }

    #[test]
    fn an_app_that_opens_moves_the_others_from_where_they_stood() {
        let mut f = begin(&["a", "b", "bin"], &["a", "b", "new", "bin"]);
        let (old, new) = (places(&["a", "b", "bin"]), places(&["a", "b", "new", "bin"]));
        assert_eq!(f.left(5000), 1.0, "the clock starts with the first frame");
        for (i, was) in [(0, 0), (1, 1), (3, 2)] {
            let (x, w, shown) = f.item(i, new[i], 1.0);
            assert!((x - old[was].0).abs() < 0.01 && w == 44.0 && shown == 1.0, "item {i} starts where it stood");
            assert_eq!(f.item(i, new[i], 0.0), (new[i].0, 44.0, 1.0), "and ends in its place");
        }
        let (x, w, shown) = f.item(2, new[2], 1.0);
        assert_eq!((w, shown), (0.0, 0.0), "the new one is not there yet");
        assert!((x - (old[1].0 + 44.0 + old[2].0) / 2.0).abs() < 0.01, "and grows out of the gap between its neighbours");
    }

    #[test]
    fn no_two_icons_touch_on_the_way_and_the_glass_holds_them_all() {
        for (old, new) in [(&["a", "b", "bin"][..], &["a", "b", "new", "bin"][..]), (&["a", "b", "c", "bin"], &["a", "c", "bin"]), (&["a", "b"], &["a", "b", "last"]), (&["a", "b", "last"], &["a", "b"])] {
            let f = begin(old, new);
            let (target, ends) = (places(new), island(new).1);
            for step in 0..=20 {
                let left = step as f32 / 20.0;
                let mut all: Vec<(f32, f32)> = (0..new.len()).map(|i| f.item(i, target[i], left)).chain(f.leaving.iter().map(|l| f.gone(l, &target, GAP, left))).map(|(x, w, _)| (x, w)).collect();
                all.sort_by(|a, b| a.0.total_cmp(&b.0));
                assert!(all.windows(2).all(|p| p[0].0 + p[0].1 <= p[1].0 + 0.01), "{old:?} to {new:?} at {left}: {all:?}");
                let g = f.glass(ends, left);
                assert!(all[0].0 >= g.0 && all[all.len() - 1].0 + all[all.len() - 1].1 <= g.1, "{old:?} to {new:?} at {left}: inside {g:?}");
            }
        }
    }

    #[test]
    fn an_app_that_closes_shrinks_where_it_stood() {
        let f = begin(&["a", "b", "c", "bin"], &["a", "b", "bin"]);
        let (was, target) = (places(&["a", "b", "c", "bin"])[2], places(&["a", "b", "bin"]));
        assert_eq!(f.leaving.len(), 1);
        let (x, w, shown) = f.gone(&f.leaving[0], &target, GAP, 1.0);
        assert!((x - was.0).abs() < 0.01 && w == 44.0 && shown == 1.0);
        let (x, w, shown) = f.gone(&f.leaving[0], &target, GAP, 0.0);
        assert!((x - (target[1].0 + 44.0 + target[2].0) / 2.0).abs() < 0.01 && w == 0.0 && shown == 0.0);
    }

    #[test]
    fn a_second_change_half_way_goes_on_from_where_the_icons_are() {
        let f = begin(&["a", "b", "bin"], &["a", "b", "new", "bin"]);
        let target = places(&["a", "b", "new", "bin"]);
        let ends = island(&["a", "b", "new", "bin"]).1;
        let names = keys(&["a", "b", "new", "bin"]);
        let drawn: Vec<Seen> = (0..4).map(|i| f.item(i, target[i], 0.4)).zip(&names).map(|((x, w, shown), k)| Seen { key: k.clone(), x, w, shown }).collect();
        let glass = f.glass(ends, 0.4);
        // the new app closes again at once
        let back = Flow::begin(drawn.clone(), Vec::new(), glass, &keys(&["a", "b", "bin"]), GAP, 200, 0.0).unwrap();
        let home = places(&["a", "b", "bin"]);
        for (i, was) in [(0, 0), (1, 1), (2, 3)] {
            let (x, w, _) = back.item(i, home[i], 1.0);
            assert!((x - drawn[was].x).abs() < 0.01 && (w - drawn[was].w).abs() < 0.01, "no jump of item {i}");
        }
        assert_eq!(back.glass(island(&["a", "b", "bin"]).1, 1.0), glass);
        let half = back.gone(&back.leaving[0], &home, GAP, 0.5);
        assert!(half.2 < drawn[2].shown && half.1 < drawn[2].w);
        // and opens once more while it is still shrinking: it grows from the size it has
        let still: Vec<Seen> = (0..3).map(|i| back.item(i, home[i], 0.5)).zip(["a", "b", "bin"]).map(|((x, w, shown), k)| Seen { key: k.into(), x, w, shown }).collect();
        let again = Flow::begin(still, vec![Seen { key: "new".into(), x: half.0, w: half.1, shown: half.2 }], glass, &names, GAP, 200, 0.0).unwrap();
        let (x, w, shown) = again.item(2, target[2], 1.0);
        assert!((x - half.0).abs() < 0.01 && (w - half.1).abs() < 0.01 && shown == half.2);
        assert!(again.leaving.is_empty());
    }

    #[test]
    fn nothing_moves_with_animations_off_or_without_a_change() {
        let (items, glass) = island(&["a", "bin"]);
        assert!(Flow::begin(items.clone(), Vec::new(), glass, &keys(&["a", "new", "bin"]), GAP, 0, 0.0).is_none(), "animations off");
        assert!(Flow::begin(items.clone(), Vec::new(), glass, &keys(&["a", "bin"]), GAP, 200, 0.0).is_none(), "the same items");
        assert!(Flow::begin(Vec::new(), Vec::new(), glass, &keys(&["a", "bin"]), GAP, 200, 0.0).is_none(), "nothing drawn yet");
    }

    #[test]
    fn it_ends_and_a_window_that_is_too_small_shortens_the_way() {
        let mut f = begin(&["a", "b", "c", "d", "bin"], &["a", "bin"]);
        assert!(!f.done(9000), "not begun");
        f.left(9000);
        assert!(!f.done(9199) && f.done(9200));
        assert_eq!(f.left(9200), 0.0);
        let ends = island(&["a", "bin"]).1;
        let room = (ends.0 - 40.0, ends.1 + 40.0);
        let left = f.fitted(1.0, ends, room);
        let g = f.glass(ends, left);
        assert!(left < 1.0 && g.0 >= room.0 - 0.01 && g.1 <= room.1 + 0.01);
        assert_eq!(f.fitted(1.0, ends, (0.0, 2000.0)), 1.0, "there is room: the whole way");
    }

    #[test]
    fn two_items_of_the_same_name_have_their_own_keys() {
        let k = unique(["sep", "a", "sep"].iter().map(|s| s.to_string()));
        assert!(k[0] != k[2] && k[0] != k[1]);
        assert_eq!(k, unique(["sep", "a", "sep"].iter().map(|s| s.to_string())));
    }
}
