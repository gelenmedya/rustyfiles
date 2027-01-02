//! Settings › Dual pane › "Tabs in dual pane": each pane of a split tab has tabs of its own (discussion 5550).
//!
//! The folder a pane shows stays where it always was, in `Tab::left` and `Tab::right`, so everything that works on the panes goes on as
//! before. The pane's other tabs wait behind it in [`PaneTabs`]. What is done to tabs (closing, moving, pinning, naming, the strip and
//! its menu) is written once, for the window's list. For a pane its own list stands in for the window's while the command runs, see
//! [`Workspace::in_strip`].

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, Ordering};

use gpui::*;
use rf_ui::{FluentBuilder as _, Icon, IconName as L, h_flex, tokens::icon};

use super::{
    FolderView, Location, TAB_MIN_W, TITLEBAR_LEAD, TITLEBAR_NEW_TAB_SIZE, Tab, TabDrag, Workspace, hide_tab_drag_popup, marks_to_restore, recent_order, session_place,
    session_text, tab_marks, titlebar_tabs_width,
};
use super::sidebar_tree::TabTree;
use crate::settings::{SessionPaneTabs, Settings};
use crate::t;
use crate::theme::{self, Palette};

/// The button that lists the window's tabs, with the gap before it.
const WINDOW_TABS_W: f32 = 44.;
/// What a pane's strip keeps free after its "+": the window is moved by it, and the next pane's tabs do not touch it.
const STRIP_GAP: f32 = 12.;
/// A tab in a pane's strip narrower than this has no terminal button. The button keeps its room while it is not seen, and in half a
/// window's width that room is what the folder's name needs (#5550).
const PANE_TAB_TERMINAL_MIN_W: f32 = 160.;

/// Whether a tab this wide has room for its terminal button. The window's own strip keeps its own rule.
pub(super) fn terminal_fits(in_pane: bool, tab_w: f32) -> bool {
    !in_pane || tab_w >= PANE_TAB_TERMINAL_MIN_W
}

/// The tabs of the two panes that are not on the screen. A tab has it only while a pane holds more than the folder it shows.
#[derive(Clone, Default)]
pub(super) struct PaneTabs {
    behind: [Behind; 2],
    /// The name, the pin and the tab to go back to of the folder the second pane shows. The first pane's are the tab's own.
    right_name: Option<String>,
    right_pinned: bool,
    right_back_to: Option<EntityId>,
    /// The sidebar's folder tree of the tab the second pane shows (`Settings::sidebar_tree_per_tab`).
    right_tree: TabTree,
    /// Where the window's tabs stood that came into the first pane when the view was split: see [`unfolded_order`].
    came_from: Vec<(EntityId, Option<EntityId>)>,
}

/// A pane's tabs without the one it shows, and the place that one has among them.
#[derive(Clone, Default)]
struct Behind {
    tabs: Vec<Tab>,
    at: usize,
    /// `TabUse::reached` of the shown one.
    reached: bool,
}

/// What a tab strip remembers between two frames. The window's strip has the same in `Workspace`; they change places while a pane's
/// strip is worked on.
#[derive(Default)]
pub(super) struct StripState {
    scroll: ScrollHandle,
    scrolled_to: Option<usize>,
    width: f32,
    widths: Vec<f32>,
    wheel: f32,
    list_open: bool,
    /// Where the strip was last drawn, for the list that opens under it.
    area: Rc<Cell<Bounds<Pixels>>>,
}

/// What a command that ran on a pane's tabs asks of the split itself, which it does not see.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AfterStrip {
    ClosePane,
    ToggleDual,
}

/// The order of the window's tabs once a pane's tabs are among them again. `stay`: the window's tabs without the split one; `before`:
/// which of them the split one stands after; `first`: the first pane's tabs, the shown one included; `second`: what the second pane had
/// behind. `came_from` has, for a tab that was the window's when the view was split, the one of `stay` it stood after (none: the first
/// place), and it goes back there. A tab opened since stays beside its neighbour.
fn unfolded_order<K: Copy + Eq>(stay: &[K], before: Option<K>, first: &[K], second: &[K], came_from: &[(K, Option<K>)]) -> Vec<K> {
    let place = |k: &K| came_from.iter().find(|(c, _)| c == k).map(|(_, a)| *a).filter(|a| a.is_none_or(|a| stay.contains(&a)));
    let mut last = first.iter().find_map(place).unwrap_or(before);
    let mut placed: Vec<(Option<K>, K)> = Vec::with_capacity(first.len() + second.len());
    for k in first {
        last = place(k).unwrap_or(last);
        placed.push((last, *k));
    }
    placed.extend(second.iter().map(|k| (last, *k)));
    let mut out = Vec::with_capacity(stay.len() + placed.len());
    for s in std::iter::once(None).chain(stay.iter().copied().map(Some)) {
        out.extend(s);
        out.extend(placed.iter().filter(|(after, _)| *after == s).map(|(_, k)| *k));
    }
    out
}

/// The two panes' tabs with the shown one of the pane that stayed in its place: among the second pane's when the first pane went and
/// its shown tab was kept, else where the first pane's shown one stood.
fn with_stayed<K>((mut first, first_at): (Vec<K>, usize), (mut second, second_at): (Vec<K>, usize), stayed: K, left_kept: bool) -> (Vec<K>, Vec<K>) {
    let (list, at) = if left_kept { (&mut second, second_at) } else { (&mut first, first_at) };
    list.insert(at.min(list.len()), stayed);
    (first, second)
}

/// Whether the tabs that are in both lists stand in the same order in both.
fn same_order<K: Copy + Eq>(was: &[K], now: &[K]) -> bool {
    was.iter().filter(|k| now.contains(k)).eq(now.iter().filter(|k| was.contains(k)))
}

/// A page the window has a whole tab for: it is never one of a pane's tabs.
fn window_page(loc: &Location) -> bool {
    matches!(loc, Location::Settings | Location::WhatsNew)
}

fn ids(tabs: &[Tab]) -> Vec<EntityId> {
    tabs.iter().map(|t| t.left.entity_id()).collect()
}

/// The pane whose tab is dragged (0: a tab of the window), beside `TAB_DRAGGED`.
static DRAGGED_FROM: AtomicIsize = AtomicIsize::new(0);

pub(super) fn drag_starts(pane: Option<bool>) {
    DRAGGED_FROM.store(pane.map_or(0, |right| 1 + isize::from(right)), Ordering::Relaxed);
}

pub(super) fn dragged_from() -> Option<bool> {
    match DRAGGED_FROM.load(Ordering::Relaxed) {
        0 => None,
        n => Some(n == 2),
    }
}

/// The tabs behind a pane as the session keeps them: `places` are the pane's tabs without the one it shows, which is in `session_tabs`
/// or `session_panes` as it always was. An older version reads those two and leaves this alone. A tab is (place, pinned, name, last in
/// front).
fn record(tab: usize, second: bool, at: usize, tabs: &[(Location, bool, Option<String>, u64)], ages: bool) -> SessionPaneTabs {
    let marks: Vec<_> = tabs.iter().map(|(_, pinned, name, _)| (*pinned, name.clone())).collect();
    SessionPaneTabs {
        tab,
        second,
        at,
        places: tabs.iter().map(|(loc, ..)| session_text(loc)).collect(),
        marks: tab_marks(&marks),
        used: if ages { tabs.iter().map(|t| t.3).collect() } else { Vec::new() },
        ..Default::default()
    }
}

/// What tells that these have to be written again, beside `session_key` (when each was last in front is not worth a write).
pub(super) fn key_of(records: &[SessionPaneTabs]) -> impl Iterator<Item = String> {
    records.iter().map(|r| format!("\u{3}{:?}", SessionPaneTabs { used: Vec::new(), ..r.clone() }))
}

impl Tab {
    /// The tabs of one pane, the shown one in its place, and where that is.
    fn pane_list(&self, right: bool) -> (Vec<Tab>, usize) {
        let own = self.own.as_deref();
        let mut shown = Tab::new(match &self.right {
            Some(r) if right => r.clone(),
            _ => self.left.clone(),
        });
        if right {
            shown.name = own.and_then(|o| o.right_name.clone());
            shown.pinned = own.is_some_and(|o| o.right_pinned);
            shown.back_to = own.and_then(|o| o.right_back_to);
        } else {
            (shown.name, shown.pinned, shown.back_to) = (self.name.clone(), self.pinned, self.back_to);
        }
        shown.tree = own.filter(|_| right).map_or(&self.tree, |o| &o.right_tree).clone();
        let Some(behind) = own.map(|o| &o.behind[usize::from(right)]) else { return (vec![shown], 0) };
        // (it is on the screen, so it is the one used last)
        shown.used.at = behind.tabs.iter().map(|t| t.used.at).max().unwrap_or(0) + 1;
        shown.used.reached = behind.reached;
        let at = behind.at.min(behind.tabs.len());
        let mut list = behind.tabs.clone();
        list.insert(at, shown);
        (list, at)
    }

    /// Puts back what [`Self::pane_list`] gave, after a command ran on it.
    fn set_pane_list(&mut self, right: bool, mut list: Vec<Tab>, at: usize) {
        if list.is_empty() {
            return;
        }
        let at = at.min(list.len() - 1);
        let reordered = !right && !same_order(&ids(&self.pane_list(false).0), &ids(&list));
        let shown = list.remove(at);
        let mut own = self.take_own();
        if reordered {
            own.came_from.clear();
        }
        own.behind[usize::from(right)] = Behind { tabs: list, at, reached: shown.used.reached };
        if right {
            self.right = Some(shown.left);
            (own.right_name, own.right_pinned, own.right_back_to, own.right_tree) = (shown.name, shown.pinned, shown.back_to, shown.tree);
        } else {
            self.left = shown.left;
            (self.name, self.pinned, self.back_to, self.tree) = (shown.name, shown.pinned, shown.back_to, shown.tree);
        }
        let needed = own.behind.iter().any(|b| !b.tabs.is_empty()) || own.right_name.is_some() || own.right_pinned;
        if !needed && self.right_active {
            self.tree = own.right_tree;
        } else if needed {
            self.own = Some(own);
        }
    }

    /// What the panes have, or the start of it: until then both panes have the one folder tree of the split tab.
    fn take_own(&mut self) -> Box<PaneTabs> {
        self.own.take().unwrap_or_else(|| Box::new(PaneTabs { right_tree: self.tree.clone(), ..Default::default() }))
    }

    fn own_mut(&mut self) -> &mut PaneTabs {
        let own = self.take_own();
        self.own.insert(own)
    }

    /// The folder tree of what is in front: with tabs of their own each pane's shown tab has its own.
    pub(super) fn front_tree(&mut self) -> &mut TabTree {
        match &mut self.own {
            Some(own) if self.right_active => &mut own.right_tree,
            _ => &mut self.tree,
        }
    }

    /// The folder trees of everything the tab holds.
    pub(super) fn trees_mut(&mut self) -> impl Iterator<Item = &mut TabTree> {
        let own = self.own.iter_mut().flat_map(|o| {
            let PaneTabs { behind, right_tree, .. } = &mut **o;
            std::iter::once(right_tree).chain(behind.iter_mut().flat_map(|b| &mut b.tabs).map(|t| &mut t.tree))
        });
        std::iter::once(&mut self.tree).chain(own)
    }

    /// The folder views behind the panes.
    pub(super) fn behind(&self) -> impl Iterator<Item = &Entity<FolderView>> {
        self.own.iter().flat_map(|o| &o.behind).flat_map(|b| &b.tabs).map(|t| &t.left)
    }

    /// The name the user gave to what is in front.
    pub(super) fn front_name(&self) -> Option<&str> {
        match &self.own {
            Some(own) if self.right_active => own.right_name.as_deref(),
            _ => self.name.as_deref(),
        }
    }
}

impl Workspace {
    /// Settings → `dual_pane_own_tabs`: the panes of the open tab have tabs of their own.
    pub(super) fn panes_have_tabs(&self, cx: &App) -> bool {
        cx.global::<Settings>().dual_pane_own_tabs && self.in_pane.is_none() && self.picker.is_none() && self.tabs.get(self.active).is_some_and(|t| t.right.is_some())
    }

    /// Whether the open tab is split, also while the tabs of one of its panes stand in the place of the window's.
    pub(super) fn open_tab_is_split(&self) -> bool {
        self.in_pane.is_some() || self.tabs.get(self.active).is_some_and(|t| t.right.is_some())
    }

    /// How many tabs there are, a pane's own ones included.
    pub(super) fn tabs_held(&self) -> usize {
        self.tabs.iter().map(|t| 1 + t.behind().count()).sum()
    }

    /// The panes' strips are rows of the panes instead of standing in the title bar: under the lists, with the panes one above the
    /// other, or with the window's tabs in the column.
    pub(super) fn pane_strips_in_rows(&self, cx: &App) -> bool {
        self.tabs_vertical || !cx.global::<Settings>().dual_pane_vertical || Self::pane_strips_at_foot(cx)
    }

    /// Settings → `dual_pane_tabs_bottom`: the panes' strips stand under their lists.
    pub(super) fn pane_strips_at_foot(cx: &App) -> bool {
        cx.global::<Settings>().dual_pane_tabs_bottom
    }

    /// Where the menu of a tab opens. Over the strip when that stands at the pane's foot: under the pointer it would cover the tabs
    /// and hang out of the window.
    pub(super) fn tab_menu_at(&self, items: &[crate::fluent_menu::Item], window: &Window, cx: &App) -> Point<Pixels> {
        let mouse = window.mouse_position();
        match self.in_pane {
            Some(right) if Self::pane_strips_at_foot(cx) => {
                let strip = self.pane_strips[usize::from(right)].area.get();
                point(mouse.x, strip.top() - px(crate::fluent_menu::height_of(items, window, cx) + 4.))
            }
            _ => mouse,
        }
    }

    /// The strip a shortcut works on: the one of the pane in use, or none for the window's.
    pub(super) fn strip_in_use(&self, cx: &App) -> Option<bool> {
        self.panes_have_tabs(cx).then(|| self.tabs[self.active].right_active)
    }

    /// The strip a tab for `loc` opens in.
    pub(super) fn strip_for(&self, loc: &Location, cx: &App) -> Option<bool> {
        self.strip_in_use(cx).filter(|_| !window_page(loc))
    }

    /// The strip being worked on or drawn is the one of the pane in use, or the window's.
    pub(super) fn strip_is_in_use(&self) -> bool {
        self.in_pane.is_none_or(|right| right == self.in_pane_front)
    }

    /// How many tabs a strip has, and which of them is shown.
    pub(super) fn strip_at(&self, pane: Option<bool>) -> (usize, usize) {
        let Some((right, tab)) = pane.filter(|_| self.in_pane.is_none()).zip(self.tabs.get(self.active)) else { return (self.tabs.len(), self.active) };
        tab.own.as_ref().map_or((1, 0), |o| {
            let b = &o.behind[usize::from(right)];
            (b.tabs.len() + 1, b.at.min(b.tabs.len()))
        })
    }

    /// The folder shown by tab `ix` of a strip.
    pub(super) fn strip_place(&self, pane: Option<bool>, ix: usize, cx: &App) -> Option<Location> {
        let view = match pane.filter(|_| self.in_pane.is_none()) {
            None => self.tabs.get(ix).map(|t| t.left.clone()),
            Some(right) => self.tabs.get(self.active).and_then(|t| t.pane_list(right).0.get(ix).map(|t| t.left.clone())),
        };
        view.map(|v| v.read(cx).location().clone())
    }

    /// "Next / Previous tab in recently used order" is on its way through the strip in use, its keys still held.
    pub(super) fn walks_recent_tabs(&self, cx: &App) -> bool {
        match self.strip_in_use(cx) {
            None => self.tabs.iter().any(|t| t.used.reached),
            Some(right) => self.tabs[self.active].own.as_ref().is_some_and(|o| {
                let behind = &o.behind[usize::from(right)];
                behind.reached || behind.tabs.iter().any(|t| t.used.reached)
            }),
        }
    }

    fn swap_strip(&mut self, right: bool) {
        let s = &mut self.pane_strips[usize::from(right)];
        std::mem::swap(&mut s.scroll, &mut self.tab_scroll);
        std::mem::swap(&mut s.scrolled_to, &mut self.tab_scrolled_to);
        std::mem::swap(&mut s.width, &mut self.tab_strip_w);
        std::mem::swap(&mut s.widths, &mut self.tab_widths);
        std::mem::swap(&mut s.wheel, &mut self.tab_wheel_acc);
        std::mem::swap(&mut s.list_open, &mut self.tab_dropdown_open);
    }

    /// Runs `f` with the tabs of a pane of tab `ix` in the place of the window's. Not for what is about the window itself: its session,
    /// its other tabs.
    pub(super) fn with_pane_tabs<R>(&mut self, ix: usize, right: bool, cx: &mut Context<Self>, f: impl FnOnce(&mut Self, &mut Context<Self>) -> R) -> R {
        let (list, at) = self.tabs[ix].pane_list(right);
        let was = list[at].left.entity_id();
        self.in_pane_front = self.tabs[ix].right_active;
        let window_tabs = std::mem::replace(&mut self.tabs, list);
        let window_at = std::mem::replace(&mut self.active, at);
        let outer = self.in_pane.replace(right);
        self.swap_strip(right);
        let done = f(self, cx);
        self.swap_strip(right);
        self.in_pane = outer;
        let list = std::mem::replace(&mut self.tabs, window_tabs);
        let at = std::mem::replace(&mut self.active, window_at);
        for t in &list {
            if !t.left.read(cx).dual {
                t.left.update(cx, |v, _| v.dual = true);
            }
        }
        self.tabs[ix].set_pane_list(right, list, at);
        let tab = &self.tabs[ix];
        let shown = if right { tab.right.as_ref() } else { Some(&tab.left) };
        if shown.is_some_and(|v| v.entity_id() != was) {
            // (a comparison of the two folders ends when one of them is not on the screen any more)
            for v in tab.views() {
                if v.read(cx).is_compared() {
                    v.update(cx, |v, _| v.compare = None);
                }
            }
        }
        self.pinned_first();
        done
    }

    /// Runs a command of the tab strip on the tabs of `pane`, which becomes the pane in use, or on the window's tabs for none. Does
    /// nothing when that pane is gone: a menu or a drag can outlive it.
    pub(super) fn in_strip(&mut self, pane: Option<bool>, window: &mut Window, cx: &mut Context<Self>, f: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>)) {
        let Some(right) = pane.filter(|_| self.in_pane.is_none()) else { return f(self, window, cx) };
        if !self.panes_have_tabs(cx) {
            return;
        }
        self.set_active_pane(right, cx);
        self.with_pane_tabs(self.active, right, cx, |ws, cx| f(ws, window, cx));
        match self.after_strip.take() {
            Some(AfterStrip::ClosePane) => self.close_active_pane(window, cx),
            Some(AfterStrip::ToggleDual) => self.toggle_dual_pane(window, cx),
            None => {}
        }
        cx.notify();
    }

    /// [`Self::in_strip`] for the strip a shortcut works on.
    pub(super) fn in_front_strip(&mut self, window: &mut Window, cx: &mut Context<Self>, f: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>)) {
        self.in_strip(self.strip_in_use(cx), window, cx, f)
    }

    /// Pinned tabs are the first ones of the window. The split tab is pinned or not as the folder its first pane shows.
    fn pinned_first(&mut self) {
        if self.tabs.iter().is_sorted_by_key(|t| !t.pinned) {
            return;
        }
        let front = self.tabs[self.active].left.entity_id();
        self.tabs.sort_by_key(|t| !t.pinned);
        self.active = self.tabs.iter().position(|t| t.left.entity_id() == front).unwrap_or(0);
    }

    /// Brings `view` to the front wherever it is: its window tab, its pane, and there its own tab.
    pub(super) fn show_view(&mut self, view: &Entity<FolderView>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.tabs.iter().position(|t| t.views().any(|v| v == view)) else { return };
        if ix != self.active {
            self.activate(ix, window, cx);
        }
        let tab = &self.tabs[ix];
        let there = [false, true].into_iter().filter(|right| !right || tab.right.is_some()).find_map(|right| {
            let i = tab.pane_list(right).0.iter().position(|t| t.left == *view)?;
            Some((right, i))
        });
        let Some((right, i)) = there else { return };
        self.in_strip(Some(right), window, cx, |ws, window, cx| ws.activate(i, window, cx));
    }

    /// The view of tab `ix` that shows `loc`, when its panes have more than they show. The one on the screen first.
    pub(super) fn view_showing(&self, ix: usize, loc: &Location, cx: &App) -> Option<Entity<FolderView>> {
        let tab = self.tabs.get(ix).filter(|t| t.own.is_some())?;
        std::iter::once(tab.view()).chain(tab.views()).find(|v| v.read(cx).location() == loc).cloned()
    }

    /// Every tab of the window for the tab search, a pane's own ones each by itself.
    pub(super) fn every_tab(&self) -> Vec<Entity<FolderView>> {
        let mut out = Vec::with_capacity(self.tabs.len());
        for t in &self.tabs {
            if t.own.is_none() {
                out.push(t.view().clone());
                continue;
            }
            for right in [false, true].into_iter().filter(|r| !r || t.right.is_some()) {
                out.extend(t.pane_list(right).0.into_iter().map(|t| t.left));
            }
        }
        out
    }

    /// Gives the tab whose first folder is `left` a name, wherever it is by now.
    pub(super) fn name_tab(&mut self, left: &Entity<FolderView>, name: Option<String>) {
        for t in &mut self.tabs {
            if t.left == *left {
                t.name = name;
                return;
            }
            if t.right.as_ref() == Some(left) {
                t.own_mut().right_name = name;
                return;
            }
            if let Some(t) = t.own.iter_mut().flat_map(|o| &mut o.behind).flat_map(|b| &mut b.tabs).find(|t| t.left == *left) {
                t.name = name;
                return;
            }
        }
    }

    /// A tab that closes goes to the closed ones, after what its panes had behind.
    pub(super) fn note_closed(&mut self, tab: &Tab, cx: &App) {
        self.closed.extend(tab.behind().map(|v| v.read(cx).location().clone()));
        self.closed.push(tab.view().read(cx).location().clone());
    }

    /// The view was split, or the setting came on: the window's tabs that have one pane become tabs of the first pane of tab `ix`, in
    /// their order, with their pins and names. Tabs that are split themselves stay the window's.
    pub(super) fn fold_into_pane(&mut self, ix: usize, cx: &mut Context<Self>) {
        if !cx.global::<Settings>().dual_pane_own_tabs || self.picker.is_some() || self.in_pane.is_some() || self.tabs.get(ix).is_none_or(|t| t.right.is_none()) {
            return;
        }
        let goes: Vec<bool> = self.tabs.iter().enumerate().map(|(i, t)| i != ix && t.right.is_none() && !window_page(t.left.read(cx).location())).collect();
        if !goes.contains(&true) {
            return;
        }
        let front = self.tabs[self.active].left.entity_id();
        let into = self.tabs[ix].left.entity_id();
        let (mut before, mut after, mut stay, mut came_from) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut stands_after = None;
        for (i, tab) in std::mem::take(&mut self.tabs).into_iter().enumerate() {
            let id = tab.left.entity_id();
            if goes[i] || i == ix {
                came_from.push((id, stands_after));
            } else {
                stands_after = Some(id);
            }
            if !goes[i] {
                stay.push(tab);
                continue;
            }
            tab.left.update(cx, |v, _| v.dual = true);
            if i < ix { before.push(tab) } else { after.push(tab) }
        }
        self.tabs = stay;
        let at = self.tabs.iter().position(|t| t.left.entity_id() == into).unwrap_or(0);
        let mut all: Vec<Tab> = before.into_iter().chain(self.tabs[at].pane_list(false).0).chain(after).collect();
        all.sort_by_key(|t| !t.pinned);
        let place = all.iter().position(|t| t.left.entity_id() == into).unwrap_or(0);
        self.tabs[at].set_pane_list(false, all, place);
        if let Some(own) = &mut self.tabs[at].own {
            own.came_from.retain(|(id, _)| !came_from.iter().any(|(new, _)| new == id));
            own.came_from.extend(came_from);
        }
        self.active = self.tabs.iter().position(|t| t.left.entity_id() == front).unwrap_or(at);
        self.forget_strip_places();
        cx.notify();
    }

    /// The tab shown by the pane that goes as tab `ix` is joined, when it is one to keep, and whether it is the one in use. With tabs of
    /// their own the shown folder is a tab like the others. Not a plain second view of the same folder: splitting and joining again
    /// would leave a tab more each time.
    pub(super) fn tab_to_keep(&self, ix: usize, right: bool, cx: &App) -> Option<(Tab, bool)> {
        if !self.panes_have_tabs(cx) {
            return None;
        }
        let shown = |right: bool| {
            let (mut list, at) = self.tabs[ix].pane_list(right);
            list.swap_remove(at)
        };
        let (goes, stays) = (shown(right), shown(!right));
        let own = goes.name.is_some() || goes.pinned || goes.left.read(cx).location() != stays.left.read(cx).location();
        own.then(|| (goes, self.tabs[ix].right_active == right))
    }

    /// The panes of tab `ix` have no tabs of their own any more (one of them closed, or the setting went off): what stood behind them
    /// becomes the window's tabs, so nothing that was open is lost. `left_closed`: the pane that stayed is the one that was the second.
    /// `kept`: see [`Self::tab_to_keep`].
    pub(super) fn unfold_panes(&mut self, ix: usize, left_closed: bool, kept: Option<(Tab, bool)>, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get_mut(ix).filter(|t| t.own.is_some() || kept.is_some()) else { return };
        let own = *t.take_own();
        let mut front = self.tabs[self.active].left.entity_id();
        let PaneTabs { behind: [mut first, mut second], right_name, right_pinned, right_back_to, right_tree, came_from } = own;
        if left_closed {
            let t = &mut self.tabs[ix];
            (t.name, t.pinned, t.back_to) = (right_name, right_pinned, right_back_to);
        }
        // (still split, with the setting gone off: the one tree it has now is the one on the screen)
        let t = &mut self.tabs[ix];
        if left_closed || t.right_active {
            t.tree = right_tree;
        }
        let stayed = self.tabs[ix].left.entity_id();
        let left_kept = left_closed && kept.is_some();
        if let Some((tab, in_use)) = kept {
            if in_use {
                front = tab.left.entity_id();
            }
            let side = if left_closed { &mut first } else { &mut second };
            side.tabs.insert(side.at.min(side.tabs.len()), tab);
        }
        let (first_ids, second_ids) = with_stayed((ids(&first.tabs), first.at), (ids(&second.tabs), second.at), stayed, left_kept);
        let mut stay = ids(&self.tabs);
        stay.remove(ix);
        let before = ix.checked_sub(1).map(|i| stay[i]);
        let order = unfolded_order(&stay, before, &first_ids, &second_ids, &came_from);
        for t in first.tabs.into_iter().chain(second.tabs) {
            t.left.update(cx, |v, _| v.leave_split());
            self.tabs.push(t);
        }
        self.tabs.sort_by_key(|t| (!t.pinned, order.iter().position(|id| *id == t.left.entity_id())));
        self.active = self.tabs.iter().position(|t| t.left.entity_id() == front).unwrap_or(0);
        self.forget_strip_places();
        cx.notify();
    }

    /// The setting may have changed: on, the split tab used last takes the window's other tabs in; off, every pane gives its tabs back.
    pub(super) fn follow_own_tabs(&mut self, cx: &mut Context<Self>) {
        let on = cx.global::<Settings>().dual_pane_own_tabs;
        if std::mem::replace(&mut self.own_tabs_on, on) == on {
            return;
        }
        if on {
            let order = recent_order(&self.tab_uses());
            let split = std::iter::once(self.active).chain(order).find(|i| self.tabs.get(*i).is_some_and(|t| t.right.is_some()));
            if let Some(ix) = split {
                self.fold_into_pane(ix, cx);
            }
        } else {
            self.give_tabs_back(cx);
        }
    }

    pub(super) fn give_tabs_back(&mut self, cx: &mut Context<Self>) {
        while let Some(ix) = self.tabs.iter().position(|t| t.own.is_some()) {
            self.unfold_panes(ix, false, None, cx);
        }
    }

    /// Other tabs stand in the strips: each scrolls to its shown one anew.
    pub(super) fn forget_strip_places(&mut self) {
        self.tab_scrolled_to = None;
        for s in &mut self.pane_strips {
            s.scrolled_to = None;
        }
    }

    pub(super) fn close_tab_lists(&mut self) {
        self.tab_dropdown_open = false;
        for s in &mut self.pane_strips {
            s.list_open = false;
        }
    }

    /// What the panes have behind, for the session.
    pub(super) fn pane_tabs_now(&self, cx: &App) -> Vec<SessionPaneTabs> {
        let ages = cx.global::<Settings>().close_unused_tabs_hours != 0;
        let mut out = Vec::new();
        for (i, own) in self.tabs.iter().enumerate().filter_map(|(i, t)| Some((i, t.own.as_ref()?))) {
            for (second, b) in [false, true].into_iter().zip(&own.behind) {
                let tabs: Vec<_> = b.tabs.iter().map(|t| (t.left.read(cx).location().clone(), t.pinned, t.name.clone(), t.last_front)).collect();
                let mut rec = record(i, second, b.at, &tabs, ages);
                if second {
                    (rec.pinned, rec.name) = (own.right_pinned, own.right_name.clone().unwrap_or_default());
                }
                if !rec.places.is_empty() || rec.pinned || !rec.name.is_empty() {
                    out.push(rec);
                }
            }
        }
        out
    }

    /// Opens the tabs behind the panes again. `start`: where the session's first tab stands. A record of a tab or a pane that is not
    /// there is left out.
    pub(super) fn restore_pane_tabs(&mut self, start: usize, records: &[SessionPaneTabs], window: &mut Window, cx: &mut Context<Self>) {
        for rec in records {
            let ix = start.saturating_add(rec.tab);
            let side = usize::from(rec.second);
            if self.picker.is_some() || self.tabs.get(ix).is_none_or(|t| t.right.is_none() || t.own.as_ref().is_some_and(|o| !o.behind[side].tabs.is_empty())) {
                continue;
            }
            let marks = marks_to_restore(&rec.marks, rec.places.len());
            let mut tabs = Vec::with_capacity(rec.places.len());
            for (i, (place, (pinned, name))) in rec.places.iter().zip(marks).enumerate() {
                let view = self.new_view(session_place(place), window, cx);
                view.update(cx, |v, _| v.dual = true);
                let mut tab = Tab::new(view);
                (tab.pinned, tab.name) = (pinned, name);
                if rec.used.len() == rec.places.len() {
                    tab.last_front = rec.used[i];
                }
                tabs.push(tab);
            }
            let own = self.tabs[ix].own_mut();
            own.behind[side] = Behind { at: rec.at.min(tabs.len()), tabs, reached: false };
            if rec.second {
                own.right_pinned = rec.pinned;
                own.right_name = Some(rec.name.trim().to_string()).filter(|n| !n.is_empty());
            }
        }
    }

    /// The strips of the two panes in the title bar, each over its own pane, in place of the window's strip. `label_w`: what the
    /// session's name takes at the start of the bar.
    pub(super) fn render_pane_strips(&mut self, bar_w: f32, label_w: Option<f32>, control_margin: f32, p: &Palette, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let button = self.render_window_tabs_button(control_margin, p, cx);
        let button_w = if button.is_some() { WINDOW_TABS_W } else { 0. };
        // from the start of the first strip to the end of the second
        let room = titlebar_tabs_width(bar_w, label_w, control_margin) + TITLEBAR_NEW_TAB_SIZE + control_margin - button_w;
        let lead = f32::from(rf_ui::tokens::caption::START) + TITLEBAR_LEAD + label_w.map_or(0., |w| w + control_margin) + button_w;
        let second = self.second_pane_at.get();
        let first = if second > 0. { second - self.tall_side_w - lead } else { room / 2. };
        // (a pane may end under the window's buttons or begin before the first strip does: both strips keep room for one tab)
        let least = TAB_MIN_W + TITLEBAR_NEW_TAB_SIZE + 2. * control_margin + STRIP_GAP;
        let first = first.min(room - least).max(least.min(room / 2.));
        let strips = [(false, first), (true, room - first)].map(|(right, w)| self.render_pane_strip(right, w, control_margin, p, window, cx).h_full().w(px(w)).into_any_element());
        button.into_iter().chain(strips).collect()
    }

    /// The strip of one pane, `w` wide: its tabs and its "+".
    fn render_pane_strip(&mut self, right: bool, w: f32, control_margin: f32, p: &Palette, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let tabs_w = (w - TITLEBAR_NEW_TAB_SIZE - control_margin - STRIP_GAP).max(0.);
        let (tabs, plus) = self.with_pane_tabs(self.active, right, cx, |ws, cx| ws.render_top_tab_strip(p, tabs_w, control_margin, window, cx));
        let area = self.pane_strips[usize::from(right)].area.clone();
        h_flex()
            // (the two strips number their tabs alike: this tells their elements apart)
            .id(("pane-tabs", usize::from(right)))
            .flex_none()
            .relative()
            .min_w_0()
            .items_end()
            .overflow_hidden()
            .child(canvas(move |b, _, _| area.set(b), |_, _, _, _| ()).absolute().size_full())
            .child(tabs)
            .child(plus)
            // a middle click on the empty part (or "+") opens the tab in this pane, as it does for the window on the window's strip
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    if cx.global::<Settings>().middle_click_opens_tab {
                        cx.stop_propagation();
                        this.in_strip(Some(right), window, cx, |ws, window, cx| ws.open_new_tab(window, cx));
                    }
                }),
            )
            // a tab let go of after the last one goes to the end, as in the window's strip
            .on_drop(cx.listener(move |this, d: &TabDrag, window, cx| {
                hide_tab_drag_popup(cx);
                if d.pane == Some(right) {
                    let from = d.ix;
                    this.in_strip(d.pane, window, cx, |ws, window, cx| ws.move_tab(from, ws.tabs.len() - 1, window, cx));
                }
            }))
    }

    /// The strip of one pane as a row over that pane, or under its list.
    pub(super) fn render_pane_tab_row(&mut self, right: bool, p: &Palette, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let control_margin = f32::from(rems(0.25).to_pixels(window.rem_size()));
        let known = f32::from(self.pane_strips[usize::from(right)].area.get().size.width);
        let w = if known > 0. { known } else { self.viewport_w / 2. };
        div()
            .flex_none()
            .w_full()
            .relative()
            .bg(p.titlebar_bg)
            .map(|d| {
                if Self::pane_strips_at_foot(cx) {
                    // (4 px over and under the 28 px tabs, which keep 2 px under themselves, and the line)
                    d.h(px(37.)).pb(px(2.)).border_t_1()
                } else {
                    d.h(theme::titlebar_h()).border_b_1()
                }
            })
            .border_color(p.divider)
            .child(
                canvas(
                    move |b, window, _| {
                        if (f32::from(b.size.width) - w).abs() > 1. {
                            window.refresh();
                        }
                    },
                    |_, _, _, _| (),
                )
                .absolute()
                .size_full(),
            )
            .child(self.render_pane_strip(right, w, control_margin, p, window, cx).size_full())
            .into_any_element()
    }

    /// Notes where the second pane begins, counted from the side the window is read from, so that its strip begins there too.
    pub(super) fn second_pane_probe(&self) -> impl IntoElement + use<> {
        let at = self.second_pane_at.clone();
        canvas(
            move |b, window, _| {
                let x = if gpui::layout_rtl() { f32::from(window.viewport_size().width - b.right()) } else { f32::from(b.left()) };
                if (at.get() - x).abs() > 0.5 {
                    at.set(x);
                    window.refresh();
                }
            },
            |_, _, _, _| (),
        )
        .absolute()
        .size_full()
    }

    /// The pane whose strip the title bar has at `x`, the empty part after its tabs included. None while the strips are not in the bar.
    pub(super) fn pane_under_title_bar(&self, x: Pixels, window: &Window, cx: &App) -> Option<bool> {
        let second = self.second_pane_at.get();
        let x = if gpui::layout_rtl() { window.viewport_size().width - x } else { x };
        (self.panes_have_tabs(cx) && !self.pane_strips_in_rows(cx) && second > 0.).then(|| f32::from(x) >= second)
    }

    /// The window's own tabs while the panes have theirs: how many there are, and a click lists them. Not there for one.
    pub(super) fn render_window_tabs_button(&mut self, control_margin: f32, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.tabs.len() < 2 || self.tabs_vertical {
            self.tab_dropdown_open = false;
            return None;
        }
        let popups_open = self.popups_open(cx);
        Some(
            h_flex()
                .id("window-tabs")
                .role(Role::Button)
                .aria_label(t!("Pencerenin sekmeleri"))
                .flex_none()
                .w(px(WINDOW_TABS_W - control_margin))
                .h(px(28.))
                .mb(px(2.))
                .ml(px(control_margin))
                .gap_1()
                .items_center()
                .justify_center()
                .rounded(theme::RADIUS_SM)
                .text_sm()
                .text_color(p.text_secondary)
                .when(self.tab_dropdown_open, |d| d.bg(p.hover))
                .hover(|s| s.bg(p.hover))
                .when(!popups_open, |d| d.tooltip(|_, cx| rf_ui::tooltip::label(t!("Pencerenin sekmeleri"), cx)))
                .child(self.tabs.len().to_string())
                .child(Icon::new(L::ChevronDown).size(icon::XS))
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    let open = !this.tab_dropdown_open;
                    this.close_tab_lists();
                    this.tab_dropdown_open = open;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    /// The lists of tabs that are open: the window's, or a strip's that is too narrow for its tabs.
    pub(super) fn render_tab_lists(&mut self, p: &Palette, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out: Vec<AnyElement> = self.render_tab_dropdown(None, None, p, cx).into_iter().collect();
        if self.panes_have_tabs(cx) {
            for right in [false, true] {
                let strip = &self.pane_strips[usize::from(right)];
                if strip.list_open {
                    let area = strip.area.get();
                    let over_from = Self::pane_strips_at_foot(cx).then(|| window.viewport_size().height - area.top());
                    out.extend(self.with_pane_tabs(self.active, right, cx, |ws, cx| ws.render_tab_dropdown(Some(area), over_from, p, cx)));
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::{record, same_order, unfolded_order};
    use crate::settings::{NamedSession, SessionPaneTabs, Settings};
    use rf_core::Location;

    /// The window's tabs `tabs` go into the first pane of tab `split`, but for the ones in `stay`, as `fold_into_pane` does it.
    fn folded(tabs: &[u8], split: u8, stay: &[u8]) -> (Vec<u8>, Vec<(u8, Option<u8>)>) {
        let mut last = None;
        let (mut list, mut came) = (Vec::new(), Vec::new());
        for t in tabs {
            if *t != split && stay.contains(t) {
                last = Some(*t);
            } else {
                list.push(*t);
                came.push((*t, last));
            }
        }
        (list, came)
    }

    #[test]
    fn split_and_joined_again_the_tabs_stand_as_they_did() {
        for (tabs, split, stay) in [
            (vec![1, 2, 3, 4], 2, vec![]),
            (vec![1, 2, 3, 4], 1, vec![]),
            (vec![1, 2, 3, 4], 4, vec![]),
            // tabs that are split themselves, or Settings, stay the window's and keep their places between the others
            (vec![1, 2, 9, 3, 4], 2, vec![9]),
            (vec![9, 1, 2, 3, 8, 4], 4, vec![9, 8]),
            (vec![1, 9, 2, 8], 2, vec![9, 8]),
        ] {
            let (list, came) = folded(&tabs, split, &stay);
            let before = tabs[..tabs.iter().position(|t| *t == split).unwrap()].iter().rev().find(|t| stay.contains(t)).copied();
            assert_eq!(unfolded_order(&stay, before, &list, &[], &came), tabs);
        }
    }

    #[test]
    fn a_tab_opened_or_closed_meanwhile_leaves_the_others_in_their_order() {
        let (list, came) = folded(&[1, 9, 2, 3], 2, &[9]);
        assert_eq!(list, [1, 2, 3]);
        // 7 was opened after 2, and 1 was closed
        assert_eq!(unfolded_order(&[9], Some(9), &[2, 7, 3], &[], &came), [9, 2, 7, 3]);
        // the tab they stood after is closed: they go where the split one stands
        assert_eq!(unfolded_order(&[8], Some(8), &[2, 7, 3], &[], &came), [8, 2, 7, 3]);
        // the second pane's tabs follow the first one's
        assert_eq!(unfolded_order(&[9], Some(9), &[2, 3], &[5, 6], &came), [9, 2, 3, 5, 6]);
        // no tab of the window was taken in: all of them stand where the split one does
        assert_eq!(unfolded_order(&[8, 9], Some(8), &[1, 2], &[5], &[]), [8, 1, 2, 5, 9]);
        assert_eq!(unfolded_order(&[8, 9], None, &[1, 2], &[5], &[]), [1, 2, 5, 8, 9]);
    }

    #[test]
    fn only_moving_a_tab_changes_the_order() {
        assert!(same_order(&[1, 2, 3], &[1, 3]));
        assert!(same_order(&[1, 2, 3], &[1, 7, 2, 3]));
        assert!(!same_order(&[1, 2, 3], &[2, 1, 3]));
    }

    #[test]
    fn the_session_keeps_the_panes_tabs_there_and_back() {
        let tabs = [(Location::Path("C:\\a".into()), true, None, 5), (Location::Home, false, Some("Mine".to_string()), 6)];
        let rec = record(2, true, 1, &tabs, false);
        assert_eq!((rec.tab, rec.second, rec.at), (2, true, 1));
        assert_eq!(rec.places, ["C:\\a", ""]);
        assert!(rec.used.is_empty());
        assert_eq!(record(2, true, 1, &tabs, true).used, [5, 6]);
        assert_eq!(super::marks_to_restore(&rec.marks, 2), [(true, None), (false, Some("Mine".to_string()))]);
        let s = Settings {
            session_pane_tabs: vec![rec.clone()],
            saved_sessions: vec![NamedSession { name: "x".into(), pane_tabs: vec![rec.clone()], ..Default::default() }],
            ..Default::default()
        };
        let back = Settings::parse_lenient(&toml::to_string_pretty(&s).unwrap()).unwrap();
        assert_eq!(back.session_pane_tabs, [rec.clone()]);
        assert_eq!(back.saved_sessions[0].pane_tabs, [rec]);
    }

    /// #5550: in half a window the button's unseen room cut "Contracts" to "C…". The window's strip is as it was.
    #[test]
    fn a_narrow_tab_of_a_pane_gives_the_terminal_buttons_room_to_its_name() {
        assert!(!super::terminal_fits(true, 124.));
        assert!(super::terminal_fits(true, 160.));
        assert!(super::terminal_fits(false, 60.));
    }

    /// The folder the closing pane showed is one of its tabs: joining the panes lost it.
    #[test]
    fn joining_the_panes_keeps_every_tab_whichever_pane_goes() {
        // left: 1 [2] 3, right: [4] 5; the right pane goes, its 4 is behind now with the 5
        let (first, second) = super::with_stayed((vec![1, 3], 1), (vec![4, 5], 0), 2, false);
        assert_eq!(super::unfolded_order(&[], None, &first, &second, &[]), [1, 2, 3, 4, 5]);
        // the left pane goes: its 2 is kept, and 4 stays where it was among the right one's
        let (first, second) = super::with_stayed((vec![1, 2, 3], 1), (vec![5], 0), 4, true);
        assert_eq!(super::unfolded_order(&[], None, &first, &second, &[]), [1, 2, 3, 4, 5]);
    }

    #[test]
    fn a_file_from_before_has_no_tabs_behind_and_a_window_without_them_writes_none() {
        let old: Settings = toml::from_str("session_tabs = [\"C:\\\\\"]\n[[saved_sessions]]\nname = \"x\"\ntabs = [\"C:\\\\\"]").unwrap();
        assert!(old.session_pane_tabs.is_empty() && old.saved_sessions[0].pane_tabs.is_empty());
        assert!(!old.dual_pane_own_tabs);
        let written = toml::to_string_pretty(&old).unwrap();
        assert!(!["session_pane_tabs", "saved_sessions.pane_tabs", "\npane_tabs"].iter().any(|k| written.contains(k)));
        let part: Settings = toml::from_str("[[session_pane_tabs]]\ntab = 1").unwrap();
        assert_eq!(part.session_pane_tabs, [SessionPaneTabs { tab: 1, ..Default::default() }]);
    }
}
