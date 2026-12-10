// Placeholder: SelectionModel is implemented in the GREEN step.
// This RED step adds only the failing specification test below.

/// Stable identity of one row inside one data source (ADR 0004).
///
/// Why a dedicated type and not a bare `u64`: a row is later looked up by
/// the list, by the icon cache, and by the watcher, and a bare integer
/// would let a caller pass an id from a different source and get back an
/// unrelated row with no error. The counter starts at 1; `0` is reserved
/// and never assigned (`EntryId::NONE`), so `Default` (0) is visibly
/// invalid and never collides with a real id.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EntryId(pub u64);

impl EntryId {
    /// The invalid value. Never assigned to a real row.
    pub const NONE: Self = Self(0);
    pub fn new(v: u64) -> Self {
        Self(v)
    }
    /// Whether this id names a real row. `EntryId(0)` is invalid.
    pub fn is_valid(self) -> bool {
        self.0 != 0
    }
    /// Inverse of [`Self::is_valid`], kept for call-site readability.
    pub fn is_none(&self) -> bool {
        self.0 == 0
    }
}

impl From<u64> for EntryId {
    fn from(v: u64) -> Self {
        Self::new(v)
    }
}

/// How a mouse press modifies the selection (upstream `on_row_mouse_down`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    Plain,
    Ctrl,
    Shift,
    CtrlShift,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_between_replaces_selection_and_leaves_cursor_on_to() {
        let visible = [10, 11, 12, 13, 14].map(EntryId::new);
        let mut model = SelectionModel::new();
        model.select_only(0, &visible);
        model.select_between(&visible, 1, 4);
        assert_eq!(model.selected(), &[EntryId::new(11), EntryId::new(12), EntryId::new(13), EntryId::new(14)]);
        assert_eq!(model.cursor(), Some(4));
    }

    #[test]
    fn add_between_adds_range_on_top_of_existing_selection() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12), EntryId::new(13), EntryId::new(14)];
        let mut model = SelectionModel::new();
        model.select_only(3, &visible);
        model.add_between(&visible, 0, 1);
        assert_eq!(model.selected(), &[EntryId::new(10), EntryId::new(11), EntryId::new(13)]);
        assert_eq!(model.cursor(), Some(1));
    }

    #[test]
    fn new_model_has_no_anchor_cursor_or_focus_walk() {
        let model = SelectionModel::new();
        assert!(model.selected().is_empty());
        assert_eq!(model.cursor(), None);
        assert_eq!(model.anchor(), None);
        assert!(!model.focus_walk());
    }

    #[test]
    fn select_only_sets_cursor_and_anchor_and_ends_the_walk() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12)];
        let mut model = SelectionModel::new();
        model.move_focus(&visible, 0);
        model.select_only(2, &visible);
        assert_eq!(model.selected(), &[EntryId::new(12)]);
        assert_eq!(model.cursor(), Some(2));
        assert_eq!(model.anchor(), Some(2));
        assert!(!model.focus_walk());
    }

    #[test]
    fn move_focus_moves_the_cursor_off_the_selection_without_touching_it() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12)];
        let mut model = SelectionModel::new();
        model.select_only(0, &visible);
        model.move_focus(&visible, 2);
        assert_eq!(model.selected(), &[EntryId::new(10)]);
        assert_eq!(model.cursor(), Some(2));
        assert!(model.focus_walk());
        // The anchor is left where it was: a focus walk alone is not a
        // selection change.
        assert_eq!(model.anchor(), Some(0));
    }

    #[test]
    fn cursor_entry_follows_the_walked_cursor_even_when_unselected() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12)];
        let mut model = SelectionModel::new();
        model.select_only(0, &visible);
        model.move_focus(&visible, 2);
        assert_eq!(model.cursor_entry(&visible), Some(EntryId::new(12)));
    }

    #[test]
    fn cursor_entry_is_none_with_several_selected_and_no_walk() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12)];
        let mut model = SelectionModel::new();
        model.select_all(&visible);
        assert_eq!(model.cursor_entry(&visible), None);
    }

    #[test]
    fn cursor_entry_returns_the_single_selected_when_the_cursor_is_gone() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12)];
        let mut model = SelectionModel::new();
        model.select_all(&visible);
        model.retain_visible(&[EntryId::new(11)]);
        assert_eq!(model.cursor_entry(&[EntryId::new(11)]), Some(EntryId::new(11)));
    }

    #[test]
    fn toggle_takes_the_cursor_item_out_and_puts_it_back() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12)];
        let mut model = SelectionModel::new();
        model.select_only(1, &visible);
        model.toggle(&visible);
        assert!(model.selected().is_empty());
        model.toggle(&visible);
        assert_eq!(model.selected(), &[EntryId::new(11)]);
    }

    #[test]
    fn toggle_keeps_the_walk_and_the_other_items() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12)];
        let mut model = SelectionModel::new();
        model.select_only(0, &visible);
        model.move_focus(&visible, 2);
        model.toggle(&visible);
        assert_eq!(model.selected(), &[EntryId::new(10), EntryId::new(12)]);
        assert!(model.focus_walk());
        assert_eq!(model.cursor(), Some(2));
    }

    #[test]
    fn invert_selects_the_unselected_visible_items() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12), EntryId::new(13)];
        let mut model = SelectionModel::new();
        model.select_only(0, &visible);
        model.move_focus(&visible, 2); // a walk: invert ends it
        model.invert(&visible);
        assert_eq!(model.selected(), &[EntryId::new(11), EntryId::new(12), EntryId::new(13)]);
        assert!(!model.focus_walk());
        assert_eq!(model.cursor(), Some(2)); // the cursor stays where it was
    }

    #[test]
    fn select_all_selects_everything_visible_and_clears_the_walk() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12)];
        let mut model = SelectionModel::new();
        model.select_only(0, &visible);
        model.move_focus(&visible, 1);
        model.select_all(&visible);
        assert_eq!(model.selected(), &[EntryId::new(10), EntryId::new(11), EntryId::new(12)]);
        assert!(!model.focus_walk());
    }

    #[test]
    fn clear_empties_the_selection_but_keeps_cursor_and_anchor() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12)];
        let mut model = SelectionModel::new();
        model.select_only(2, &visible);
        model.clear();
        assert!(model.selected().is_empty());
        assert_eq!(model.cursor(), Some(2));
        assert_eq!(model.anchor(), Some(2));
        assert!(!model.focus_walk());
    }

    #[test]
    fn extend_anchor_falls_back_to_the_edge_with_nothing_focused() {
        let model = SelectionModel::new();
        assert_eq!(model.extend_anchor(1, 4), 0);
        assert_eq!(model.extend_anchor(-1, 4), 4);
    }

    #[test]
    fn extend_anchor_prefers_the_anchor_over_the_cursor() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12), EntryId::new(13)];
        let mut model = SelectionModel::new();
        model.select_only(1, &visible); // anchor 1, cursor 1
        model.move_focus(&visible, 3); // cursor 3, anchor still 1
        assert_eq!(model.extend_anchor(1, 4), 1);
        assert_eq!(model.extend_anchor(-1, 4), 1);
    }

    #[test]
    fn extend_anchor_uses_the_cursor_when_there_is_no_anchor() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12)];
        let mut model = SelectionModel::new();
        model.move_focus(&visible, 2); // cursor 2, no anchor
        assert_eq!(model.extend_anchor(1, 4), 2);
    }

    #[test]
    fn retain_visible_drops_items_that_are_not_shown_anymore() {
        let before = [EntryId::new(10), EntryId::new(11), EntryId::new(12), EntryId::new(13)];
        let mut model = SelectionModel::new();
        model.select_only(0, &before);
        model.add_between(&before, 3, 3);
        model.retain_visible(&[EntryId::new(10), EntryId::new(11), EntryId::new(12)]);
        assert_eq!(model.selected(), &[EntryId::new(10)]);
    }

    #[test]
    fn retain_visible_clears_a_cursor_past_the_new_list() {
        let before = [EntryId::new(10), EntryId::new(11), EntryId::new(12), EntryId::new(13)];
        let mut model = SelectionModel::new();
        model.select_only(3, &before);
        model.move_focus(&before, 3);
        model.retain_visible(&[EntryId::new(10), EntryId::new(11)]);
        assert_eq!(model.cursor(), None);
        assert!(!model.focus_walk());
    }

    #[test]
    fn retain_visible_keeps_a_cursor_still_in_the_list() {
        let before = [EntryId::new(10), EntryId::new(11), EntryId::new(12)];
        let mut model = SelectionModel::new();
        model.select_only(1, &before);
        model.retain_visible(&[EntryId::new(10), EntryId::new(11), EntryId::new(12)]);
        assert_eq!(model.cursor(), Some(1));
    }

    #[test]
    fn press_plain_on_an_unselected_item_selects_it_alone() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12)];
        let mut model = SelectionModel::new();
        model.select_only(0, &visible);
        model.press(&visible, 2, Press::Plain);
        assert_eq!(model.selected(), &[EntryId::new(12)]);
        assert_eq!(model.cursor(), Some(2));
        assert_eq!(model.anchor(), Some(2));
        model.release(&visible, 2);
        assert_eq!(model.selected(), &[EntryId::new(12)]);
    }

    #[test]
    fn press_plain_inside_a_multi_selection_keeps_it_until_the_release() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12)];
        let mut model = SelectionModel::new();
        model.select_only(0, &visible);
        model.add_between(&visible, 1, 2);
        assert_eq!(model.selected(), &[EntryId::new(10), EntryId::new(11), EntryId::new(12)]);
        model.press(&visible, 2, Press::Plain);
        assert_eq!(model.selected(), &[EntryId::new(10), EntryId::new(11), EntryId::new(12)]);
        assert_eq!(model.cursor(), Some(2));
        model.release(&visible, 2);
        assert_eq!(model.selected(), &[EntryId::new(12)]);
    }

    #[test]
    fn press_plain_inside_a_single_selection_stays_selected_on_release() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12)];
        let mut model = SelectionModel::new();
        model.select_only(1, &visible);
        model.press(&visible, 1, Press::Plain);
        assert_eq!(model.selected(), &[EntryId::new(11)]);
        model.release(&visible, 1);
        assert_eq!(model.selected(), &[EntryId::new(11)]);
    }

    #[test]
    fn press_ctrl_on_a_selected_item_takes_it_out_on_release_not_before() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12)];
        let mut model = SelectionModel::new();
        model.select_only(0, &visible);
        model.add_between(&visible, 1, 2);
        model.press(&visible, 1, Press::Ctrl);
        // Still selected while the press may become a drag of it.
        assert_eq!(model.selected(), &[EntryId::new(10), EntryId::new(11), EntryId::new(12)]);
        assert_eq!(model.cursor(), Some(1));
        assert_eq!(model.anchor(), Some(1));
        model.release(&visible, 1);
        assert_eq!(model.selected(), &[EntryId::new(10), EntryId::new(12)]);
    }

    #[test]
    fn press_ctrl_on_an_unselected_item_selects_it_at_once() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12), EntryId::new(13)];
        let mut model = SelectionModel::new();
        model.select_only(0, &visible);
        model.press(&visible, 3, Press::Ctrl);
        assert_eq!(model.selected(), &[EntryId::new(10), EntryId::new(13)]);
        assert_eq!(model.anchor(), Some(3));
        model.release(&visible, 3);
        assert_eq!(model.selected(), &[EntryId::new(10), EntryId::new(13)]);
    }

    #[test]
    fn release_for_a_different_item_ignores_the_pending_deselect() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12)];
        let mut model = SelectionModel::new();
        model.select_only(0, &visible);
        model.add_between(&visible, 1, 2);
        model.press(&visible, 1, Press::Ctrl);
        model.release(&visible, 2);
        assert_eq!(model.selected(), &[EntryId::new(10), EntryId::new(11), EntryId::new(12)]);
    }

    #[test]
    fn press_shift_selects_from_the_anchor_and_keeps_it() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12), EntryId::new(13), EntryId::new(14)];
        let mut model = SelectionModel::new();
        model.select_only(1, &visible);
        model.press(&visible, 4, Press::Shift);
        assert_eq!(model.selected(), &[EntryId::new(11), EntryId::new(12), EntryId::new(13), EntryId::new(14)]);
        assert_eq!(model.anchor(), Some(1));
        assert_eq!(model.cursor(), Some(4));
        model.release(&visible, 4);
        assert_eq!(model.selected(), &[EntryId::new(11), EntryId::new(12), EntryId::new(13), EntryId::new(14)]);
    }

    #[test]
    fn press_shift_without_an_anchor_starts_the_range_at_the_press() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12)];
        let mut model = SelectionModel::new();
        model.press(&visible, 1, Press::Shift);
        assert_eq!(model.selected(), &[EntryId::new(11)]);
        assert_eq!(model.anchor(), Some(1));
    }

    #[test]
    fn press_ctrl_shift_adds_the_range_to_the_selection() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12), EntryId::new(13), EntryId::new(14)];
        let mut model = SelectionModel::new();
        model.select_only(4, &visible); // anchor 4, selected {14}
        model.add_between(&visible, 0, 0); // selected {10, 14}; anchor still 4
        model.press(&visible, 3, Press::CtrlShift);
        assert_eq!(model.selected(), &[EntryId::new(10), EntryId::new(13), EntryId::new(14)]);
        assert_eq!(model.anchor(), Some(4));
        assert_eq!(model.cursor(), Some(3));
    }

    #[test]
    fn a_press_ends_the_focus_walk() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12)];
        let mut model = SelectionModel::new();
        model.select_only(0, &visible);
        model.move_focus(&visible, 2);
        assert!(model.focus_walk());
        model.press(&visible, 1, Press::Plain);
        assert!(!model.focus_walk());
    }

    #[test]
    fn release_without_a_press_is_a_noop() {
        let visible = [EntryId::new(10), EntryId::new(11), EntryId::new(12)];
        let mut model = SelectionModel::new();
        model.select_only(1, &visible);
        model.release(&visible, 1);
        assert_eq!(model.selected(), &[EntryId::new(11)]);
    }

    #[test]
    fn same_kind_is_the_lowercased_extension_and_folders_are_one_kind() {
        assert_eq!(same_kind("a.JPG", false), same_kind("b.jpg", false));
        assert_ne!(same_kind("a.jpg", false), same_kind("a.jpeg", false));
        assert_eq!(same_kind("Makefile", false), Some(String::new()));
        assert_eq!(same_kind("photos.2024", true), None, "a folder's dot is no extension");
        assert_eq!(same_kind("archive.tar.gz", false), Some("gz".into()));
    }

    fn info(name: &str, is_dir: bool) -> EntryInfo {
        EntryInfo { name: name.to_string(), is_dir }
    }

    #[test]
    fn select_same_kind_selects_everything_of_the_selected_extension() {
        let visible = [EntryId::new(0), EntryId::new(1), EntryId::new(2), EntryId::new(3), EntryId::new(4)];
        let infos = [info("a.jpg", false), info("b.JPG", false), info("c.png", false), info("d.jpg", false), info("e", false)];
        let mut model = SelectionModel::new();
        model.select_only(0, &visible);
        model.select_same_kind(&visible, &infos);
        assert_eq!(model.selected(), &[EntryId::new(0), EntryId::new(1), EntryId::new(3)]);
        assert!(!model.focus_walk());
    }

    #[test]
    fn select_same_kind_with_a_folder_selected_selects_the_folders() {
        let visible = [EntryId::new(0), EntryId::new(1), EntryId::new(2), EntryId::new(3)];
        let infos = [info("docs", true), info("a.jpg", false), info("pics", true), info("pics.txt", false)];
        let mut model = SelectionModel::new();
        model.select_only(0, &visible);
        model.select_same_kind(&visible, &infos);
        assert_eq!(model.selected(), &[EntryId::new(0), EntryId::new(2)]);
    }

    #[test]
    fn select_same_kind_with_several_kinds_selects_the_union() {
        let visible = [EntryId::new(0), EntryId::new(1), EntryId::new(2), EntryId::new(3), EntryId::new(4)];
        let infos = [info("a.txt", false), info("b.jpg", false), info("c.TXT", false), info("d.JPG", false), info("e.png", false)];
        let mut model = SelectionModel::new();
        model.select_only(0, &visible);
        model.add_between(&visible, 1, 1);
        model.select_same_kind(&visible, &infos);
        assert_eq!(model.selected(), &[EntryId::new(0), EntryId::new(1), EntryId::new(2), EntryId::new(3)]);
    }

    #[test]
    fn select_same_kind_with_nothing_selected_does_nothing() {
        let visible = [EntryId::new(0), EntryId::new(1), EntryId::new(2)];
        let infos = [info("a.jpg", false), info("b.jpg", false), info("c.jpg", false)];
        let mut model = SelectionModel::new();
        model.select_same_kind(&visible, &infos);
        assert!(model.selected().is_empty());
    }

    #[test]
    fn select_same_kind_ends_the_focus_walk() {
        let visible = [EntryId::new(0), EntryId::new(1), EntryId::new(2)];
        let infos = [info("a.jpg", false), info("b.jpg", false), info("c.png", false)];
        let mut model = SelectionModel::new();
        model.select_only(0, &visible);
        model.move_focus(&visible, 2);
        model.select_same_kind(&visible, &infos);
        assert!(!model.focus_walk());
        assert_eq!(model.selected(), &[EntryId::new(0), EntryId::new(1)]);
    }
}

use std::collections::HashSet;

pub struct SelectionModel {
    selected: HashSet<EntryId>,
    cursor: Option<usize>,
    anchor: Option<usize>,
    /// The cursor moved with Ctrl+arrows and the selection has not changed
    /// since: the cursor may rest on an unselected item (upstream: the
    /// outline alone, `focus_walk`).
    focus_walk: bool,
    /// What the release of the current press does when it does not become a
    /// drag (upstream `Release`): the entry to take out, `None` for nothing.
    pending_deselect: Option<EntryId>,
    /// A plain press inside a selection of several: the release collapses
    /// it to the pressed item (upstream `Release::SelectOnly`).
    pending_select_only: bool,
}

impl SelectionModel {
    pub fn new() -> Self {
        Self { selected: HashSet::new(), cursor: None, anchor: None, focus_walk: false, pending_deselect: None, pending_select_only: false }
    }

    pub fn selected(&self) -> Vec<EntryId> {
        let mut v: Vec<_> = self.selected.iter().copied().collect();
        v.sort_unstable();
        v
    }
    pub fn cursor(&self) -> Option<usize> {
        self.cursor
    }
    pub fn anchor(&self) -> Option<usize> {
        self.anchor
    }
    pub fn focus_walk(&self) -> bool {
        self.focus_walk
    }
    /// Entry under the keyboard cursor, else the single selected entry.
    /// The cursor answers for an unselected item only during a focus walk
    /// (upstream `cursor_entry`).
    pub fn cursor_entry(&self, visible: &[EntryId]) -> Option<EntryId> {
        self.cursor
            .and_then(|c| visible.get(c).copied())
            .filter(|ei| self.focus_walk || self.selected.contains(ei))
            .or_else(|| (self.selected.len() == 1).then(|| *self.selected.iter().next().unwrap()))
    }
    pub fn select_only(&mut self, vi: usize, visible: &[EntryId]) {
        self.selected.clear();
        self.focus_walk = false;
        if let Some(&id) = visible.get(vi) {
            self.selected.insert(id);
            self.cursor = Some(vi);
            self.anchor = Some(vi);
        }
    }
    /// Moves the keyboard focus without touching the selection: the
    /// Explorer walk with Ctrl+arrows (upstream `move_focus`).
    pub fn move_focus(&mut self, visible: &[EntryId], vi: usize) {
        if visible.get(vi).is_none() {
            return;
        }
        self.cursor = Some(vi);
        self.focus_walk = true;
    }
    /// The entry at the cursor flips its selected state (upstream
    /// `ToggleSelection`); everything else, the walk included, is left alone.
    pub fn toggle(&mut self, visible: &[EntryId]) {
        if let Some(ei) = self.cursor.and_then(|c| visible.get(c)).copied() {
            if !self.selected.remove(&ei) {
                self.selected.insert(ei);
            }
        }
    }
    /// The shown items that were not selected become the selection
    /// (upstream `invert_selected_items`); cursor and anchor stay.
    pub fn invert(&mut self, visible: &[EntryId]) {
        self.selected = visible.iter().copied().filter(|i| !self.selected.contains(i)).collect();
        self.focus_walk = false;
    }
    /// Every shown item selected (upstream `select_all_items`).
    pub fn select_all(&mut self, visible: &[EntryId]) {
        self.selected = visible.iter().copied().collect();
        self.focus_walk = false;
    }
    /// Nothing selected; the cursor and the anchor stay (upstream
    /// `select_no_items`).
    pub fn clear(&mut self) {
        self.selected.clear();
        self.focus_walk = false;
    }
    /// Where an extending move starts from: the anchor, else the cursor,
    /// else the first item for a move down or the last for a move up
    /// (upstream `extend_anchor`).
    pub fn extend_anchor(&self, delta: isize, last: usize) -> usize {
        self.anchor.or(self.cursor).unwrap_or(if delta >= 0 { 0 } else { last })
    }
    /// Never act on items the user can't see: drop what is not in
    /// `visible`, and a cursor past the new list (upstream the `retain` in
    /// `rebuild_visible`).
    pub fn retain_visible(&mut self, visible: &[EntryId]) {
        if !self.selected.is_empty() {
            let vis: HashSet<EntryId> = visible.iter().copied().collect();
            self.selected.retain(|e| vis.contains(e));
        }
        if let Some(c) = self.cursor {
            if c >= visible.len() {
                self.cursor = None;
                self.focus_walk = false;
            }
        }
    }
    pub fn select_between(&mut self, visible: &[EntryId], from: usize, to: usize) {
        self.selected.clear();
        self.focus_walk = false;
        self.pending_deselect = None;
        self.pending_select_only = false;
        for id in between(visible, from, to) {
            self.selected.insert(id);
        }
        self.cursor = Some(to.min(visible.len().saturating_sub(1)));
    }
    pub fn add_between(&mut self, visible: &[EntryId], from: usize, to: usize) {
        self.focus_walk = false;
        self.pending_deselect = None;
        self.pending_select_only = false;
        for id in between(visible, from, to) {
            self.selected.insert(id);
        }
        self.cursor = Some(to.min(visible.len().saturating_sub(1)));
    }
    /// A mouse press on visible item `vi` (upstream `on_row_mouse_down`).
    /// What the release will do if the press does not become a drag is
    /// remembered, not acted on: Ctrl on a selected item leaves it selected
    /// for now, a plain press inside a selection of several keeps it.
    pub fn press(&mut self, visible: &[EntryId], vi: usize, how: Press) {
        let Some(&ei) = visible.get(vi) else { return };
        self.pending_deselect = None;
        self.pending_select_only = false;
        self.focus_walk = false;
        match how {
            Press::CtrlShift | Press::Shift => {
                let anchor = self.anchor.unwrap_or(vi);
                if how == Press::CtrlShift {
                    for id in between(visible, anchor, vi) {
                        self.selected.insert(id);
                    }
                    self.cursor = Some(vi.min(visible.len().saturating_sub(1)));
                } else {
                    self.selected.clear();
                    for id in between(visible, anchor, vi) {
                        self.selected.insert(id);
                    }
                    self.cursor = Some(vi.min(visible.len().saturating_sub(1)));
                }
                self.anchor = Some(anchor);
            }
            Press::Ctrl => {
                if self.selected.contains(&ei) {
                    self.pending_deselect = Some(ei);
                } else {
                    self.selected.insert(ei);
                }
                self.cursor = Some(vi);
                self.anchor = Some(vi);
            }
            Press::Plain => {
                if !self.selected.contains(&ei) {
                    self.selected.clear();
                    self.selected.insert(ei);
                    self.cursor = Some(vi);
                    self.anchor = Some(vi);
                } else {
                    self.cursor = Some(vi);
                    if self.selected.len() > 1 {
                        self.pending_select_only = true;
                    }
                }
            }
        }
    }
    /// The release of a press: the deferred part of [`Self::press`] (what
    /// upstream does in `on_row_mouse_up`). A pending deselect for the entry
    /// under the release takes it out; a pending collapse of a multi
    /// selection selects the pressed item alone. Anything else is a no-op.
    pub fn release(&mut self, visible: &[EntryId], vi: usize) {
        let Some(&ei) = visible.get(vi) else { return };
        if self.pending_deselect == Some(ei) {
            self.selected.remove(&ei);
        } else if self.pending_select_only && self.cursor == Some(vi) {
            self.select_only(vi, visible);
        }
        self.pending_deselect = None;
        self.pending_select_only = false;
    }
    /// The shown items of the selected items' kinds become the selection:
    /// the same extensions in any case, and the folders when a folder is
    /// selected (upstream `select_same_type`). With nothing selected it
    /// does nothing.
    pub fn select_same_kind(&mut self, visible: &[EntryId], infos: &[EntryInfo]) {
        // `infos` is keyed by EntryId, not by position: resolve each id to
        // its info by lookup (never `infos[id as usize]`).
        let info_of = |id: EntryId| infos.iter().zip(visible.iter()).find(|(_, v)| **v == id).map(|(info, _)| info);
        let kinds: HashSet<Option<String>> = self.selected.iter().filter_map(|&i| info_of(i)).map(|e| same_kind(&e.name, e.is_dir)).collect();
        if kinds.is_empty() {
            return;
        }
        self.selected = visible.iter().copied().filter(|&i| info_of(i).is_some_and(|e| kinds.contains(&same_kind(&e.name, e.is_dir)))).collect();
        self.focus_walk = false;
    }
}

fn between(visible: &[EntryId], from: usize, to: usize) -> Vec<EntryId> {
    let (a, b) = if from <= to { (from, to) } else { (to, from) };
    let last = visible.len().saturating_sub(1);
    visible.get(a..=b.min(last)).map(|s| s.to_vec()).unwrap_or_default()
}

/// The least an entry needs to be weighed for "the same type": its name
/// and whether it is a folder. The file name rides along in a separate
/// table upstream; here it is a field so there is only one table.
pub struct EntryInfo {
    pub name: String,
    pub is_dir: bool,
}

/// What counts as "the same type" (upstream `same_type_key`): a folder is
/// `None`, a file its extension in lower case ("" for none). A folder's dot
/// is no extension.
pub fn same_kind(name: &str, is_dir: bool) -> Option<String> {
    if is_dir {
        return None;
    }
    Some(std::path::Path::new(name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default())
}
