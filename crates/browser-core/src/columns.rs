//! Details-column layout: stored widths, column order and visibility behind one owner.
//!
//! WHY one owner: the folder view held the same three things twice, once in Settings
//! (`ColumnPrefs`) and once as live drag state (`col_live`, `name_live`, `h_off`),
//! with `auto_cols` applying measured widths over the stored ones at read time.
//! Two copies of one fact disagree after a drag, a reset or a per-folder layout
//! switch, and every reader had to know which copy was current.
//!
//! WHAT lives here, as pure computation over one snapshot:
//! - [`ColumnStore`] is the single writer: stored widths, order and visibility,
//!   with direct width setting ([`ColumnStore::set_width`]) going through one
//!   place so the "stock width means automatic" rule from `auto_cols.rs` cannot
//!   be bypassed.
//! - [`ColumnPrefs`] is a plain snapshot of that state: callers take it once
//!   per frame and never read the store twice in one frame, so widths, order
//!   and visibility always describe the same moment.
//! - The free functions ([`col_widths`], [`visible_cols`], [`name_fixed`],
//!   [`h_off`]) are the arithmetic the folder view did inline
//!   (`folder_view.rs:6848-7053`); each takes the snapshot as an argument and
//!   touches nothing else.
//! - [`sort_icon`] decides the ascending/descending mark of a header row.
//!
//! Provenance: each named constant below records where its number came from,
//! either `folder_view.rs:6848-7053` or `folder_view/auto_cols.rs`, so a reader
//! can check it against the original rather than trust the retelling.
//!
//! No GPUI, no Settings, no disk: this module knows only its own snapshot, so
//! it compiles for every target the workspace does, including Windows on ARM.

/// The Details columns after Name, in stored order:
/// modified, created, type, size, tags, git, sync, commit message, commit
/// author, commit date, commit hash (`folder_view.rs:6848`, `col_widths`).
pub const COLUMN_COUNT: usize = 11;

/// The Name column's slot in the persisted order. Name is not one of the 11
/// stored columns; it stands first and never scrolls sideways, so the drag
/// code gives it the index after them (`folder_view.rs:450`, `NAME_COL`).
pub const NAME_COL: usize = COLUMN_COUNT;

/// The stock width a column keeps until somebody drags it, in the order of
/// [`COLUMN_COUNT`]: modified, created, type, size, tags, git, sync, commit
/// message, commit author, commit date, commit hash.
/// Origin: `folder_view/auto_cols.rs:35` (`STOCK_W`), which records that these
/// are the defaults of the old `ColumnPrefs`. This list is the single source;
/// [`ColumnPrefs::default`] builds from it instead of restating it.
pub const STOCK_W: [f32; COLUMN_COUNT] = [150., 150., 150., 100., 130., 120., 150., 240., 130., 140., 90.];

/// The columns that are automatic (`folder_view/auto_cols.rs:39`, `MEASURED`):
/// the seven originals but not sync, whose text is an icon plus a state few
/// folders have, and not the four commit columns, which keep their stored
/// width. A column is automatic exactly while its stored width is still its
/// [`STOCK_W`] entry; dragging stores a width through
/// [`ColumnStore::set_width`], which never stores the stock value itself.
pub const MEASURED: [bool; COLUMN_COUNT] = [true, true, true, true, true, true, false, false, false, false, false];

/// The columns of the first group: modified, created, type, size.
pub const WIDTHS_LEN: usize = 4;
/// The second group: tags, git, sync.
pub const EXTRA_WIDTHS_LEN: usize = 3;
/// The third group: the four commit columns.
pub const GIT_WIDTHS_LEN: usize = 4;

/// Content width shared with the Name column in search results, where the
/// type column becomes the folder (location) column and takes a share of the
/// free width instead of its stored width
/// (`folder_view.rs:6287`: `150. + 100. + 40.`). The three numbers are kept
/// as named constants; the summed expression is reconstructed at each use.
pub const SEARCH_OTHER_W: [f32; 3] = [150., 100., 40.];
/// Search location column: share of the free width
/// (`folder_view.rs:6288`: `free * 0.45`), clamped to
/// [`SEARCH_LOC_MIN`]..=[`SEARCH_LOC_MAX`] (`folder_view.rs:6288`).
pub const SEARCH_LOC_SHARE: f32 = 0.45;
/// Origin: `folder_view.rs:6288`, `.clamp(160., 460.)`.
pub const SEARCH_LOC_MIN: f32 = 160.;
/// Origin: `folder_view.rs:6288`, `.clamp(160., 460.)`.
pub const SEARCH_LOC_MAX: f32 = 460.;

/// The Name column is about a third of the list by default in the Explorer
/// look (`folder_view.rs:6856`, `name_fixed`): `content * 0.33`, clamped to
/// [`NAME_FIXED_MIN`]..=[`NAME_FIXED_MAX`] (`folder_view.rs:6863`).
pub const NAME_FIXED_SHARE: f32 = 0.33;
/// Origin: `folder_view.rs:6863`, `.clamp(180., 480.)`.
pub const NAME_FIXED_MIN: f32 = 180.;
/// Origin: `folder_view.rs:6863`, `.clamp(180., 480.)`.
pub const NAME_FIXED_MAX: f32 = 480.;

/// The Name column keeps at least this much room while the columns after it
/// are laid out (`folder_view.rs:6872`: `180. + spare`), and the header
/// gives it `min_w` of the same (`folder_view.rs:7173`). One constant, both
/// uses, so they cannot drift.
pub const NAME_MIN: f32 = 180.;

/// The columns after Name are scrolled sideways inside their pane; the
/// horizontal scrollbar offset `h_off` is what [`h_off`] computes from, and
/// the sideways room is `content - 20. - gutter` (`folder_view.rs:6916`).
/// `20.` is the list's own left+right padding (`pl(10).pr(10)`,
/// `folder_view.rs:7146-7147`).
pub const LIST_PAD: f32 = 20.;
/// While dragging a column edge the other columns keep a strip clear of the
/// pane's edge (`folder_view.rs:7158`, `7290`):
/// `content - 20. - gutter - 60.`.
pub const DRAG_STRIP: f32 = 60.;
/// While dragging, a column width is clamped to
/// [`DRAG_MIN_W`]..=[`DRAG_MAX_W`] (`folder_view.rs:7162`).
pub const DRAG_MIN_W: f32 = 70.;
/// Origin: `folder_view.rs:7162`, `.clamp(70., 1000.)`.
pub const DRAG_MAX_W: f32 = 1000.;
/// The Name column's drag is clamped below by the same 120 px floor as the
/// double-click fit (`folder_view.rs:7159`, `7291`).
pub const NAME_DRAG_MIN: f32 = 120.;
/// The fitted Name width after a double click additionally counts its icon
/// (16), gap (8), cell padding (16) and a little air (12)
/// (`folder_view.rs:7288-7289`), plus the checkbox (24) when the view shows
/// checkboxes (`folder_view.rs:7287`).
pub const NAME_ICON_W: f32 = 16.;
/// Origin: `folder_view.rs:7288`.
pub const NAME_GAP: f32 = 8.;
/// One cell's padding on one side (`folder_view/auto_cols.rs:42`, `PAD`);
/// the fitted width counts it twice (`folder_view.rs:7288`).
pub const CELL_PAD: f32 = 16.;
/// Origin: `folder_view.rs:7289`, the trailing `+ 12.`.
pub const NAME_AIR: f32 = 12.;
/// Origin: `folder_view.rs:7287`, the checkbox allowance of the fitted width.
pub const CHECKBOX_W: f32 = 24.;
/// A column edge's drag handle is 8 px wide
/// (`folder_view.rs:7070`, `.w(px(8.))`).
pub const HANDLE_W: f32 = 8.;
/// The sideways scrollbar appears once more than 1 px is scrollable, and a
/// `scroll_sideways_to` moves only when the target differs by at least 0.5 px
/// (`folder_view.rs:6963`, `6929`).
pub const SCROLL_EPS: f32 = 0.5;

/// Entries keep their own cloud or pinned state in `attrs`; the pinned bit
/// `(1 << 19)` is `0x80000` in every copy
/// (`folder_view.rs:6880`, `7547`, `7567`). The sync column shows only when
/// some entry carries it or is a cloud placeholder
/// (`folder_view.rs:6885`).
pub const ATTR_PINNED: u32 = 0x80000;

/// Which Details columns show, as decided by [`visible_cols`].
/// Order in the struct follows the stored order of [`COLUMN_COUNT`];
/// `commit` is message, author, date, hash.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cols {
    pub modified: bool,
    pub created: bool,
    pub kind: bool,
    pub size: bool,
    pub tags: bool,
    pub git: bool,
    pub sync: bool,
    pub commit: [bool; 4],
}

/// One moment's column layout: stored widths, order and visibility together.
/// Produced by [`ColumnStore::snapshot`] and consumed by the free functions
/// below; a frame takes one snapshot and reads nothing else, so a drag
/// cannot change widths halfway through a frame's arithmetic.
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnPrefs {
    /// Stored widths in the order of [`COLUMN_COUNT`], including the live
    /// drag widths once a drag has begun (the store applies them at write
    /// time rather than keeping a second array like the old `col_live`).
    pub widths: [f32; COLUMN_COUNT],
    /// The columns after Name, in the order they stand; an index is a
    /// position in this list, a column absent from it keeps its default
    /// place after the named ones. Empty: the default order.
    pub order: Vec<usize>,
    /// A column is shown when its flag here is on and it makes sense in the
    /// current place; [`visible_cols`] does the second part.
    pub visible: [bool; COLUMN_COUNT],
    /// The Name column's stored width in px; 0 means it takes whatever the
    /// others leave (the `name_width` of the old `ColumnPrefs`).
    /// Origin: `folder_view.rs:6870-6873` (`name_now`).
    pub name_width: f32,
    /// A column the user dragged and has not yet saved: only these widths
    /// are stored on pause (`folder_view.rs:7345-7351`), the rest keep
    /// whatever the snapshot made of them, so an automatic column is never
    /// stored with its measured width.
    pub dragged: u32,
}

impl Default for ColumnPrefs {
    fn default() -> Self {
        Self {
            widths: STOCK_W,
            order: Vec::new(),
            visible: [true, false, true, true, true, true, true, false, false, false, false],
            name_width: 0.,
            dragged: 0,
        }
    }
}

/// Whether the column at `ix` is automatic, from its stored width.
/// Origin: `folder_view/auto_cols.rs:62-64` (`automatic`): a stock stored
/// width on a measured column. [Pure.]
pub fn automatic(ix: usize, stored: f32) -> bool {
    ix < COLUMN_COUNT && MEASURED[ix] && stored == STOCK_W[ix]
}

/// The width to store for a column the user dragged to `width`: never the
/// stock width itself, which means "automatic".
/// Origin: `folder_view/auto_cols.rs:67-70` (`kept`): round first, then add
/// 1 if the rounded value would read as the stock width. [Pure.]
pub fn kept(ix: usize, width: f32) -> u16 {
    let w = width.round();
    (if automatic(ix, w) { w + 1. } else { w }) as u16
}

/// A measured width over the stored ones: every automatic column at its
/// measured width, a column that was dragged at its own.
/// Origin: `folder_view/auto_cols.rs:83-91` (`AutoCols::apply`). [Pure.]
pub fn apply_auto(stored: [f32; COLUMN_COUNT], measured: [Option<f32>; COLUMN_COUNT]) -> [f32; COLUMN_COUNT] {
    let mut out = stored;
    for ix in 0..COLUMN_COUNT {
        if let (true, Some(w)) = (automatic(ix, stored[ix]), measured[ix]) {
            out[ix] = w;
        }
    }
    out
}

/// The effective widths of the columns after Name: live drag widths where
/// the store holds them, else the stored ones with automatic columns at
/// their measured width.
/// Origin: `folder_view.rs:6848-6854` (`col_widths`). [Pure.]
pub fn col_widths(prefs: &ColumnPrefs, measured: [Option<f32>; COLUMN_COUNT]) -> [f32; COLUMN_COUNT] {
    apply_auto(prefs.widths, measured)
}

/// The stored width of one column, split the way `ColumnPrefs` historically
/// grouped them: `widths` (modified, created, type, size), `extra_widths`
/// (tags, git, sync), `git_widths` (the commit columns).
/// Origin: `folder_view.rs:7265-7271` (`store_col_width`).
/// A column index outside the three groups clamps into the last group,
/// exactly as the `min(3)` did there. [Pure.]
pub fn store_col_width(prefs: &mut ColumnPrefs, ix: usize, width: u16) {
    match ix {
        0..=3 => prefs.widths[ix] = f32::from(width),
        4..=6 => prefs.widths[ix] = f32::from(width),
        _ => prefs.widths[7 + (ix - 7).min(3)] = f32::from(width),
    }
}

/// The Name column's width when it has one of its own: the live drag width,
/// else the stored width, else the Explorer look's share of the list.
/// Origin: `folder_view.rs:6857-6868` (`name_fixed`). [Pure.]
pub fn name_fixed(name_stored: f32, content_width: f32, explorer_look: bool) -> Option<f32> {
    if name_stored > 0. {
        Some(name_stored)
    } else if explorer_look {
        Some((content_width * NAME_FIXED_SHARE).clamp(NAME_FIXED_MIN, NAME_FIXED_MAX))
    } else {
        None
    }
}

/// The Name column's width now: its fixed width, or [`NAME_MIN`] plus
/// whatever the other columns leave unused.
/// Origin: `folder_view.rs:6871-6873` (`name_now`). [Pure.]
pub fn name_now(name_stored: f32, content_width: f32, explorer_look: bool, spare: f32) -> f32 {
    name_fixed(name_stored, content_width, explorer_look).unwrap_or(NAME_MIN + spare)
}

/// Which Details columns show: the ones switched on that make sense here.
/// What does not fit the pane is not dropped; it is scrolled to sideways,
/// with the Name column standing still
/// (`folder_view.rs:6892-6894`, issues 342 and 372).
///
/// - sync: only in a folder with cloud files (some entry a cloud
///   placeholder or carrying [`ATTR_PINNED`]);
///   `folder_view.rs:6880-6885`.
/// - git and the commit columns: only in a repository;
///   `folder_view.rs:6899-6908`.
/// - tags: only where an item has a tag; `folder_view.rs:6901`.
/// - created: never in search results; `folder_view.rs:6903`.
///
/// [Pure on the snapshot plus the place's three facts.]
pub fn visible_cols(prefs: &ColumnPrefs, in_repo: bool, cloud_any: bool, tags_any: bool, is_search: bool) -> Cols {
    let (modified, created, kind, size, tags, git, sync) = (
        prefs.visible[0],
        prefs.visible[1] && !is_search,
        prefs.visible[2],
        prefs.visible[3],
        prefs.visible[4] && tags_any,
        prefs.visible[5] && in_repo,
        prefs.visible[6] && cloud_any,
    );
    let in_git = in_repo && !is_search;
    Cols {
        modified,
        created,
        kind,
        size,
        tags,
        git,
        sync,
        commit: [
            prefs.visible[7] && in_git,
            prefs.visible[8] && in_git,
            prefs.visible[9] && in_git,
            prefs.visible[10] && in_git,
        ],
    }
}

/// The type column's width: in search results it is the folder (location)
/// column and takes a share of the free width, in a plain folder its stored
/// width. Origin: `folder_view.rs:6284-6292` (`type_col_w`). [Pure.]
pub fn type_col_w(is_search: bool, stored: f32, content_width: f32, gutter: f32) -> f32 {
    if is_search {
        let free = content_width - SEARCH_OTHER_W.iter().sum::<f32>() - gutter;
        (free * SEARCH_LOC_SHARE).clamp(SEARCH_LOC_MIN, SEARCH_LOC_MAX)
    } else {
        stored
    }
}

/// Width the visible Details columns after Name take together, property
/// columns included.
/// Origin: `folder_view.rs:6936-6955` (`used_width`). [Pure.]
pub fn used_width(vis: &Cols, widths: &[f32; COLUMN_COUNT], type_w: f32, props_w: f32) -> f32 {
    let mut used = 0.;
    for (on, w) in [
        (vis.modified, widths[0]),
        (vis.created, widths[1]),
        (vis.size, widths[3]),
        (vis.tags, widths[4]),
        (vis.git, widths[5]),
        (vis.sync, widths[6]),
    ] {
        if on {
            used += w;
        }
    }
    if vis.kind {
        used += type_w;
    }
    used += props_w;
    for (i, on) in vis.commit.iter().enumerate() {
        if *on {
            used += widths[7 + i];
        }
    }
    used
}

/// Width the visible Details columns leave unused: what the Name column
/// takes when it has no width of its own (it ends at [`NAME_MIN`]'s width
/// plus this). `24.` is the scrollbar's strip, the `sideways_bar`'s
/// `right(10 + gutter)` plus its `left(10 + name)` padding being netted
/// against the shared list padding `20.`; see `folder_view.rs:7052`.
/// Origin: `folder_view.rs:7034-7053` (`spare_width`). [Pure.]
pub fn spare_width(vis: &Cols, widths: &[f32; COLUMN_COUNT], type_w: f32, props_w: f32, content_width: f32, name_stored: f32, gutter: f32) -> f32 {
    let used = used_width(vis, widths, type_w, props_w);
    (content_width - name_fixed(name_stored, content_width, false).unwrap_or(NAME_MIN) - 24. - gutter - used).max(0.)
}

/// How wide the columns after Name are together, and how much of that the
/// pane shows beside the Name column. More than that is scrolled to
/// (`h_off`). Origin: `folder_view.rs:6914-6918` (`sideways_room`). [Pure.]
pub fn sideways_room(used: f32, content_width: f32, gutter: f32, name: f32) -> (f32, f32) {
    let avail = content_width - LIST_PAD - gutter;
    (used, (avail - name).max(0.).min(used))
}

/// How far the columns after Name can be scrolled sideways (0: they all fit).
/// Origin: `folder_view.rs:6921-6924` (`sideways_most`). [Pure.]
pub fn sideways_most(used: f32, shown: f32) -> f32 {
    (used - shown).max(0.)
}

/// The sideways scrollbar offset to scroll to: rounded, held inside what
/// there is to scroll to, and a target too close to the current offset is
/// not moved to at all (it would notify every wheel tick).
/// Origin: `folder_view.rs:6927-6933` (`scroll_sideways_to`). [Pure.]
pub fn h_off(current: f32, target: f32, most: f32) -> f32 {
    let x = target.clamp(0., most).round();
    if (x - current).abs() >= SCROLL_EPS { x } else { current }
}

/// The widest width the Name column may be fitted to, as a double click
/// fits it: the list less its padding, the gutter and the strip the other
/// columns keep, never under the drag floor. Origin: `folder_view.rs:7290`
/// (`content - 20. - gutter - 60.`, `clamp(120., most.max(120.))`). [Pure.]
pub fn name_fit_most(content_width: f32, gutter: f32) -> f32 {
    let most = content_width - LIST_PAD - gutter - DRAG_STRIP;
    most.max(NAME_DRAG_MIN)
}

/// What a double click on the Name column's right edge fits it to: the
/// widest name shown with its icon, gap, padding and a little air, plus the
/// checkbox when the view shows checkboxes, inside the room there is.
/// Origin: `folder_view.rs:7273-7295` (`fit_name_col`). [Pure.]
pub fn fit_name_col(widest_name: f32, checkboxes: bool, content_width: f32, gutter: f32) -> f32 {
    let checkbox = if checkboxes { CHECKBOX_W } else { 0. };
    let want = (widest_name + NAME_ICON_W + NAME_GAP + CELL_PAD + checkbox + NAME_AIR).round();
    want.clamp(NAME_DRAG_MIN, name_fit_most(content_width, gutter))
}

/// What a drag on a column's right edge makes of that column: the width it
/// started at plus the drag's travel, inside the drag clamp.
/// Origin: `folder_view.rs:7162` (`(sw + dx).clamp(70., 1000.)`). [Pure.]
pub fn drag_width(start: f32, dx: f32) -> f32 {
    (start + dx).clamp(DRAG_MIN_W, DRAG_MAX_W).round()
}

/// The ascending/descending mark of a header: an up chevron for ascending,
/// a down chevron for descending, and no mark at all for a column that does
/// not sort. Origin: `folder_view/sort_ext.rs:379`
/// (`let arrow = if place.1 == SortDir::Asc`).
/// The direction is a plain bool here (`ascending`) so this module stays
/// dependency-free; the caller maps its own direction onto it. [Pure.]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderMark {
    None,
    Asc,
    Desc,
}

/// The header mark for a column that sorts in direction `ascending`, or
/// [`HeaderMark::None`] for one that does not sort. The third column of a
/// multi-sort (place 2) still gets a plain arrow; its number (place + 1) is
/// drawn beside it by the caller, as `folder_view/sort_ext.rs:384`
/// does (`place.0 + 1`), and is not this function's business.
pub fn sort_icon(sorts: bool, ascending: bool) -> HeaderMark {
    match (sorts, ascending) {
        (false, _) => HeaderMark::None,
        (true, true) => HeaderMark::Asc,
        (true, false) => HeaderMark::Desc,
    }
}

/// The single owner of the column state: widths, order and visibility, with
/// the live drag included at write time. Reads go through [`snapshot`], so
/// no reader ever sees one half of a write.
///
/// The store replaces three places that used to hold this state:
///
/// - Settings' `ColumnPrefs`, read through the folder view's `col_prefs`
///   (`folder_view.rs:7233`);
/// - the live drag state (`col_live`, `name_live`, `h_off`,
///   `folder_view.rs:904-924`);
/// - the per-folder `own_cols` (`folder_view.rs:1009`).
///
/// A caller that needs to persist hands the snapshot out; nothing here
/// writes to disk.
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnStore {
    prefs: ColumnPrefs,
    /// The columns after Name that stand sideways of it, scrolled by this
    /// many pixels. The old `h_off` (`folder_view.rs:924`); [`h_off`] the
    /// function is the pure clamp, this is the stored offset.
    h_off: f32,
}

impl Default for ColumnStore {
    fn default() -> Self {
        Self { prefs: ColumnPrefs::default(), h_off: 0. }
    }
}

impl ColumnStore {
    pub fn new(prefs: ColumnPrefs) -> Self {
        Self { prefs, h_off: 0. }
    }

    /// The one snapshot of the column state; every layout function takes
    /// it and nothing else, so widths, order and visibility are read from
    /// the same moment.
    pub fn snapshot(&self) -> ColumnPrefs {
        self.prefs.clone()
    }

    /// Sets a column's width directly. This is the only way a width changes:
    /// it goes through [`kept`], so the stock value, which means
    /// "automatic", is never stored from a drag
    /// (`folder_view/auto_cols.rs:67-70`).
    /// A column index outside [`COLUMN_COUNT`] is ignored.
    pub fn set_width(&mut self, ix: usize, width: f32) {
        if ix >= COLUMN_COUNT {
            return;
        }
        let w = f32::from(kept(ix, width));
        self.prefs.widths[ix] = w;
        self.prefs.dragged |= 1 << ix;
    }

    /// Sets the Name column's width. 0 means it takes what the others leave,
    /// as before any drag (the `name_width` of the old `ColumnPrefs`).
    pub fn set_name_width(&mut self, width: f32) {
        self.prefs.name_width = width.round().clamp(0., 4000.);
    }

    /// Gives the column at `ix` its stock width again, which for most
    /// columns means "as wide as its content"
    /// (`folder_view.rs:7312-7326`, `reset_col_width`).
    pub fn reset_width(&mut self, ix: usize) {
        if ix >= COLUMN_COUNT {
            return;
        }
        let stock = STOCK_W[ix].round() as u16;
        self.prefs.widths[ix] = f32::from(stock);
        self.prefs.dragged &= !(1 << ix);
    }

    /// Every column fitted at once: the others to their stock width, which
    /// for most of them is "as wide as the content" (`auto_cols.rs`).
    /// Origin: `folder_view.rs:7297-7310` (`fit_all_cols`).
    pub fn fit_all(&mut self) {
        self.prefs.widths = STOCK_W;
        self.prefs.dragged = 0;
    }

    pub fn set_visible(&mut self, ix: usize, on: bool) {
        if ix < COLUMN_COUNT {
            self.prefs.visible[ix] = on;
        }
    }

    pub fn set_order(&mut self, order: Vec<usize>) {
        self.prefs.order = order;
    }

    /// Scrolls the columns after Name sideways by `x`; held inside what
    /// there is to scroll to. The scroll itself is [`h_off`].
    /// Origin: `folder_view.rs:6927-6933` (`scroll_sideways_to`).
    pub fn scroll_sideways_to(&mut self, x: f32, most: f32) {
        self.h_off = h_off(self.h_off, x, most);
    }

    /// The sideways offset now.
    pub fn h_off(&self) -> f32 {
        self.h_off
    }

    /// Clears the drag marks after the widths were saved: only the columns
    /// that were dragged are stored, so a measured width is never stored
    /// over an automatic one (`folder_view.rs:7345-7351`).
    pub fn take_dragged(&mut self) -> u32 {
        std::mem::take(&mut self.prefs.dragged)
    }

    /// A column the user dragged, by index, from the drag marks.
    pub fn is_dragged(&self, ix: usize) -> bool {
        ix < 32 && (self.prefs.dragged >> ix) & 1 == 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measured(v: [f32; 7]) -> [Option<f32>; COLUMN_COUNT] {
        let mut m = [None; COLUMN_COUNT];
        m[..7].copy_from_slice(&v.map(Some));
        m
    }

    #[test]
    fn an_untouched_store_reads_as_the_stock_widths() {
        let p = ColumnStore::default().snapshot();
        assert_eq!(p.widths, STOCK_W);
        assert_eq!(p.name_width, 0.);
        assert_eq!(col_widths(&p, [None; COLUMN_COUNT]), STOCK_W);
    }

    #[test]
    fn a_dragged_width_is_stored_through_one_place() {
        let mut s = ColumnStore::default();
        s.set_width(0, 220.);
        assert_eq!(s.snapshot().widths[0], 220.);
        assert!(s.is_dragged(0));
        assert!(!s.is_dragged(1));
    }

    #[test]
    fn dragging_to_the_stock_width_still_stores_a_users_width() {
        let mut s = ColumnStore::default();
        s.set_width(0, 150.);
        let p = s.snapshot();
        assert_eq!(p.widths[0], 151., "the stock value means automatic, so it is bumped");
        s.set_width(3, 99.6);
        assert_eq!(s.snapshot().widths[3], 101., "rounded first: 100 is the size column's stock width");
    }

    #[test]
    fn the_sync_and_commit_columns_are_never_automatic() {
        let mut s = ColumnStore::default();
        s.set_width(6, 150.);
        assert_eq!(s.snapshot().widths[6], 150.);
        assert!(automatic(0, 150.) && !automatic(0, 151.) && !automatic(6, 150.) && !automatic(10, 90.));
    }

    #[test]
    fn resetting_a_column_gives_it_the_stock_width() {
        let mut s = ColumnStore::default();
        s.set_width(2, 220.);
        s.reset_width(2);
        let p = s.snapshot();
        assert_eq!(p.widths[2], 150.);
        assert!(!s.is_dragged(2));
    }

    #[test]
    fn fitting_all_columns_restores_the_stock_widths() {
        let mut s = ColumnStore::default();
        s.set_width(0, 300.);
        s.set_width(5, 200.);
        s.fit_all();
        assert_eq!(s.snapshot().widths, STOCK_W);
        assert_eq!(s.take_dragged(), 0);
    }

    #[test]
    fn measured_widths_replace_only_the_automatic_columns() {
        let mut s = ColumnStore::default();
        s.set_width(0, 220.); // the user widened the modified column
        let p = s.snapshot();
        let out = col_widths(&p, measured([135., 135., 112., 98., 90., 110., 77.]));
        assert_eq!(out[0], 220., "a dragged column keeps its width");
        assert_eq!(out[1], 135.);
        assert_eq!(out[3], 98.);
        assert_eq!(out[4], 90.);
        assert_eq!(out[5], 110.);
        assert_eq!(out[6], 150., "sync is never automatic: it keeps the stored width");
        assert_eq!(out[7], 240., "the commit columns keep theirs");
    }

    #[test]
    fn nothing_measured_reads_as_the_stored_widths() {
        let p = ColumnStore::default().snapshot();
        assert_eq!(col_widths(&p, [None; COLUMN_COUNT]), STOCK_W);
    }

    #[test]
    fn column_visibility_only_shows_what_makes_sense_here() {
        let mut s = ColumnStore::default();
        let p = s.snapshot();
        let plain_folder = visible_cols(&p, false, false, false, false);
        assert_eq!(plain_folder, Cols { modified: true, created: false, kind: true, size: true, tags: false, git: false, sync: false, commit: [false; 4] });

        s.set_visible(1, true); // created
        s.set_visible(7, true); // commit message
        let p = s.snapshot();
        let repo = visible_cols(&p, true, true, true, false);
        assert!(repo.created && repo.commit[0] && repo.git && repo.sync && repo.tags);

        let search = visible_cols(&p, true, true, true, true);
        assert!(!search.created, "search results have no created column");
        assert!(!search.commit[0], "commit columns are a repository's, and search is not");
        assert!(search.git, "the git column still shows in a repository search");
    }

    #[test]
    fn the_name_column_fixed_width_decision() {
        assert_eq!(name_fixed(200., 1000., false), Some(200.));
        assert_eq!(name_fixed(200., 1000., true), Some(200.), "a dragged width wins over the Explorer share");
        assert_eq!(name_fixed(0., 1000., true), Some(330.));
        assert_eq!(name_fixed(0., 400., true), Some(180.), "narrow: clamped to the floor");
        assert_eq!(name_fixed(0., 3000., true), Some(480.), "wide: clamped to the ceiling");
        assert_eq!(name_fixed(0., 1000., false), None, "the Explorer look off: the name takes what is left");
    }

    #[test]
    fn the_name_column_now_is_fixed_or_the_minimum_plus_spare() {
        assert_eq!(name_now(200., 1000., false, 300.), 200.);
        assert_eq!(name_now(0., 1000., false, 300.), 480.);
        assert_eq!(name_now(0., 1000., true, 300.), 330.);
    }

    #[test]
    fn sideways_room_shows_what_fits_beside_the_name() {
        // content 1000, gutter 20: avail 960, name 300: 660 shown of 900
        let (used, shown) = sideways_room(900., 1000., 20., 300.);
        assert_eq!((used, shown), (900., 660.));
        assert_eq!(sideways_most(used, shown), 240.);
        // everything fits: nothing scrollable
        let (used, shown) = sideways_room(500., 1000., 20., 300.);
        assert_eq!((used, shown), (500., 500.));
        assert_eq!(sideways_most(used, shown), 0.);
    }

    #[test]
    fn h_off_holds_the_scroll_inside_what_there_is() {
        let mut s = ColumnStore::default();
        s.scroll_sideways_to(500., 240.);
        assert_eq!(s.h_off(), 240., "held by the sideways room");
        s.scroll_sideways_to(100., 240.);
        assert_eq!(s.h_off(), 100.);
        // a target not worth notifying about does not move the offset
        assert_eq!(h_off(100., 100.3, 240.), 100.);
        assert_eq!(h_off(100., 100.5, 240.), 101., "rounded, and half a pixel does move it");
    }

    #[test]
    fn a_dragged_column_width_is_held_inside_its_clamp() {
        assert_eq!(drag_width(150., 30.), 180.);
        assert_eq!(drag_width(990., 50.), 1000.);
        assert_eq!(drag_width(80., -50.), 70.);
    }

    #[test]
    fn the_fitted_name_width_counts_icon_gap_padding_and_checkbox() {
        assert_eq!(fit_name_col(100., false, 1000., 20.), 152., "100 + 16 + 8 + 16 + 12");
        assert_eq!(fit_name_col(100., true, 1000., 20.), 176., "with the checkbox");
        // a narrow pane: the fitted width is held by the room of the others
        assert_eq!(fit_name_col(210., false, 400., 20.), 262., "210 + 52 = 262, inside content - 20 - gutter - 60 = 300");
        assert_eq!(fit_name_col(0., false, 200., 20.), 120., "never narrower than the drag floor");
        assert_eq!(name_fit_most(1000., 20.), 900.);
    }

    #[test]
    fn the_type_column_is_a_share_in_search_and_stored_elsewhere() {
        assert_eq!(type_col_w(false, 150., 1000., 20.), 150.);
        // free = 1000 - (150+100+40) - 20 = 690; 0.45 of it = 310.5
        assert_eq!(type_col_w(true, 150., 1000., 20.), 310.5);
        assert_eq!(type_col_w(true, 150., 300., 20.), 160., "narrow: clamped to the floor");
        assert_eq!(type_col_w(true, 150., 3000., 20.), 460., "wide: clamped to the ceiling");
    }

    #[test]
    fn the_used_and_spare_widths_add_up_to_the_pane() {
        let vis = Cols { modified: true, created: false, kind: true, size: true, tags: true, git: true, sync: false, commit: [true, false, false, false] };
        let w = STOCK_W;
        // modified 150 + created skipped + size 100 + tags 130 + git 120 + commit 240 + type 150 + props 50
        let used = used_width(&vis, &w, 150., 50.);
        assert_eq!(used, 940.);
        assert_eq!(spare_width(&vis, &w, 150., 50., 1200., 0., 24.), 32., "content - name min - strip - gutter - used");
        // 1300 - 200 - 24 - 24 - 940 = 112
        assert_eq!(spare_width(&vis, &w, 150., 50., 1300., 200., 24.), 112., "with a fixed name width the spare is measured from it");
    }

    #[test]
    fn a_header_sorts_up_when_ascending_and_down_when_descending() {
        assert_eq!(sort_icon(true, true), HeaderMark::Asc);
        assert_eq!(sort_icon(true, false), HeaderMark::Desc);
        assert_eq!(sort_icon(false, true), HeaderMark::None);
        assert_eq!(sort_icon(false, false), HeaderMark::None);
    }

    #[test]
    fn writing_a_width_into_a_group_keeps_the_other_groups() {
        let mut p = ColumnPrefs::default();
        store_col_width(&mut p, 5, 200);
        assert_eq!(p.widths[5], 200.);
        store_col_width(&mut p, 10, 99);
        assert_eq!(p.widths[10], 99.);
        store_col_width(&mut p, 12, 77);
        assert_eq!(p.widths[10], 77., "past the last commit column clamps into it");
    }
}
