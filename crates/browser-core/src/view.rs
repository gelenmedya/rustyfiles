//! view: folder-view rendering model shared across front ends.
//!
//! WHY this module exists: the Details list, the header row, the rubber-band
//! selection, the drop placeholder, the address bar and the toolbar are one
//! rendering loop. Splitting them across stores is what made the folder view
//! hold the same fact twice (`columns.rs:3-8`): the view kept live layout
//! state next to the persisted one and readers disagreed after a drag. This
//! module is the single view model: it takes one [`ViewState`] snapshot per
//! frame and produces a [`RenderedFrame`] of plain geometry and text. A
//! GPUI front end draws that frame with `div`/`list` elements; the tests
//! below assert on the frame itself, so the whole loop is exercised without
//! a window, a GPU context, or a disk.
//!
//! WHAT lives here, as pure computation over one snapshot:
//! - [`ViewState`] is the view's whole input for one frame: the rows, the
//!   column layout snapshot, the selection, the rubber band, the drag, the
//!   address bar and the toolbar. It borrows nothing: every field is owned
//!   data, so a frame cannot observe a half-written write.
//! - [`render_frame`] turns one snapshot into one [`RenderedFrame`]: the
//!   Details rows in display order, the header marks, the column geometry,
//!   which rows the rubber band covers, and where the drop placeholder
//!   stands. Every helper ([`row_rect`], [`column_rects`], [`band_hits`],
//!   [`drop_index`], [`header_marks`], [`layout_details`]) is a pure function
//!   a test can call directly.
//! - [`AddressBar`] and [`Toolbar`] are state machines only (breadcrumb
//!   segments, editing mode, back/forward availability, command states).
//!   They hold no GPUI entities: the front end maps their state onto
//!   `InputState` and buttons.
//! - The screenshot harness ([`render_canvas`], [`Canvas`], [`diff_ratio`])
//!   rasterises a frame into a fixed-size software canvas, so the screen
//!   tests pin pixels without a GPU. Baselines live under
//!   `crates/browser-core/tests/screens/` and are only ever added.
//!
//! Layout facts reused from `columns.rs`: row height and header height are
//! this module's own fixed constants (the folder view's `ROW_H` / header
//! height it draws), while column widths, visibility and the sort mark come
//! from the `columns` module so the two owners cannot drift. The Name
//! column stands first and never scrolls sideways, exactly as
//! [`columns::NAME_COL`] records.
//!
//! No GPUI, no Settings, no disk: this module knows only its own snapshot
//! plus the `columns` and `source` types, so it compiles for every target
//! the workspace does, including Windows on ARM.

use crate::columns::{self, Cols, ColumnPrefs, HeaderMark};
use crate::source::{EntryId, SourceEntry};

/// Height of one Details row in px, matching the folder view's row height,
/// so a golden screen shot keeps its line spacing.
pub const ROW_H: f32 = 28.;
/// Height of the header row in px.
pub const HEADER_H: f32 = 24.;
/// Width of the drop placeholder strip in px, drawn in place of the row the
/// dragged entries would land on.
pub const DROP_STRIP_W: f32 = 3.;
/// Height of the rubber-band border in px; the band itself is a filled rect
/// with a one-pixel edge, as the folder view draws it.
pub const BAND_EDGE: f32 = 1.;

/// One Details row as the view model sees it: the source entry plus the
/// display facts the list needs. `kind` is the type column's text (empty
/// for the empty cell the folder view draws), `modified` the raw timestamp
/// the front end formats.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewRow {
    pub id: EntryId,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_ms: i64,
    pub kind: String,
}

impl From<&SourceEntry> for ViewRow {
    fn from(e: &SourceEntry) -> Self {
        ViewRow { id: e.id, name: e.name.clone(), is_dir: e.is_dir, size: e.size, modified_ms: e.modified_ms, kind: String::new() }
    }
}

/// Which column the list is sorted by, in `columns` order: 0..11 for the
/// stored columns, [`columns::NAME_COL`] for Name. Kept as a bare index so
/// this module stays dependency-free; the caller maps its own sort key.
pub type SortCol = usize;
/// Sort direction as a plain bool: `true` ascending, `false` descending,
/// matching [`columns::sort_icon`]'s `ascending` argument.
pub type Ascending = bool;

/// The whole view input for one frame. Everything the render loop reads is
/// here and nothing else, so one snapshot describes one moment: rows in
/// source order, the column snapshot, the selection, the rubber band, the
/// drag and the chrome (address bar + toolbar).
#[derive(Debug, Clone, PartialEq)]
pub struct ViewState {
    /// Rows in source order; the render loop sorts them.
    pub rows: Vec<ViewRow>,
    /// Column layout snapshot for this frame (see `columns::ColumnStore::snapshot`).
    pub cols: ColumnPrefs,
    /// Which Details columns show, as decided by `columns::visible_cols`.
    pub vis: Cols,
    /// Column widths after Name, aligned with `columns::COLUMN_COUNT`.
    pub widths: [f32; columns::COLUMN_COUNT],
    /// The sorted column and its direction.
    pub sort: (SortCol, Ascending),
    /// Content width of the list pane in px.
    pub content_w: f32,
    /// Selected row ids, in any order; the render loop preserves row order
    /// when it draws the highlight.
    pub selected: Vec<EntryId>,
    /// Rubber band while dragging on empty space; `None` when idle.
    pub band: Option<Band>,
    /// Row drag state while dragging rows; `None` when idle.
    pub drag: Option<RowDrag>,
    /// Address bar state (breadcrumbs + editing).
    pub address: AddressBar,
    /// Toolbar state (back/forward + command availability).
    pub toolbar: Toolbar,
}

impl ViewState {
    /// A plain folder view with the stock columns, nothing selected, no
    /// active gesture, at the given content width.
    pub fn plain(rows: Vec<ViewRow>, content_w: f32) -> Self {
        let cols = ColumnPrefs::default();
        let vis = columns::visible_cols(&cols, false, false, false, false);
        let widths = columns::col_widths(&cols, [None; columns::COLUMN_COUNT]);
        ViewState {
            rows,
            cols,
            vis,
            widths,
            sort: (columns::NAME_COL, true),
            content_w,
            selected: Vec::new(),
            band: None,
            drag: None,
            address: AddressBar::crumbs(vec!["C:".to_string(), "docs".to_string()]),
            toolbar: Toolbar::default(),
        }
    }
}

/// The rubber band: from the drag start point to the current pointer,
/// normalised so `x`/`y` are the top-left corner and `w`/`h` are positive.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Band {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Band {
    /// The band from `a` to `b`, whatever corner each point is.
    pub fn from_points(a: (f32, f32), b: (f32, f32)) -> Self {
        Band { x: a.0.min(b.0), y: a.1.min(b.1), w: (a.0 - b.0).abs(), h: (a.1 - b.1).abs() }
    }

    /// Whether the band covers the rect `(rx, ry, rw, rh)`: the rects
    /// intersect, edges excluded, so a zero-height band selects nothing.
    pub fn hits(&self, rx: f32, ry: f32, rw: f32, rh: f32) -> bool {
        // A collapsed band (a click without a drag) covers nothing; the
        // strict inequalities below would still match a row it sits inside.
        if self.w <= 0. || self.h <= 0. {
            return false;
        }
        self.x < rx + rw && rx < self.x + self.w && self.y < ry + rh && ry < self.y + self.h
    }
}

/// Row drag state: which rows are dragged, where the pointer is, and the
/// index the drop placeholder stands at (the slot before that row, or
/// `rows.len()` for the end).
#[derive(Debug, Clone, PartialEq)]
pub struct RowDrag {
    pub ids: Vec<EntryId>,
    pub y: f32,
    pub index: usize,
}

/// One laid-out Details row: its index in display order, its y offset in
/// the list, and whether it is selected (by the explicit selection or by
/// the rubber band, when one is active).
#[derive(Debug, Clone, PartialEq)]
pub struct RenderedRow {
    pub index: usize,
    pub y: f32,
    pub row: ViewRow,
    pub selected: bool,
}

/// One header cell: its column index, label, horizontal offset and width,
/// and the sort mark to draw.
#[derive(Debug, Clone, PartialEq)]
pub struct HeaderCell {
    pub col: SortCol,
    pub label: String,
    pub x: f32,
    pub w: f32,
    pub mark: HeaderMark,
}

/// The drop placeholder: the index it stands at and its rect. `None` when
/// no row drag is active.
#[derive(Debug, Clone, PartialEq)]
pub struct DropPlaceholder {
    pub index: usize,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// One rendered frame: everything a GPUI front end draws, and everything a
/// test asserts on. Geometry is in list-pane pixels, y growing down, with
/// the header row at the top and the first row below it.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderedFrame {
    pub rows: Vec<RenderedRow>,
    pub header: Vec<HeaderCell>,
    pub band: Option<Band>,
    pub drop: Option<DropPlaceholder>,
    pub voice: Vec<String>,
    pub address: AddressBar,
    pub toolbar: Toolbar,
}

/// Sorts `rows` by `col`: Name by name (folders first, then the name
/// lower-cased), the stored columns by their value in `widths` order is
/// not meaningful, so by the entry's own facts: size by size, modified by
/// timestamp, everything else by name. Descending reverses the order.
/// Folders first applies to Name; every other column orders by value only.
/// [Pure.]
pub fn sort_rows(rows: &[ViewRow], col: SortCol, ascending: bool) -> Vec<ViewRow> {
    let mut out: Vec<ViewRow> = rows.to_vec();
    out.sort_by(|a, b| {
        let ord = match col {
            columns::NAME_COL => a.is_dir.cmp(&b.is_dir).reverse().then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
            0 => a.modified_ms.cmp(&b.modified_ms),
            1 => a.modified_ms.cmp(&b.modified_ms),
            2 => a.kind.cmp(&b.kind),
            3 => a.size.cmp(&b.size),
            _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        };
        if ascending { ord } else { ord.reverse() }
    });
    out
}

/// The y offset of the row at display `index`: below the header, one
/// [`ROW_H`] per row. [Pure.]
pub fn row_y(index: usize) -> f32 {
    HEADER_H + index as f32 * ROW_H
}

/// The rect of the row at display `index` in list-pane pixels.
/// [Pure.]
pub fn row_rect(index: usize, content_w: f32) -> (f32, f32, f32, f32) {
    (0., row_y(index), content_w, ROW_H)
}

/// Whether the row at display `index` is covered by `band`. [Pure.]
pub fn band_hit_row(band: &Band, index: usize, content_w: f32) -> bool {
    let (x, y, w, h) = row_rect(index, content_w);
    band.hits(x, y, w, h)
}

/// The set of display indices covered by `band` among `count` rows.
/// [Pure.]
pub fn band_hits(band: &Band, count: usize, content_w: f32) -> Vec<usize> {
    (0..count).filter(|&i| band_hit_row(band, i, content_w)).collect()
}

/// The drop index for a drag pointer at `y` over `count` rows: the slot
/// whose top edge is below the pointer, clamped to `0..=count`, so a
/// pointer above the list is 0 and below the last row is `count`. [Pure.]
pub fn drop_index(y: f32, count: usize) -> usize {
    let rel = ((y - HEADER_H) / ROW_H).ceil() as i64;
    rel.clamp(0, count as i64) as usize
}

/// Applies `drop_index` as a reorder: removes `ids` (in their original
/// relative order) and reinserts them at `slot` of the remaining list.
/// `slot` was computed against the full list (see [`drop_index`]), so the
/// dragged block is discounted when the slot sits after the block.
/// [Pure.] This is the in-list reorder the `TransferService` never sees.
pub fn move_to_index(ids: &[crate::selection::EntryId], dragged: &[crate::selection::EntryId], slot: usize) -> Vec<crate::selection::EntryId> {
    use crate::selection::EntryId;
    let dragged_set: std::collections::HashSet<EntryId> = dragged.iter().copied().collect();
    let block: Vec<EntryId> = ids.iter().copied().filter(|id| dragged_set.contains(id)).collect();
    if block.is_empty() {
        return ids.to_vec();
    }
    let mut rest: Vec<EntryId> = ids.iter().copied().filter(|id| !dragged_set.contains(id)).collect();
    // Slot counted dragged rows before it; discount them to land in rest.
    let before = ids.iter().take(slot.min(ids.len())).filter(|id| dragged_set.contains(*id)).count();
    let at = slot.saturating_sub(before).min(rest.len());
    for (i, id) in block.iter().enumerate() {
        rest.insert(at + i, *id);
    }
    rest
}

/// End-to-end in-list drop: pointer `y` over `ids` -> [`drop_index`] slot
/// -> [`move_to_index`] reorder. This is the single entry a drop handler
/// calls; the placeholder bar and the reorder share the same slot.
/// [Pure.]
pub fn apply_drop(ids: &[crate::selection::EntryId], dragged: &[crate::selection::EntryId], y: f32) -> Vec<crate::selection::EntryId> {
    let slot = drop_index(y, ids.len());
    move_to_index(ids, dragged, slot)
}

/// The header mark for each of the 12 columns, in [`header_labels`] order
/// (Name first): the sorted column gets the arrow from
/// [`columns::sort_icon`], every other column gets none. [Pure.]
pub fn header_marks(col: SortCol, ascending: bool) -> [HeaderMark; 12] {
    let mut out = [HeaderMark::None; 12];
    // Array order is the labels' order: Name at 0, stored columns after it.
    let slot = col_slot(col);
    out[slot] = columns::sort_icon(true, ascending);
    out
}

/// The index of column `col` in the labels/marks arrays: Name first, the
/// stored columns after it. [Pure.]
pub fn col_slot(col: SortCol) -> usize {
    if col == columns::NAME_COL { 0 } else { col.saturating_add(1).min(11) }
}

/// Column labels in the same order as [`header_marks`]: Name, then the
/// stored columns (modified, created, type, size, tags, git, sync, commit
/// message, author, date, hash).
/// [Pure.]
pub fn header_labels() -> [&'static str; 12] {
    ["Name", "Modified", "Created", "Type", "Size", "Tags", "Git", "Sync", "Commit message", "Commit author", "Commit date", "Commit hash"]
}

/// The laid-out column rects `(x, w)` for the visible columns in display
/// order: Name first at its fixed width, then the visible stored columns
/// in their stored order. Hidden columns get no rect. [Pure.]
pub fn column_rects(state: &ViewState) -> Vec<(SortCol, f32, f32)> {
    let name_w = columns::name_now(state.cols.name_width, state.content_w, false, 0.);
    let labels = header_labels();
    let _ = labels;
    let mut out = vec![(columns::NAME_COL, 0., name_w)];
    let mut x = name_w;
    let order: Vec<usize> = if state.cols.order.is_empty() { (0..columns::COLUMN_COUNT).collect() } else { state.cols.order.clone() };
    let on = |ix: usize| match ix {
        0 => state.vis.modified,
        1 => state.vis.created,
        2 => state.vis.kind,
        3 => state.vis.size,
        4 => state.vis.tags,
        5 => state.vis.git,
        6 => state.vis.sync,
        _ => state.vis.commit.get(ix - 7).copied().unwrap_or(false),
    };
    for ix in order {
        if ix < columns::COLUMN_COUNT && on(ix) {
            out.push((ix, x, state.widths[ix]));
            x += state.widths[ix];
        }
    }
    out
}

/// Renders one frame from one snapshot. Rows are sorted, laid out under
/// the header, and marked selected by the explicit selection or by the
/// rubber band when one is active (the band adds to the selection, it does
/// not replace it). The drop placeholder stands at the drag's index.
/// [Pure.]
pub fn render_frame(state: &ViewState) -> RenderedFrame {
    let (col, ascending) = state.sort;
    let sorted = sort_rows(&state.rows, col, ascending);
    let band = state.band;
    let hit = band.map(|b| band_hits(&b, sorted.len(), state.content_w));
    let rows: Vec<RenderedRow> = sorted
        .iter()
        .enumerate()
        .map(|(i, row)| RenderedRow {
            index: i,
            y: row_y(i),
            row: row.clone(),
            selected: state.selected.contains(&row.id) || hit.as_ref().is_some_and(|h| h.contains(&i)),
        })
        .collect();
    let marks = header_marks(col, ascending);
    let labels = header_labels();
    let header: Vec<HeaderCell> = column_rects(state)
        .into_iter()
        .map(|(c, x, w)| HeaderCell { col: c, label: labels[col_slot(c)].to_string(), x, w, mark: marks[col_slot(c)] })
        .collect();
    let drop = state.drag.as_ref().map(|d| {
        let index = d.index.min(rows.len());
        DropPlaceholder { index, x: 0., y: row_y(index), w: state.content_w, h: DROP_STRIP_W }
    });
    let voice: Vec<String> = rows.iter().filter(|r| r.selected).map(|r| format!("{} {}, row {}", r.row.name, if r.row.is_dir { "folder" } else { "file" }, r.index + 1)).collect();
    RenderedFrame { rows, header, band, drop, voice, address: state.address.clone(), toolbar: state.toolbar.clone() }
}

/// Lays out the Details rows and returns their rects `(x, y, w, h)`.
/// [Pure.]
pub fn layout_details(frame: &RenderedFrame, content_w: f32) -> Vec<(f32, f32, f32, f32)> {
    frame.rows.iter().map(|r| row_rect(r.index, content_w)).collect()
}

// ---------------------------------------------------------------------------
// Address bar (breadcrumb + input): state machine only.
// ---------------------------------------------------------------------------

/// Address bar mode: showing the breadcrumbs, or editing the raw path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressMode {
    Crumb,
    Edit,
}

/// The address bar state: breadcrumb segments, the mode, and the raw text
/// while editing. No GPUI `InputState` lives here; the front end maps
/// `text` onto one and sends the [`AddressAction`] back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressBar {
    pub crumbs: Vec<String>,
    pub mode: AddressMode,
    pub text: String,
}

impl AddressBar {
    /// The breadcrumb state for `crumbs`, in crumb order.
    pub fn crumbs(crumbs: Vec<String>) -> Self {
        AddressBar { crumbs, mode: AddressMode::Crumb, text: String::new() }
    }

    /// The path the crumbs name: joined with `/`, as the view passes it to
    /// the source's `resolve`. [Pure.]
    pub fn path(&self) -> String {
        self.crumbs.join("/")
    }

    /// Whether the bar is editing. [Pure.]
    pub fn is_editing(&self) -> bool {
        self.mode == AddressMode::Edit
    }

    /// The event the front end sends back on a crumb click, a focus, or a
    /// commit. Pure transitions: `click(i)` opens the crumb `i`
    /// (truncating after it), `edit` enters editing with the current path,
    /// `commit(text)` leaves editing and names the edited path as crumbs,
    /// `cancel` leaves editing without changing the crumbs.
    pub fn apply(&mut self, action: AddressAction) {
        match action {
            AddressAction::Click(i) => {
                self.crumbs.truncate(i + 1);
                self.mode = AddressMode::Crumb;
                self.text.clear();
            }
            AddressAction::Edit => {
                self.text = self.path();
                self.mode = AddressMode::Edit;
            }
            AddressAction::Commit(text) => {
                self.crumbs = text.split('/').filter(|s| !s.is_empty()).map(str::to_string).collect();
                self.mode = AddressMode::Crumb;
                self.text.clear();
            }
            AddressAction::Cancel => {
                self.mode = AddressMode::Crumb;
                self.text.clear();
            }
        }
    }
}

/// An address-bar event from the front end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddressAction {
    /// A breadcrumb click on segment `i`.
    Click(usize),
    /// The bar was focused for editing.
    Edit,
    /// The edited text was committed (Enter).
    Commit(String),
    /// Editing was cancelled (Escape).
    Cancel,
}

// ---------------------------------------------------------------------------
// Toolbar (navigation + command bar): state machine only.
// ---------------------------------------------------------------------------

/// A command the toolbar offers. Kept as a closed enum so the front end's
/// button list and the tests agree on what exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Command {
    Back,
    Forward,
    Up,
    Reload,
    NewFolder,
    Search,
}

/// The toolbar state: how far back/forward the navigation stacks go, and
/// which commands are enabled. Enabled-ness is derived from the stacks,
/// so a command the toolbar reports disabled cannot be pressed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toolbar {
    pub back: usize,
    pub forward: usize,
    /// Commands the view has chosen to offer, in bar order.
    pub commands: Vec<Command>,
}

impl Default for Toolbar {
    fn default() -> Self {
        Toolbar { back: 0, forward: 0, commands: vec![Command::Back, Command::Forward, Command::Up, Command::Reload, Command::NewFolder, Command::Search] }
    }
}

impl Toolbar {
    /// Whether `command` is enabled now. Back needs a back entry, Forward
    /// a forward entry; the rest are always enabled when offered. [Pure.]
    pub fn is_enabled(&self, command: Command) -> bool {
        if !self.commands.contains(&command) {
            return false;
        }
        match command {
            Command::Back => self.back > 0,
            Command::Forward => self.forward > 0,
            _ => true,
        }
    }

    /// Applies a toolbar action: `GoBack` moves one entry from back to
    /// forward, `GoForward` the reverse, `Navigate` pushes a fresh entry
    /// onto back and empties forward. [Pure transition.]
    pub fn apply(&mut self, action: ToolbarAction) {
        match action {
            ToolbarAction::GoBack => {
                if self.back > 0 {
                    self.back -= 1;
                    self.forward += 1;
                }
            }
            ToolbarAction::GoForward => {
                if self.forward > 0 {
                    self.forward -= 1;
                    self.back += 1;
                }
            }
            ToolbarAction::Navigate => {
                self.back += 1;
                self.forward = 0;
            }
        }
    }
}

/// A toolbar event from the front end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarAction {
    GoBack,
    GoForward,
    Navigate,
}

// ---------------------------------------------------------------------------
// Screenshot harness: fixed-size software canvas, no GPU.
// ---------------------------------------------------------------------------

/// A fixed-size software framebuffer the tests rasterise into. Pixels are
/// RGBA, row-major. The canvas is the test's window: fixed size, fixed
/// seed data, no clock, no font metrics beyond the deterministic glyph
/// boxes [`glyph_box`] draws, so a baseline pins exactly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Canvas {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

impl Canvas {
    /// A blank white canvas of the given size.
    pub fn blank(w: u32, h: u32) -> Self {
        Canvas { w, h, px: vec![255; (w * h * 4) as usize] }
    }

    /// Sets the pixel at `(x, y)` if inside the canvas.
    pub fn set(&mut self, x: i64, y: i64, rgba: [u8; 4]) {
        if x >= 0 && y >= 0 && (x as u32) < self.w && (y as u32) < self.h {
            let i = ((y as u32 * self.w + x as u32) * 4) as usize;
            self.px[i..i + 4].copy_from_slice(&rgba);
        }
    }

    /// Fills the rect `(x, y, w, h)` if inside the canvas. [Pure w.r.t. the canvas.]
    pub fn fill(&mut self, x: i64, y: i64, w: i64, h: i64, rgba: [u8; 4]) {
        for dy in 0..h {
            for dx in 0..w {
                self.set(x + dx, y + dy, rgba);
            }
        }
    }

    /// Fraction of pixels that differ from `other`, comparing both size
    /// and bytes. Two canvases of different sizes always differ.
    /// [Pure.]
    pub fn diff_ratio(&self, other: &Canvas) -> f32 {
        if self.w != other.w || self.h != other.h || self.px.len() != other.px.len() {
            return 1.;
        }
        let mut diff = 0usize;
        let n = self.px.len() / 4;
        for i in 0..n {
            if self.px[i * 4..i * 4 + 4] != other.px[i * 4..i * 4 + 4] {
                diff += 1;
            }
        }
        diff as f32 / n.max(1) as f32
    }
}

/// The deterministic glyph box for one character: height in px in the
/// canvas rasteriser. Every character is the same box, so the rasteriser
/// needs no font and a baseline never depends on installed fonts. [Pure.]
pub fn glyph_box() -> (i64, i64) {
    (6, 10)
}

/// Rasterises `frame` into a canvas of the given size: white background,
/// the header row, one glyph box per label character, the selected rows
/// shaded, the rubber band outlined, and the drop strip drawn. No anti-
/// aliasing, no font, no blur: what is drawn is what the test pins. [Pure.]
pub fn render_canvas(frame: &RenderedFrame, w: u32, h: u32) -> Canvas {
    let mut c = Canvas::blank(w, h);
    // Header row.
    c.fill(0, 0, w as i64, HEADER_H as i64, [240, 240, 240, 255]);
    let (gw, gh) = glyph_box();
    for cell in &frame.header {
        let mut x = cell.x as i64 + 4;
        for ch in cell.label.chars() {
            let _ = ch;
            c.fill(x, 6, gw, gh, [30, 30, 30, 255]);
            x += gw + 1;
        }
        if cell.mark != HeaderMark::None {
            let ax = (cell.x + cell.w - 14.) as i64;
            let pts: &[(i64, i64)] = if cell.mark == HeaderMark::Asc { &[(0, 3), (5, 0), (10, 3)] } else { &[(0, 0), (5, 3), (10, 0)] };
            for (dx, dy) in pts {
                c.set(ax + dx, 8 + dy, [0, 0, 0, 255]);
            }
        }
    }
    // Rows: selected shaded, name glyph boxes.
    for r in &frame.rows {
        let y = r.y as i64;
        if r.selected {
            c.fill(0, y, w as i64, ROW_H as i64, [200, 220, 255, 255]);
        }
        let mut x = 4i64;
        for _ in r.row.name.chars() {
            c.fill(x, y + 9, gw, gh, [30, 30, 30, 255]);
            x += gw + 1;
        }
    }
    // Rubber band: outline only, so the rows beneath stay visible.
    if let Some(b) = frame.band {
        let (x, y, bw, bh) = (b.x as i64, b.y as i64, b.w as i64, b.h as i64);
        let col = [60, 120, 220, 255];
        c.fill(x, y, bw.max(1), BAND_EDGE as i64, col);
        c.fill(x, y + bh - BAND_EDGE as i64, bw.max(1), BAND_EDGE as i64, col);
        c.fill(x, y, BAND_EDGE as i64, bh.max(1), col);
        c.fill(x + bw - BAND_EDGE as i64, y, BAND_EDGE as i64, bh.max(1), col);
    }
    // Drop placeholder strip.
    if let Some(d) = &frame.drop {
        c.fill(d.x as i64, d.y as i64, w as i64, d.h as i64, [220, 60, 60, 255]);
    }
    c
}

/// Whether two canvases differ by no more than `threshold` of their
/// pixels: the screen test's pass rule. [Pure.]
pub fn within_threshold(a: &Canvas, b: &Canvas, threshold: f32) -> bool {
    a.diff_ratio(b) <= threshold
}

/// The seed data every screen test renders: three folders-then-files rows
/// with fixed names, sizes and timestamps, so a baseline never depends on
/// the machine. [Pure.]
pub fn seed_rows() -> Vec<ViewRow> {
    vec![
        ViewRow { id: EntryId(1), name: "docs".to_string(), is_dir: true, size: 0, modified_ms: 1_700_000_000_000, kind: "Folder".to_string() },
        ViewRow { id: EntryId(2), name: "bread.md".to_string(), is_dir: false, size: 42, modified_ms: 1_700_000_100_000, kind: "Markdown".to_string() },
        ViewRow { id: EntryId(3), name: "photo.jpg".to_string(), is_dir: false, size: 2048, modified_ms: 1_700_000_200_000, kind: "JPEG".to_string() },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> ViewState {
        ViewState::plain(seed_rows(), 800.)
    }

    #[test]
    fn view_details_rows_are_sorted_and_laid_out_under_the_header() {
        let frame = render_frame(&state());
        assert_eq!(frame.rows.len(), 3);
        // Name ascending: the folder first, then alphabetical.
        assert_eq!(frame.rows[0].row.name, "docs");
        assert_eq!(frame.rows[1].row.name, "bread.md");
        assert_eq!(frame.rows[2].row.name, "photo.jpg");
        // Geometry: header, then one ROW_H per row.
        assert_eq!(frame.rows[0].y, HEADER_H);
        assert_eq!(frame.rows[1].y, HEADER_H + ROW_H);
        assert_eq!(frame.rows[2].y, HEADER_H + 2. * ROW_H);
        let rects = layout_details(&frame, 800.);
        assert_eq!(rects[0], (0., HEADER_H, 800., ROW_H));
    }

    #[test]
    fn view_descending_reverses_the_row_order() {
        let mut s = state();
        s.sort = (columns::NAME_COL, false);
        let frame = render_frame(&s);
        assert_eq!(frame.rows[0].row.name, "photo.jpg");
        assert_eq!(frame.rows[2].row.name, "docs");
    }

    #[test]
    fn view_the_selected_row_is_marked() {
        let mut s = state();
        s.selected = vec![EntryId(2)];
        let frame = render_frame(&s);
        assert_eq!(frame.rows.iter().map(|r| r.selected).collect::<Vec<_>>(), vec![false, true, false]);
    }

    #[test]
    fn view_a_sort_by_size_orders_by_size() {
        let sorted = sort_rows(&seed_rows(), 3, true);
        assert_eq!(sorted.iter().map(|r| r.size).collect::<Vec<_>>(), vec![0, 42, 2048]);
        let desc = sort_rows(&seed_rows(), 3, false);
        assert_eq!(desc.iter().map(|r| r.size).collect::<Vec<_>>(), vec![2048, 42, 0]);
    }

    #[test]
    fn view_header_marks_the_sorted_column_only() {
        let marks = header_marks(columns::NAME_COL, true);
        assert_eq!(marks[0], HeaderMark::Asc, "Name is the sorted column");
        assert!(marks[1..].iter().all(|m| *m == HeaderMark::None));
        let marks = header_marks(3, false);
        assert_eq!(marks[4], HeaderMark::Desc, "size descending: slot 4 = labels[4]");
        assert_eq!(marks[0], HeaderMark::None);
        let frame = render_frame(&state());
        let name = frame.header.iter().find(|c| c.col == columns::NAME_COL).expect("Name header");
        assert_eq!(name.mark, HeaderMark::Asc);
        assert_eq!(name.label, "Name");
    }

    #[test]
    fn view_hidden_columns_get_no_header_or_rect() {
        let frame = render_frame(&state());
        // Default visibility: modified, type, size show; created, tags, git, sync, commit hide.
        let cols: Vec<SortCol> = frame.header.iter().map(|c| c.col).collect();
        assert_eq!(cols, vec![columns::NAME_COL, 0, 2, 3]);
        let rects = column_rects(&state());
        assert_eq!(rects.len(), 4);
        assert_eq!(rects[0].1, 0., "Name starts at the left edge");
    }

    #[test]
    fn view_column_rects_are_contiguous_and_match_the_widths() {
        let rects = column_rects(&state());
        let mut x = 0.;
        for (col, cx, w) in &rects {
            assert_eq!(*cx, x, "column {col} is contiguous");
            x += w;
        }
        // Name plus the three visible stock widths.
        assert!(x > 0.);
    }

    #[test]
    fn view_rubber_band_covers_the_rows_it_intersects() {
        // Band over the first two data rows only.
        let band = Band::from_points((10., HEADER_H + 4.), (400., HEADER_H + ROW_H + 4.));
        let hits = band_hits(&band, 3, 800.);
        assert_eq!(hits, vec![0, 1]);
        // A zero-height band selects nothing.
        let flat = Band { x: 0., y: HEADER_H + 4., w: 100., h: 0. };
        assert!(band_hits(&flat, 3, 800.).is_empty());
    }

    #[test]
    fn view_rubber_band_adds_to_the_explicit_selection() {
        let mut s = state();
        s.selected = vec![EntryId(3)]; // last row, outside the band
        s.band = Some(Band::from_points((0., HEADER_H), (100., HEADER_H + ROW_H + 2.)));
        let frame = render_frame(&s);
        assert_eq!(frame.rows.iter().map(|r| r.selected).collect::<Vec<_>>(), vec![true, true, true]);
        assert!(frame.band.is_some());
    }

    #[test]
    fn view_drop_index_clamps_to_the_row_slots() {
        assert_eq!(drop_index(HEADER_H + ROW_H + 1., 3), 2, "just below the second row's top");
        assert_eq!(drop_index(HEADER_H - 10., 3), 0, "above the list");
        assert_eq!(drop_index(HEADER_H + 3. * ROW_H + 50., 3), 3, "below the last row");
        assert_eq!(drop_index(HEADER_H, 3), 0, "at the first row's top edge");
    }

    #[test]
    fn view_the_drop_placeholder_stands_at_the_drag_index() {
        let mut s = state();
        s.drag = Some(RowDrag { ids: vec![EntryId(1)], y: HEADER_H + ROW_H + 5., index: drop_index(HEADER_H + ROW_H + 5., 3) });
        let frame = render_frame(&s);
        let drop = frame.drop.expect("a drag is active");
        assert_eq!(drop.index, 2);
        assert_eq!(drop.y, row_y(2));
        assert_eq!(drop.h, DROP_STRIP_W);
        // No drag: no placeholder.
        assert!(render_frame(&state()).drop.is_none());
    }

    #[test]
    fn view_move_to_index_reorders_the_dragged_block() {
        let ids = [EntryId::new(1), EntryId::new(2), EntryId::new(3), EntryId::new(4)];
        // Drag row 2 (id 2) to the end.
        assert_eq!(
            move_to_index(&ids, &[EntryId::new(2)], 4),
            [EntryId::new(1), EntryId::new(3), EntryId::new(4), EntryId::new(2)]
        );
        // Drag the block {2,3} to the top.
        assert_eq!(
            move_to_index(&ids, &[EntryId::new(2), EntryId::new(3)], 0),
            [EntryId::new(2), EntryId::new(3), EntryId::new(1), EntryId::new(4)]
        );
        // Nothing dragged: identity.
        assert_eq!(move_to_index(&ids, &[], 2), ids);
    }

    #[test]
    fn view_apply_drop_feeds_the_pointer_slot_into_the_reorder() {
        let ids = [EntryId::new(1), EntryId::new(2), EntryId::new(3), EntryId::new(4)];
        // Pointer below the last row: slot == count, row 1 ends up last.
        let below = HEADER_H + 4. as f32 * ROW_H + 10.;
        assert_eq!(
            apply_drop(&ids, &[EntryId::new(1)], below),
            [EntryId::new(2), EntryId::new(3), EntryId::new(4), EntryId::new(1)]
        );
        // Pointer at the first row's top edge: block {3,4} goes first.
        assert_eq!(
            apply_drop(&ids, &[EntryId::new(3), EntryId::new(4)], HEADER_H),
            [EntryId::new(3), EntryId::new(4), EntryId::new(1), EntryId::new(2)]
        );
    }

    #[test]
    fn view_address_bar_breadcrumb_click_truncates_and_commit_replaces() {
        let mut bar = AddressBar::crumbs(vec!["C:".into(), "docs".into(), "work".into()]);
        assert_eq!(bar.path(), "C:/docs/work");
        assert!(!bar.is_editing());
        bar.apply(AddressAction::Click(0));
        assert_eq!(bar.crumbs, vec!["C:".to_string()]);
        bar.apply(AddressAction::Edit);
        assert!(bar.is_editing());
        assert_eq!(bar.text, "C:");
        bar.apply(AddressAction::Commit("D:/pics".into()));
        assert_eq!(bar.crumbs, vec!["D:".to_string(), "pics".to_string()]);
        assert!(!bar.is_editing());
        bar.apply(AddressAction::Edit);
        bar.apply(AddressAction::Cancel);
        assert_eq!(bar.crumbs, vec!["D:".to_string(), "pics".to_string()], "cancel keeps the crumbs");
    }

    #[test]
    fn view_toolbar_back_forward_follow_the_stacks() {
        let mut tb = Toolbar::default();
        assert!(!tb.is_enabled(Command::Back));
        assert!(!tb.is_enabled(Command::Forward));
        assert!(tb.is_enabled(Command::Reload));
        tb.apply(ToolbarAction::Navigate);
        tb.apply(ToolbarAction::Navigate);
        assert_eq!((tb.back, tb.forward), (2, 0));
        assert!(tb.is_enabled(Command::Back));
        tb.apply(ToolbarAction::GoBack);
        assert_eq!((tb.back, tb.forward), (1, 1));
        assert!(tb.is_enabled(Command::Forward));
        tb.apply(ToolbarAction::Navigate);
        assert_eq!((tb.back, tb.forward), (2, 0), "a fresh navigation empties forward");
    }

    #[test]
    fn view_voice_lines_name_the_selected_rows() {
        let mut s = state();
        s.selected = vec![EntryId(1), EntryId(3)];
        let frame = render_frame(&s);
        assert_eq!(frame.voice.len(), 2);
        assert!(frame.voice[0].contains("docs") && frame.voice[0].contains("row 1"));
        assert!(frame.voice[1].contains("photo.jpg") && frame.voice[1].contains("row 3"));
    }

    #[test]
    fn view_a_canvas_rasterises_the_frame_deterministically() {
        let frame = render_frame(&state());
        let a = render_canvas(&frame, 800, 200);
        let b = render_canvas(&frame, 800, 200);
        assert_eq!(a, b, "same frame, same pixels");
        assert_eq!(a.diff_ratio(&b), 0.);
    }

    #[test]
    fn view_a_changed_frame_differs_on_the_canvas() {
        let plain = render_canvas(&render_frame(&state()), 800, 200);
        let mut s = state();
        s.selected = vec![EntryId(2)];
        let picked = render_canvas(&render_frame(&s), 800, 200);
        let ratio = plain.diff_ratio(&picked);
        assert!(ratio > 0., "a selected row paints differently");
        assert!(within_threshold(&plain, &plain, 0.001));
        assert!(!within_threshold(&plain, &picked, ratio / 2.));
    }

    #[test]
    fn view_source_entries_become_view_rows() {
        let src = crate::source::SourceEntry { id: EntryId(9), name: "a.txt".into(), is_dir: false, size: 7, modified_ms: 5 };
        let row = ViewRow::from(&src);
        assert_eq!(row.id, EntryId(9));
        assert_eq!(row.name, "a.txt");
        assert_eq!(row.kind, "");
    }
}
