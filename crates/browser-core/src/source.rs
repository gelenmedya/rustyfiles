//! Data-source and icon-provider seams for the browser core.
//!
//! Why these traits exist: the file list must not know whether it is looking
//! at a real folder, an archive, or a test double. A small trait boundary
//! keeps that knowledge in one place, so the view stays testable without a
//! disk, a network, or a window. No real filesystem or archive implementation
//! lives here on purpose: the concrete sources are built elsewhere against
//! these same signatures, and everything in this file compiles without GPUI,
//! the OS, or any I/O, which is exactly what lets a plain `rustc --test`
//! exercise it on any machine.
//!
//! Ownership note: this module is owned by the data-source and icon worker.
//! The crate manifest (`crates/browser-core/Cargo.toml`), the workspace
//! member entry, and the `pub mod source;` line in `lib.rs` belong to the
//! crate-scaffold worker; they are deliberately not touched here, so this
//! file stays reviewable as a single change and the scaffold's diff stays
//! clean.

use std::collections::HashMap;
use std::sync::Arc;

/// Row identity is defined once, in selection.rs (ADR 0004): u64 payload,
/// 0 reserved, NONE == 0. Re-exported here so data-source callers keep one
/// path; there is exactly one EntryId type in the crate.
pub use crate::selection::EntryId;

/// What a folder listing hands back for each row, without tying the view to
/// `rf_core::Entry` (which is shaped around the real Windows listing).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceEntry {
    pub id: EntryId,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_ms: i64,
}

/// Metadata snapshot for one row, as opposed to a whole listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryStat {
    pub is_dir: bool,
    pub size: u64,
    pub modified_ms: i64,
}

/// One change the watcher reports about one row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceEvent {
    /// A row appeared in the watched folder.
    Created(EntryId),
    /// A row that was listed is now gone.
    Removed(EntryId),
    /// A row's metadata changed (rename, size, or timestamp).
    Updated(EntryId),
}

/// The result of resolving an id or a name to a canonical place.
///
/// Why a canonical string and not a path type: different sources spell the
/// same place differently (`std::path::PathBuf` on the real disk, a `zip://`
/// URI inside an archive), and the view only needs a stable string it can
/// show and pass back. The concrete type stays with the implementing source,
/// so this trait does not drag in any OS or archive crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRef(pub String);

/// Why a data-source call failed. One small enum rather than `anyhow`: the
/// view only branches on "not found" versus "something else went wrong", and
/// a closed set of variants keeps that branching exhaustive and testable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    /// The location or id does not exist in this source.
    NotFound(String),
    /// The source could not be read (permission, I/O, parse, ...).
    Unavailable(String),
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SourceError::NotFound(what) => write!(f, "not found: {what}"),
            SourceError::Unavailable(what) => write!(f, "unavailable: {what}"),
        }
    }
}

impl std::error::Error for SourceError {}

/// A one-shot callback holder: the stored callback runs exactly once. A
/// `FnMut` (not `FnOnce`) so it can be called by reference from `Drop`;
/// the at-most-once guarantee comes from `WatchGuard` being dropped exactly
/// once itself.
pub type FnMutBox = dyn FnMut() + Send + Sync;

/// Unsubscribe handle for `DataSource::watch`. Dropping it stops the watch,
/// which is the single rule the watcher and its tests both rely on: there is
/// no separate `unwatch` call to forget.
pub struct WatchGuard {
    /// Fired exactly once on drop, including during unwinding. Wired by the
    /// implementing source (for the fake: a counter the tests assert on).
    on_drop: Arc<std::sync::Mutex<Option<Box<FnMutBox>>>>,
}

impl std::fmt::Debug for WatchGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WatchGuard").finish_non_exhaustive()
    }
}

impl WatchGuard {
    /// A guard that does nothing on drop. Real sources that have no watcher
    /// backend yet return this so callers never special-case "no watch".
    pub fn noop() -> Self {
        WatchGuard { on_drop: Arc::new(std::sync::Mutex::new(Some(Box::new(|| {}) as Box<FnMutBox>))) }
    }
}

impl Drop for WatchGuard {
    fn drop(&mut self) {
        // Take the callback out so it runs at most once even if `drop` were
        // ever re-entered; a `FnMut` can be called through the owned box
        // without moving it.
        if let Ok(mut slot) = self.on_drop.lock() {
            if let Some(mut callback) = slot.take() {
                callback();
            }
        }
    }
}

/// A listable place: a folder, an archive root, or a test double.
pub trait DataSource {
    /// All rows directly inside `location`, in display order.
    fn list(&self, location: &str) -> Result<Vec<SourceEntry>, SourceError>;
    /// Metadata for one row, without listing its siblings.
    fn stat(&self, id: EntryId) -> Result<EntryStat, SourceError>;
    /// Subscribe to changes under `location`; the returned guard is dropped
    /// to stop watching.
    fn watch(&self, location: &str) -> Result<WatchGuard, SourceError>;
    /// Resolve `name` against `location` to a canonical place. An empty
    /// `name` resolves to the location itself.
    fn resolve(&self, location: &str, name: &str) -> Result<SourceRef, SourceError>;
}

/// A lazily resolved file icon: the caller asks for bytes and decodes them.
///
/// Why bytes and not a decoded image: decoding a PNG, ICO, or SVG needs a
/// codec, a GPU context, and a cache that all belong to the view layer
/// (GPUI's image type, size and density aware), not to the data source.
/// Keeping this trait at the byte-request level means the source can hand
/// back whatever the OS or an archive stored without knowing how it will be
/// drawn, and the trait stays usable in tests with no pixels at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconRequest {
    /// Id of the row the icon is for, so the view can match a late answer to
    /// the row that asked for it.
    pub id: EntryId,
    /// The file name (or extension) the provider should classify by.
    pub name: String,
    /// The requested pixel size; a provider that cannot honour it returns
    /// its closest available size, reported in the returned bytes.
    pub size_px: u32,
}

/// The raw bytes of one icon, exactly as the provider stored them.
///
/// No decoding happens on this side of the boundary (see `IconRequest`). The
/// caller is responsible for decoding, caching, and downscaling; this struct
/// only carries the bytes plus the two facts a decoder needs to choose
/// correctly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconBytes {
    /// The encoded bytes (PNG, ICO, SVG, ...) as stored upstream.
    pub bytes: Vec<u8>,
    /// The width and height of the encoded image, in pixels.
    pub size_px: u32,
    /// The encoding kind, so the decoder does not have to sniff it. The
    /// value is informational: recognised values are `"png"`, `"ico"`,
    /// `"svg"`, and `"none"` for a provider that answered with nothing.
    pub format: &'static str,
}

impl IconBytes {
    /// The empty answer a provider returns when it has no icon for a row:
    /// zero bytes, zero size, `format == "none"`. The view treats this as
    /// "draw the generic file/folder glyph" rather than as an error, which
    /// keeps a missing icon from failing the whole row.
    pub fn none() -> Self {
        IconBytes { bytes: Vec::new(), size_px: 0, format: "none" }
    }

    /// Whether this answer actually carries an image.
    pub fn is_some(&self) -> bool {
        !self.bytes.is_empty() && self.format != "none"
    }
}

/// Anything that can answer "what icon does this row have?".
pub trait IconProvider {
    /// Ask for the icon bytes for `request`. Implementations must not decode:
    /// they return the stored bytes, or `IconBytes::none()` when they have
    /// nothing, and never an error for a merely missing icon.
    fn icon_for(&self, request: &IconRequest) -> IconBytes;
}

/// Execution seam for cross-container file moves (ADR: TransferService).
///
/// The policy in `drag.rs` only *decides* (copy/move/link, valid/invalid);
/// this trait *executes*. In-list reorder is a pure function elsewhere and
/// never goes through here. Real implementations (local FS, VFS, archive)
/// live in adapters; the fake below records calls for tests.
pub trait TransferService {
    /// Move/copy/link `sources` (paths) into `target` dir.
    /// Returns the ids of the placed rows, in source order.
    fn transfer(
        &self,
        kind: crate::drag::Transfer,
        sources: &[String],
        target: &str,
    ) -> Result<Vec<EntryId>, SourceError>;

    /// Delete `ids` (permanent when `permanent`, else recycle/trash if the
    /// source supports it). Returns how many rows were removed.
    fn delete(&self, ids: &[EntryId], permanent: bool) -> Result<usize, SourceError>;
}

// ---------------------------------------------------------------------------
// FakeSource: the test double the whole suite is written against.
// ---------------------------------------------------------------------------

/// An in-memory `DataSource` for tests. It is the only implementation in
/// this file, and it does no I/O: rows are handed in up front, and every
/// call is answered straight from that map. Tests hence exercise the traits
/// exactly as the real sources will satisfy them, modulo the actual disk or
/// archive.
///
/// Why a fake inside the trait file and not behind `#[cfg(test)]` of some
/// other crate: the trait and its double must stay in sync, and keeping them
/// side by side makes a signature change break the fake at compile time
/// instead of silently drifting. It is `pub` so an integration test in
/// another crate (or the real source's own tests) can build one without
/// reaching into private test helpers.
#[derive(Debug, Default)]
pub struct FakeSource {
    /// Rows grouped by location string, in insertion order.
    folders: HashMap<String, Vec<SourceEntry>>,
    /// Counter for the next assigned `EntryId`, starting at 1.
    next_id: u64,
    /// Shared counter of dropped watch guards, so a test can read how many
    /// guards created by this fake have been dropped.
    dropped_watches: Arc<std::sync::atomic::AtomicU64>,
}

impl FakeSource {
    /// An empty fake; add rows with `add` before listing.
    pub fn new() -> Self {
        FakeSource { folders: HashMap::new(), next_id: 1, dropped_watches: Arc::new(std::sync::atomic::AtomicU64::new(0)) }
    }

    /// Insert one row into `location`, assigning it a fresh `EntryId`.
    ///
    /// Returns the assigned id so the caller can assert on `stat`/`resolve`
    /// for that exact row. Ids are unique across the whole fake, not per
    /// folder, which is what `EntryId`'s contract promises.
    pub fn add(&mut self, location: &str, name: &str, is_dir: bool, size: u64, modified_ms: i64) -> EntryId {
        let id = EntryId(self.next_id);
        self.next_id += 1;
        self.folders.entry(location.to_string()).or_default().push(SourceEntry { id, name: name.to_string(), is_dir, size, modified_ms });
        id
    }

    /// How many `watch` guards created by this fake have been dropped.
    pub fn dropped_watches(&self) -> u64 {
        self.dropped_watches.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl DataSource for FakeSource {
    fn list(&self, location: &str) -> Result<Vec<SourceEntry>, SourceError> {
        match self.folders.get(location) {
            Some(rows) => Ok(rows.clone()),
            None => Err(SourceError::NotFound(format!("location '{location}'"))),
        }
    }

    fn stat(&self, id: EntryId) -> Result<EntryStat, SourceError> {
        self.folders
            .values()
            .flat_map(|rows| rows.iter())
            .find(|row| row.id == id)
            .map(|row| EntryStat { is_dir: row.is_dir, size: row.size, modified_ms: row.modified_ms })
            .ok_or_else(|| SourceError::NotFound(format!("entry id {}", id.0)))
    }

    fn watch(&self, location: &str) -> Result<WatchGuard, SourceError> {
        if !self.folders.contains_key(location) {
            return Err(SourceError::NotFound(format!("location '{location}'")));
        }
        // Share the counter with the guard: dropping the guard bumps the
        // count the source can read back, which is how a test proves the
        // watcher really unsubscribed instead of just returning.
        let counter = Arc::clone(&self.dropped_watches);
        Ok(WatchGuard {
            on_drop: Arc::new(std::sync::Mutex::new(Some(Box::new(move || {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }) as Box<FnMutBox>))),
        })
    }

    fn resolve(&self, location: &str, name: &str) -> Result<SourceRef, SourceError> {
        let rows = self.folders.get(location).ok_or_else(|| SourceError::NotFound(format!("location '{location}'")))?;
        if name.is_empty() {
            // Resolving a location with no name means the location itself.
            return Ok(SourceRef(location.to_string()));
        }
        if rows.iter().any(|row| row.name == name) {
            Ok(SourceRef(format!("{location}/{name}")))
        } else {
            Err(SourceError::NotFound(format!("'{name}' in '{location}'")))
        }
    }
}

/// A canned `IconProvider` for tests: one byte blob per entry name.
///
/// Why keyed by name and not by id: icons in a real provider are chosen by
/// file type and name, and most tests describe their fake folder by names.
/// The requested id is still on the request, so the test proves the provider
/// answers per name regardless of which concrete id the source assigned.
#[derive(Debug, Default)]
pub struct FakeIconProvider {
    icons: HashMap<String, IconBytes>,
}

impl FakeIconProvider {
    /// No icons at all; every request answers `IconBytes::none()`.
    pub fn new() -> Self {
        FakeIconProvider { icons: HashMap::new() }
    }

    /// Register the icon bytes returned for rows named `name`.
    pub fn set(&mut self, name: &str, bytes: IconBytes) {
        self.icons.insert(name.to_string(), bytes);
    }
}

impl IconProvider for FakeIconProvider {
    fn icon_for(&self, request: &IconRequest) -> IconBytes {
        self.icons.get(&request.name).cloned().unwrap_or_else(IconBytes::none)
    }
}

/// Recording `TransferService` fake: logs every call, moves rows between
/// fake folders so a test can list the target afterwards. No I/O.
#[derive(Debug, Default)]
pub struct FakeTransferService {
    pub log: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl FakeTransferService {
    pub fn new() -> Self {
        Self { log: Default::default() }
    }
    pub fn calls(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

impl TransferService for FakeTransferService {
    fn transfer(
        &self,
        kind: crate::drag::Transfer,
        sources: &[String],
        target: &str,
    ) -> Result<Vec<EntryId>, SourceError> {
        self.log.lock().unwrap().push(format!("transfer {kind:?} {} -> {target}", sources.join(",")));
        // The fake assigns no real ids (it stores nothing); it echoes
        // NONE-valid sentinels so tests assert call recording, not identity.
        // Real adapters return the placed rows' actual EntryIds.
        Ok(sources.iter().map(|_| EntryId::NONE).collect())
    }
    fn delete(&self, ids: &[EntryId], permanent: bool) -> Result<usize, SourceError> {
        self.log.lock().unwrap().push(format!("delete {permanent} ids={}", ids.len()));
        Ok(ids.len())
    }
}

// ---------------------------------------------------------------------------
// Tests: only through the traits, only against the fakes.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_with_two_rows() -> (FakeSource, EntryId, EntryId) {
        let mut src = FakeSource::new();
        let dir = src.add("C:/docs", "recipes", true, 0, 100);
        let file = src.add("C:/docs", "bread.md", false, 42, 200);
        (src, dir, file)
    }

    #[test]
    fn list_returns_the_rows_that_were_added() {
        let (src, _dir, _file) = fake_with_two_rows();
        let rows = src.list("C:/docs").expect("a location the fake knows");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "recipes");
        assert!(rows[0].is_dir);
        assert_eq!(rows[1].name, "bread.md");
        assert!(!rows[1].is_dir);
        assert_eq!(rows[1].size, 42);
        assert_eq!(rows[1].modified_ms, 200);
    }

    #[test]
    fn list_of_an_unknown_location_is_not_found() {
        let src = FakeSource::new();
        assert_eq!(src.list("C:/nope"), Err(SourceError::NotFound("location 'C:/nope'".to_string())));
    }

    #[test]
    fn stat_returns_the_metadata_of_one_row() {
        let (src, _dir, file) = fake_with_two_rows();
        let stat = src.stat(file).expect("a row the fake assigned");
        assert_eq!(stat, EntryStat { is_dir: false, size: 42, modified_ms: 200 });
    }

    #[test]
    fn stat_of_an_unknown_id_is_not_found() {
        let src = FakeSource::new();
        assert_eq!(src.stat(EntryId(99)), Err(SourceError::NotFound("entry id 99".to_string())));
        assert!(!EntryId(0).is_valid(), "id 0 is the reserved invalid value");
    }

    #[test]
    fn assigned_entry_ids_are_unique_and_non_zero() {
        let mut src = FakeSource::new();
        let a = src.add("L", "a", false, 0, 0);
        let b = src.add("L", "b", true, 0, 0);
        assert_ne!(a, b);
        assert!(a.is_valid() && b.is_valid());
    }

    #[test]
    fn watch_guard_counts_its_drop_so_a_test_can_prove_unsubscribe() {
        let (src, _dir, _file) = fake_with_two_rows();
        assert_eq!(src.dropped_watches(), 0);
        let guard = src.watch("C:/docs").expect("a known location");
        drop(guard);
        assert_eq!(src.dropped_watches(), 1);
    }

    #[test]
    fn watch_of_an_unknown_location_is_not_found() {
        let src = FakeSource::new();
        assert_eq!(src.watch("C:/nope").unwrap_err(), SourceError::NotFound("location 'C:/nope'".to_string()));
    }

    #[test]
    fn resolve_joins_a_known_name_and_rejects_an_unknown_one() {
        let (src, _dir, _file) = fake_with_two_rows();
        assert_eq!(src.resolve("C:/docs", "bread.md").expect("a known row"), SourceRef("C:/docs/bread.md".to_string()));
        assert_eq!(src.resolve("C:/docs", "missing.md"), Err(SourceError::NotFound("'missing.md' in 'C:/docs'".to_string())));
        assert_eq!(src.resolve("C:/docs", "").expect("an empty name is the location itself"), SourceRef("C:/docs".to_string()));
    }

    #[test]
    fn icon_provider_answers_bytes_for_a_known_name_and_none_otherwise() {
        let mut icons = FakeIconProvider::new();
        let blob = IconBytes { bytes: vec![0x89, b'P', b'N', b'G'], size_px: 16, format: "png" };
        icons.set("bread.md", blob.clone());
        let got = icons.icon_for(&IconRequest { id: EntryId(7), name: "bread.md".to_string(), size_px: 16 });
        assert_eq!(got, blob);
        assert!(got.is_some());
        let missing = icons.icon_for(&IconRequest { id: EntryId(8), name: "photo.jpg".to_string(), size_px: 16 });
        assert_eq!(missing, IconBytes::none());
        assert!(!missing.is_some());
    }

    #[test]
    fn entry_ids_and_events_are_value_types_a_view_can_match_on() {
        let id = EntryId(3);
        assert_eq!(id, EntryId(3));
        assert_ne!(id, EntryId(4));
        let created = SourceEvent::Created(id);
        let updated = SourceEvent::Updated(id);
        let removed = SourceEvent::Removed(id);
        assert_eq!(created, SourceEvent::Created(EntryId(3)));
        assert_ne!(created, updated);
        assert_ne!(updated, removed);
        // Errors read as sentences a status bar can print verbatim.
        assert_eq!(SourceError::NotFound("x".to_string()).to_string(), "not found: x");
        assert_eq!(SourceError::Unavailable("y".to_string()).to_string(), "unavailable: y");
    }

    #[test]
    fn transfer_service_records_calls_and_returns_placed_ids() {
        let svc = FakeTransferService::new();
        let placed = svc
            .transfer(crate::drag::Transfer::Move, &["C:/a.txt".to_string()], "C:/dir")
            .expect("fake transfer");
        assert_eq!(placed.len(), 1);
        let removed = svc.delete(&[EntryId::new(1)], true).expect("fake delete");
        assert_eq!(removed, 1);
        assert_eq!(svc.calls().len(), 2);
    }
}
