//! With `Settings::drag_makes_room`, where something dragged would land in a list: the rows make way for it, and the place that opens
//! wears the look a dragged tab's has among the tabs ([`tab_split::landing_slot`]). A row that is being moved is lifted out as a tab
//! is ([`lifted_row`]) and leaves its old place meanwhile, so the list keeps its length and nothing under it moves. Let go of, the
//! place stays until the list has the row, which then stands right there.
//!
//! The pinned folders of the sidebar use it, for a folder dragged to them and for one that changes its place among them.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::*;

use rf_ui::{FluentBuilder as _, Icon, IconName as L, h_flex, tokens::icon};

use super::tab_split::{self, Shown};
use crate::theme::{self, Palette};

/// How much of the place is left to see while letting go would do something else (the pointer is on the middle of a folder's row).
const FAINT: f32 = 0.35;

/// Something from outside the list opens a place once the pointer has moved by no more than [`REST_PX`] in [`REST_MS`].
///
/// WHY not at once: on its way to a folder the pointer crosses the edges of other rows. A place that opened there moved every row under
/// it down by one, and what was dropped where the folder had stood went into the one above it.
const REST_PX: f32 = 12.;
pub(super) const REST_MS: u64 = 100;

/// What the pointer is on, for something dragged over the rows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Over {
    /// It would land before this row (the number of rows: after the last one).
    Place(usize),
    /// The middle of a row, which takes what is dragged itself.
    Row,
    Nothing,
}

/// What is under `y`. `rows` are the rows' tops and bottoms as they stand with no place open, `step` is the room an open place takes.
/// `open` is the place that is open now, `moved` the row that is being dragged (`None`: something from outside the list, which a row
/// takes itself in its middle, or anywhere on it where `whole` says so). `branches` is the room that what is open under a row takes
/// (a pinned folder opened in place; 0 with nothing open): its rows take what comes from outside themselves, and a row that is moved
/// has it folded away.
///
/// WHY not where the rows are drawn at the moment: they are on their way for a while, and a row passing under a pointer that stands
/// still would send the place back and forth. This looks at where they come to rest, and there the place just opened is what is under
/// the pointer, so the same `y` always gives the same answer again.
fn over(rows: &[(f32, f32)], branches: &[f32], step: f32, y: f32, open: Option<usize>, moved: Option<usize>, whole: impl Fn(usize) -> bool) -> Over {
    let branch = |i: usize| branches.get(i).copied().unwrap_or(0.);
    let folded = open.and(moved).map_or(0., branch);
    // (nothing open yet: the dragged row still stands in its own place, which is as good as open)
    let open = open.or(moved);
    if rows.first().is_none_or(|r| y < r.0) {
        return Over::Place(0);
    }
    for (i, &(top, bottom)) in rows.iter().enumerate().filter(|(i, _)| Some(*i) != moved) {
        let mut shift = 0.;
        if open.is_some_and(|k| i >= k) {
            shift += step;
        }
        if moved.is_some_and(|m| i > m) {
            shift -= step + folded;
        }
        let (top, bottom) = (top + shift, bottom + shift);
        if moved.is_none() && y >= bottom && y < bottom + branch(i) {
            return Over::Row;
        }
        if y < top || y >= bottom {
            continue;
        }
        return match open {
            // a moved row trades places with this one. (Not before the pointer is where the place comes to: a row taller than the moved
            // one would still be under the pointer, and trade back.)
            Some(k) if moved.is_some() => {
                let passed = if i >= k { y >= bottom - step } else { y < top + step };
                Over::Place(if !passed { k } else if i >= k { i + 1 } else { i })
            }
            _ if whole(i) => Over::Row,
            _ => {
                let edge = (bottom - top) / 4.;
                if y < top + edge {
                    Over::Place(i)
                } else if y >= bottom - edge {
                    Over::Place(i + 1)
                } else {
                    Over::Row
                }
            }
        };
    }
    // on the open place, or between two rows
    open.map_or(Over::Nothing, Over::Place)
}

/// Which row the one at `from` trades places with to stand in place `k` (`None`: it stands there already): down after it, up before it.
pub(super) fn row_moved_onto(from: usize, k: usize) -> Option<usize> {
    if k > from + 1 {
        Some(k - 1)
    } else {
        (k < from).then_some(k)
    }
}

/// A row that is being dragged, at the pointer: the look of a dragged tab (`TabDragPopupView`), as large as the row. The open place
/// is empty meanwhile: this has the name, and lies nearly over it.
pub(super) fn lifted_row(glyph: L, title: SharedString, size: Size<Pixels>, p: &Palette) -> Div {
    // (on the sidebar's rail a row is its icon)
    let narrow = size.width < px(80.);
    // (opaque underneath: a tab is dragged over the empty strip, this over other rows' names)
    div().w(size.width).h(size.height).rounded(theme::RADIUS).bg(Hsla { a: 1., ..p.content_bg }).child(
        h_flex()
            .size_full()
            .px_3()
            .gap_2()
            .items_center()
            .when(narrow, |d| d.px_0().justify_center())
            .rounded(theme::RADIUS)
            .bg(p.tab_active)
            .border_1()
            .border_color(p.accent)
            .text_sm()
            .text_color(p.text)
            .child(Icon::new(glyph).size(icon::SM).text_color(p.accent))
            .when(!narrow, |d| d.child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(title))),
    )
}

/// The rows as they were laid out last with no place open, from the list's own top, and what of the list is in view.
#[derive(Default, Clone)]
struct Measured {
    rows: Vec<(f32, f32)>,
    /// What is open under each row takes this much, the room before it included (0: nothing is).
    branches: Vec<f32>,
    /// The room between two rows.
    gap: f32,
    width: Pixels,
    view: Bounds<Pixels>,
}

/// Something dragged that belongs in the list.
pub(super) struct Dragged {
    /// Its row, when it is one of the list's.
    pub moved: Option<usize>,
    pub title: SharedString,
}

/// The state of one list. `K` is what tells its rows apart: when they change, a place counted among the old ones is gone.
pub(super) struct DropGap<K> {
    rows: Vec<K>,
    /// The place that is open, and whether letting go lands there.
    open: Option<usize>,
    lands: bool,
    /// The place under a pointer that has not come to rest, and where it was last seen to move. Letting go lands there too.
    passing: Option<(usize, Point<Pixels>)>,
    moved: Option<usize>,
    title: SharedString,
    /// The drawing of the list the pointer is in: the sidebar is drawn twice while it comes out of the rail.
    side: usize,
    measured: Rc<RefCell<[Measured; 2]>>,
    /// Let go of, and the list does not have it yet. Whether its rows will change by more than the place of the Recycle Bin.
    held: Option<bool>,
    serial: u64,
    // what is drawn
    opening: Shown<()>,
    lighting: Shown<()>,
    places: Vec<(usize, Shown<()>)>,
    drawn: Vec<(usize, f32)>,
    share: f32,
    light: f32,
    /// A row's height and the room between two.
    size: (f32, f32),
}

impl<K> Default for DropGap<K> {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            open: None,
            lands: false,
            passing: None,
            moved: None,
            title: SharedString::default(),
            side: 0,
            measured: Rc::default(),
            held: None,
            serial: 0,
            opening: Shown::default(),
            lighting: Shown::default(),
            places: Vec::new(),
            drawn: Vec::new(),
            share: 0.,
            light: 0.,
            size: (0., 0.),
        }
    }
}

impl<K: PartialEq> DropGap<K> {
    /// The rows about to be drawn. Other ones than before: what was let go of has its row now (or the list changed in some other
    /// way), so the place is gone at once, and the row stands where it was.
    pub(super) fn set_rows(&mut self, rows: Vec<K>) {
        if self.rows != rows {
            *self = Self { rows, measured: self.measured.clone(), serial: self.serial + 1, ..Self::default() };
        }
    }

    pub(super) fn rows(&self) -> &[K] {
        &self.rows
    }

    /// Moves what is drawn on, for the frame being drawn.
    pub(super) fn frame(&mut self, dragging: bool, window: &Window) {
        if !dragging && self.held.is_none() {
            (self.open, self.passing) = (None, None);
        }
        self.share = self.opening.frame(self.open.map(|_| ()), window).map_or(0., |(_, t)| t);
        if let Some(k) = self.open.filter(|k| !self.places.iter().any(|(p, _)| p == k)) {
            self.places.push((k, Shown::default()));
        }
        let open = self.open;
        let mut drawn = Vec::new();
        self.places.retain_mut(|(k, shown)| match shown.frame((open == Some(*k)).then_some(()), window) {
            Some((_, t)) => {
                drawn.push((*k, t));
                true
            }
            None => false,
        });
        // (together they take exactly one row's room, also while one closes and another opens)
        let sum: f32 = drawn.iter().map(|(_, t)| t).sum();
        self.drawn = drawn.into_iter().map(|(k, t)| (k, if sum > 0. { t / sum * self.share } else { 0. })).collect();
        // (it does not fade in twice: with a place that only opens now it is there from the start)
        let lit = open.is_none() || self.lands;
        self.light = if self.share == 0. { 1. } else { 1. - (1. - FAINT) * self.lighting.frame((!lit).then_some(()), window).map_or(0., |(_, t)| t) };
        if self.share == 0. && self.open.is_none() {
            self.moved = None;
            self.lighting = Shown::default();
        }
    }

    /// Something is dragged with the pointer at `at`, and the list is at `list`. `what`: `None` if it does not belong in the list.
    /// `whole`: the rows that take it themselves anywhere. True when the list has to be drawn again.
    pub(super) fn pointer(&mut self, side: usize, list: Bounds<Pixels>, at: Point<Pixels>, what: Option<Dragged>, row_h: f32, whole: impl Fn(&K) -> bool) -> bool {
        let before = (self.open, self.lands());
        let measured = self.measured.borrow()[side].clone();
        // (a long list goes on under what covers its end: only the part in view counts)
        let inside = list.contains(&at) && measured.view.contains(&at) && measured.rows.len() == self.rows.len();
        match what.filter(|_| inside) {
            Some(Dragged { moved, title }) => {
                let height = moved.or(Some(0)).and_then(|i| measured.rows.get(i)).map_or(row_h, |r| r.1 - r.0);
                let was_open = self.open.filter(|_| self.moved == moved);
                match over(&measured.rows, &measured.branches, height + measured.gap, f32::from(at.y - list.top()), was_open, moved, |i| whole(&self.rows[i])) {
                    Over::Place(k) if moved.is_none() && was_open.is_none() => {
                        if self.passing.is_none_or(|(p, from)| p != k || (at - from).magnitude() > f64::from(REST_PX)) {
                            self.passing = Some((k, at));
                            self.serial += 1;
                        }
                        (self.side, self.moved, self.title, self.size) = (side, moved, title, (height, measured.gap));
                    }
                    Over::Place(k) => {
                        // (right after a row is where it is already)
                        self.open = Some(if moved.is_some_and(|m| k == m + 1) { k - 1 } else { k });
                        self.lands = true;
                        (self.side, self.moved, self.title, self.size) = (side, moved, title, (height, measured.gap));
                    }
                    Over::Row => (self.lands, self.passing) = (false, None),
                    Over::Nothing => {}
                }
            }
            // (the list drawn a second time under this one does not close what this one opened)
            None if self.side == side => (self.open, self.lands, self.passing) = (None, false, None),
            None => {}
        }
        before != (self.open, self.lands())
    }

    /// While the pointer has not come to rest: a number that is another one each time it has moved on. [`Self::rested`] wants it
    /// back after [`REST_MS`].
    pub(super) fn passing(&self) -> Option<u64> {
        self.passing.map(|_| self.serial)
    }

    /// The place under the pointer opens, if it has not moved on since. True when the list has to be drawn again.
    pub(super) fn rested(&mut self, serial: u64) -> bool {
        let Some((k, _)) = self.passing.take_if(|_| self.serial == serial) else { return false };
        (self.open, self.lands) = (Some(k), true);
        true
    }

    /// The place letting go now lands in.
    pub(super) fn lands(&self) -> Option<usize> {
        self.passing.map(|(k, _)| k).or(self.open.filter(|_| self.lands)).filter(|_| self.held.is_none())
    }

    /// Let go of: the open place, if there is one, stays until the rows change or [`Self::release`]. `rows_change` is what
    /// [`Self::waits`] answers with meanwhile.
    pub(super) fn hold(&mut self, rows_change: bool) -> Option<u64> {
        if let Some((k, _)) = self.passing.take() {
            (self.open, self.lands) = (Some(k), true);
        }
        self.open?;
        self.held = Some(rows_change);
        self.serial += 1;
        Some(self.serial)
    }

    /// Nothing came of it (or it takes too long): the place closes. False when that is over already.
    pub(super) fn release(&mut self, serial: u64) -> bool {
        self.serial == serial && self.held.take().is_some()
    }

    /// Whether something was let go of that the rows do not show yet.
    pub(super) fn waits(&self) -> bool {
        self.held == Some(true)
    }

    /// The place before row `k`, as far as it is open. `icon_x`: the middle of the rows' icons (`None`: the rows are icons alone).
    pub(super) fn place(&self, k: usize, icon_x: Option<f32>, p: &Palette) -> Option<AnyElement> {
        let t = self.drawn.iter().find(|(p, _)| *p == k)?.1;
        let (h, gap) = self.size;
        let slot = if self.moved.is_some() {
            tab_split::landing_frame(p)
        } else {
            // (its border is 1 px)
            tab_split::landing_slot(self.title.clone(), icon_x.is_none(), p).when_some(icon_x, |d, x| d.pl(px(x - 1.) - icon::SM / 2.))
        };
        // (the room before it opens with it, so nothing jumps by it)
        let place = div().flex_shrink_0().w_full().overflow_hidden().h(px(h * t)).mt(px(gap * (t - 1.))).opacity(t * self.light);
        Some(place.child(slot.size_full()).into_any_element())
    }

    /// Row `i`'s size as it was laid out last, for the moment it is lifted.
    pub(super) fn row_size(&self, side: usize, i: usize) -> impl Fn() -> Option<Size<Pixels>> + 'static {
        let measured = self.measured.clone();
        move || {
            let m = &measured.borrow()[side];
            m.rows.get(i).map(|r| size(m.width, px(r.1 - r.0)))
        }
    }

    /// Row `i` as it is drawn: the one being moved gives up as much room as the open place takes.
    pub(super) fn row(&self, i: usize, row: Stateful<Div>) -> Stateful<Div> {
        if self.moved != Some(i) || self.share == 0. {
            return row;
        }
        let ((h, gap), left) = (self.size, 1. - self.share);
        row.flex_shrink_0().overflow_hidden().h(px(h * left)).mt(px(-gap * self.share)).opacity(left)
    }

    /// What is open under row `i`, as it is drawn: it goes with a row that is being moved, and is back where that comes to stand.
    pub(super) fn branch(&self, side: usize, i: usize, branch: Stateful<Div>) -> Stateful<Div> {
        if self.moved != Some(i) || self.share == 0. {
            return branch;
        }
        let measured = self.measured.borrow();
        let (gap, left) = (measured[side].gap, 1. - self.share);
        let h = (measured[side].branches.get(i).copied().unwrap_or(0.) - gap).max(0.);
        branch.overflow_hidden().h(px(h * left)).mt(px(-gap * self.share)).opacity(left)
    }

    /// Measures the list as it is laid out: `rows` says which of its children are the rows, and whether the child after one is what is
    /// open under it (all counted with no place open). A heading may stand before them.
    pub(super) fn measure(&self, side: usize, rows: Vec<(usize, bool)>) -> impl Fn(Vec<Bounds<Pixels>>, &mut Window, &mut App) + 'static {
        let (measured, resting) = (self.measured.clone(), self.share == 0. && self.drawn.is_empty());
        move |children, window, _| {
            let to = &mut measured.borrow_mut()[side];
            to.view = window.content_mask().bounds;
            let Some(top) = children.first().map(|b| b.top()).filter(|_| resting) else { return };
            to.rows = rows.iter().filter_map(|&(i, _)| children.get(i)).map(|b| (f32::from(b.top() - top), f32::from(b.bottom() - top))).collect();
            to.width = rows.first().and_then(|&(i, _)| children.get(i)).map_or(px(0.), |b| b.size.width);
            if let [a, b, ..] = &children[..] {
                to.gap = f32::from(b.top() - a.bottom());
            }
            to.branches = rows.iter().map(|&(i, open)| children.get(i + 1).filter(|_| open).map_or(0., |b| f32::from(b.size.height) + to.gap)).collect();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DropGap, Dragged, Measured, Over, row_moved_onto};
    use gpui::{Bounds, point, px, size};

    /// Rows of 32 px, 2 px apart, under a heading of 30.
    fn rows(n: usize) -> Vec<(f32, f32)> {
        (0..n).map(|i| (30. + 34. * i as f32, 62. + 34. * i as f32)).collect()
    }
    const STEP: f32 = 34.;

    /// Nothing is open under any row.
    fn over(rows: &[(f32, f32)], step: f32, y: f32, open: Option<usize>, moved: Option<usize>, whole: impl Fn(usize) -> bool) -> Over {
        super::over(rows, &[], step, y, open, moved, whole)
    }

    /// Four rows with no heading over them; 60 px are open under the second and 100 px under the last.
    fn opened() -> (Vec<(f32, f32)>, Vec<f32>) {
        (vec![(0., 32.), (34., 66.), (130., 162.), (164., 196.)], vec![0., 62., 0., 102.])
    }

    #[test]
    fn what_is_open_under_a_row_takes_files_itself() {
        let (rows, branches) = opened();
        let see = |y, open| super::over(&rows, &branches, STEP, y, open, None, |_| false);
        // with no heading the first row's own edge is the place before it
        assert_eq!(see(1., None), Over::Place(0));
        // the second row's lower edge is the place after it, which is after what is open under it
        assert_eq!(see(65., None), Over::Place(2));
        for open in [None, Some(2), Some(3)] {
            assert_eq!([67., 90., 127.].map(|y| see(y, open)), [Over::Row; 3], "{open:?} open");
        }
        // that place, once open, is itself; and one open further up moves the branch down
        assert_eq!(see(140., Some(2)), Over::Place(2));
        assert_eq!(see(140., Some(0)), Over::Row);
        assert_eq!(see(290., None), Over::Row);
    }

    #[test]
    fn a_moved_row_has_its_branch_folded_away() {
        let (rows, branches) = opened();
        let see = |y, open| super::over(&rows, &branches, STEP, y, open, Some(1), |_| false);
        assert_eq!(see(50., None), Over::Place(1));
        // the third row stands right under the open place now, not 62 px further down
        assert_eq!(see(90., Some(1)), Over::Place(3));
        assert_eq!(see(90., Some(3)), Over::Place(3));
        // the branch of another row is no place of its own
        assert_eq!(see(180., Some(3)), Over::Place(3));
    }

    fn from_outside(y: f32, open: Option<usize>) -> Over {
        over(&rows(4), STEP, y, open, None, |_| false)
    }

    #[test]
    fn the_quarters_of_a_row_open_a_place_and_its_middle_is_the_folder() {
        assert_eq!(from_outside(64., None), Over::Place(1));
        assert_eq!(from_outside(71.9, None), Over::Place(1));
        assert_eq!(from_outside(72., None), Over::Row);
        assert_eq!(from_outside(87.9, None), Over::Row);
        assert_eq!(from_outside(88., None), Over::Place(2));
        // the heading is before the first row, and with no rows there is one place
        assert_eq!(from_outside(5., None), Over::Place(0));
        assert_eq!(over(&[], STEP, 5., None, None, |_| false), Over::Place(0));
    }

    #[test]
    fn half_of_a_row_stays_the_folder_whatever_is_open() {
        for open in std::iter::once(None).chain((0..=4).map(Some)) {
            for (i, (top, _)) in rows(4).into_iter().enumerate() {
                let top = top + if open.is_some_and(|k| i >= k) { STEP } else { 0. };
                for y in [top + 8., top + 16., top + 23.9] {
                    assert_eq!(from_outside(y, open), Over::Row, "row {i}, {open:?} open");
                }
            }
        }
    }

    #[test]
    fn the_open_place_is_itself() {
        // open before row 2: it stands from 98 to 130
        for y in [98., 114., 129.9] {
            assert_eq!(from_outside(y, Some(2)), Over::Place(2));
        }
    }

    #[test]
    fn a_row_can_take_everything_itself() {
        let bin = |i: usize| i == 1;
        assert_eq!(over(&rows(3), STEP, 65., None, None, bin), Over::Row);
        assert_eq!(over(&rows(3), STEP, 95., None, None, bin), Over::Row);
        assert_eq!(over(&rows(3), STEP, 61., None, None, bin), Over::Place(1));
    }

    #[test]
    fn a_moved_row_takes_the_place_it_is_over() {
        let at = |y, open| over(&rows(4), STEP, y, open, Some(1), |_| false);
        // over its own place nothing changes
        assert_eq!(at(70., None), Over::Place(1));
        // down over the next row: after it; up over the one before: before it
        assert_eq!(at(99., None), Over::Place(3));
        assert_eq!(at(60., None), Over::Place(0));
        assert_eq!(at(5., None), Over::Place(0));
        assert_eq!(at(163., None), Over::Place(4));
        // and back
        assert_eq!(at(90., Some(4)), Over::Place(2));
    }

    #[test]
    fn a_place_is_the_row_it_trades_places_with() {
        // a, b, c, d; b is moved
        assert_eq!([0, 1, 2, 3, 4].map(|k| row_moved_onto(1, k)), [Some(0), None, None, Some(2), Some(3)]);
    }

    #[test]
    fn a_pointer_that_stands_still_gives_the_same_place_again() {
        // (a row being moved, and one from outside; also rows of different heights, as drives with and without a bar)
        let uneven = vec![(20., 40.), (42., 90.), (92., 112.), (114., 170.)];
        for (list, branches) in [(rows(4), Vec::new()), (uneven, Vec::new()), opened()] {
            let end = list[3].1 + 180.;
            for moved in std::iter::once(None).chain((0..4).map(Some)) {
                let step = list[moved.unwrap_or(0)].1 - list[moved.unwrap_or(0)].0 + 2.;
                for start in std::iter::once(None).chain((0..=4).map(Some)) {
                    let mut y = 0.;
                    while y < end {
                        let see = |open| super::over(&list, &branches, step, y, open, moved, |_| false);
                        // (a pointer that has come from anywhere may pass a row of another height first)
                        let mut open = start;
                        let mut seen = see(open);
                        for _ in 0..4 {
                            if let Over::Place(k) = seen {
                                open = Some(k);
                            }
                            seen = see(open);
                        }
                        for _ in 0..4 {
                            if let Over::Place(k) = seen {
                                open = Some(k);
                            }
                            assert_eq!(see(open), seen, "at {y}, {moved:?} moved, {start:?} open before");
                        }
                        y += 0.5;
                    }
                }
            }
        }
    }

    /// A list of five rows on the screen, and something from outside dragged over it to `y`.
    fn list() -> DropGap<usize> {
        let mut gap = DropGap::<usize>::default();
        gap.set_rows((0..5).collect());
        let view = Bounds::new(point(px(0.), px(0.)), size(px(200.), px(400.)));
        gap.measured.borrow_mut()[0] = Measured { rows: rows(5), branches: Vec::new(), gap: 2., width: px(200.), view };
        gap
    }

    fn drag(gap: &mut DropGap<usize>, y: f32) {
        let list = Bounds::new(point(px(0.), px(0.)), size(px(200.), px(400.)));
        gap.pointer(0, list, point(px(50.), px(y)), Some(Dragged { moved: None, title: "x".into() }), 32., |_| false);
    }

    #[test]
    fn rows_stay_where_they_are_under_a_pointer_that_passes() {
        // from the first row's edge to the middle of the fourth, 15 px at a time: no place opens, and that folder takes it
        let (mut gap, rows) = (list(), rows(5));
        let middle = (rows[3].0 + rows[3].1) / 2.;
        let mut seen = Vec::new();
        for i in (0..7).rev() {
            drag(&mut gap, middle - 15. * i as f32);
            seen.extend(gap.passing());
            assert_eq!(gap.open, None);
        }
        assert!(!seen.is_empty(), "it crossed the edges of rows");
        assert_eq!(gap.lands(), None);
        assert!(seen.into_iter().all(|serial| !gap.rested(serial)), "nothing opens later for where it was");
    }

    #[test]
    fn a_place_opens_under_a_pointer_that_rests_and_takes_a_quick_drop_too() {
        let (mut gap, rows) = (list(), rows(5));
        drag(&mut gap, rows[2].0 + 1.);
        let serial = gap.passing().unwrap();
        assert_eq!((gap.open, gap.lands()), (None, Some(2)), "let go of at once, it lands there");
        // a hand is never quite still
        drag(&mut gap, rows[2].0 + 4.);
        assert_eq!(gap.passing(), Some(serial));
        assert!(gap.rested(serial));
        assert_eq!((gap.open, gap.lands(), gap.passing()), (Some(2), Some(2), None));
        // open once, the place goes along at once
        drag(&mut gap, rows[2].1 + 34. - 1.);
        assert_eq!((gap.open, gap.lands()), (Some(3), Some(3)));
    }
}
