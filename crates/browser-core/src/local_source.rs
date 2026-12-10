//! Real local implementations of the [`crate::source`] and [`crate::drag`] seams.
//!
//! Why std-only: `source.rs` ships fakes so the view can be tested without a
//! disk, and this file is the other side of the same traits: a plain
//! `std::fs` source a host can use with no GPUI, shell, or network dependency.
//! Three things std cannot do are deliberately left at the host boundary and
//! said so at each site: directory watching (external `notify` adapter),
//! the recycle bin (shell adapter), and a real OS drag session (GPUI host).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use crate::drag::{DragOut, Transfer};
use crate::source::{
    DataSource, EntryId, EntryStat, IconBytes, IconProvider, IconRequest, SourceEntry, SourceError,
    SourceRef, TransferService, WatchGuard,
};

// ---------------------------------------------------------------------------
// Test support: a unique temp directory per test, removed even on panic.
// Parallel tests share one temp root, so a plain fixed name would collide;
// the counter (plus pid) keeps each test in its own folder.
// ---------------------------------------------------------------------------

#[cfg(test)]
struct TempDir {
    path: PathBuf,
}

#[cfg(test)]
impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "browser-core-local-source-{}-{}-{}",
            label,
            std::process::id(),
            n
        ));
        fs::create_dir_all(&path).expect("create temp test dir");
        TempDir { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn path_str(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }
}

#[cfg(test)]
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

// ---------------------------------------------------------------------------
// Small std-only helpers shared by the implementations below.
// ---------------------------------------------------------------------------

fn modified_ms(metadata: &fs::Metadata) -> i64 {
    match metadata.modified() {
        Ok(time) => match time.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => d.as_millis() as i64,
            Err(e) => -(e.duration().as_millis() as i64),
        },
        Err(_) => 0,
    }
}

fn entry_stat(path: &Path, metadata: &fs::Metadata) -> EntryStat {
    // Follow a symlink for the reported kind/size so a link to a folder
    // behaves like the folder it points at; a dangling link falls back to
    // its own metadata rather than failing the whole listing.
    let followed = if metadata.file_type().is_symlink() { fs::metadata(path).ok() } else { None };
    let effective = followed.as_ref().unwrap_or(metadata);
    EntryStat {
        is_dir: effective.is_dir(),
        // A directory's raw length is platform bookkeeping, not a size the
        // view should show, so folders always report 0 like the fake does.
        size: if effective.is_dir() { 0 } else { effective.len() },
        modified_ms: modified_ms(effective),
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

fn remove_path(path: &Path) -> std::io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() && !metadata.file_type().is_symlink() {
        fs::remove_dir_all(path)
    } else {
        // remove_file also removes a symlink itself (never its target),
        // which is what deleting a link row must do.
        fs::remove_file(path)
    }
}

fn copy_path(src: &Path, dest: &Path) -> std::io::Result<()> {
    let metadata = fs::symlink_metadata(src)?;
    if metadata.file_type().is_symlink() {
        // Copy the target's contents: recreating the link would still point
        // at the original location, which is not what copying the row means.
        fs::copy(src, dest)?;
        return Ok(());
    }
    if metadata.is_dir() {
        fs::create_dir(dest)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            copy_path(&entry.path(), &dest.join(entry.file_name()))?;
        }
        return Ok(());
    }
    fs::copy(src, dest)?;
    Ok(())
}

fn move_path(src: &Path, dest: &Path) -> std::io::Result<()> {
    match fs::rename(src, dest) {
        Ok(()) => Ok(()),
        Err(_) => {
            // rename cannot cross volumes (and fails on some shells): fall
            // back to copy-then-delete, removing a partial copy on failure
            // so a retry is not blocked by a half-written destination.
            if let Err(e) = copy_path(src, dest) {
                let _ = remove_path(dest);
                return Err(e);
            }
            remove_path(src)
        }
    }
}

fn make_link(src: &Path, dest: &Path) -> std::io::Result<()> {
    let metadata = fs::symlink_metadata(src)?;
    if metadata.is_dir() {
        // Directories cannot be hard-linked, so a link to one is a symlink.
        make_symlink(src, dest, true)
    } else {
        // Prefer a hard link for files: same contents, and unlike a Windows
        // symlink it needs no elevation or developer mode. Fall back to a
        // symlink where hard links are unavailable (other volume, FAT, ...).
        match fs::hard_link(src, dest) {
            Ok(()) => Ok(()),
            Err(_) => make_symlink(src, dest, false),
        }
    }
}

#[cfg(windows)]
fn make_symlink(src: &Path, dest: &Path, is_dir: bool) -> std::io::Result<()> {
    if is_dir {
        std::os::windows::fs::symlink_dir(src, dest)
    } else {
        std::os::windows::fs::symlink_file(src, dest)
    }
}

#[cfg(unix)]
fn make_symlink(src: &Path, dest: &Path, _is_dir: bool) -> std::io::Result<()> {
    std::os::unix::fs::symlink(src, dest)
}

#[cfg(not(any(windows, unix)))]
fn make_symlink(src: &Path, dest: &Path, _is_dir: bool) -> std::io::Result<()> {
    let _ = (src, dest);
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "symlinks are not supported on this platform",
    ))
}

// Minimal 1x1 PNG writer (no codec crate): solid RGBA pixel, stored zlib
// block, hand-checked CRC32/Adler32. The caller decodes; see IconBytes.
fn png_1x1(rgba: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity(73);
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&1u32.to_be_bytes());
    ihdr.extend_from_slice(&1u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA, no interlace
    png_chunk(&mut out, b"IHDR", &ihdr);

    // One scanline: filter byte 0 followed by the single RGBA pixel.
    let mut raw = Vec::with_capacity(5);
    raw.push(0);
    raw.extend_from_slice(&rgba);

    // zlib stream: header, one stored (uncompressed) block, Adler32.
    let mut idat = Vec::with_capacity(raw.len() + 8);
    idat.extend_from_slice(&[0x78, 0x01, 0x01]);
    let len = raw.len() as u16;
    idat.extend_from_slice(&len.to_le_bytes());
    idat.extend_from_slice(&(!len).to_le_bytes());
    idat.extend_from_slice(&raw);
    idat.extend_from_slice(&adler32(&raw).to_be_bytes());
    png_chunk(&mut out, b"IDAT", &idat);

    png_chunk(&mut out, b"IEND", &[]);
    out
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_data = Vec::with_capacity(kind.len() + data.len());
    crc_data.extend_from_slice(kind);
    crc_data.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_data).to_be_bytes());
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn adler32(bytes: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in bytes {
        a = (a + u32::from(byte)) % MOD;
        b = (b + a) % MOD;
    }
    (b << 16) | a
}

// ---------------------------------------------------------------------------
// LocalSource: a real folder as a DataSource.
// ---------------------------------------------------------------------------

/// A `DataSource` over a real directory tree, read with `std::fs`.
///
/// Row ids come from this source's own counter starting at 1 (`0` stays the
/// reserved `EntryId::NONE`), allocated fresh on every `list`, and the
/// id-to-path map they fill is what `stat` answers from. Interior mutability
/// because the trait takes `&self`: listing is allowed to remember its rows.
pub struct LocalSource {
    next_id: AtomicU64,
    by_id: Mutex<HashMap<EntryId, PathBuf>>,
}

impl LocalSource {
    pub fn new() -> Self {
        LocalSource { next_id: AtomicU64::new(1), by_id: Mutex::new(HashMap::new()) }
    }

    /// The real path a listed row id was allocated for, if known.
    ///
    /// Why expose it: a host that lists with this source and deletes through
    /// `LocalTransferService` bridges the two with the returned path (see
    /// `LocalTransferService::register`), since each service mints ids from
    /// its own counter.
    pub fn path_of(&self, id: EntryId) -> Option<PathBuf> {
        self.by_id.lock().unwrap().get(&id).cloned()
    }
}

// Manual Default: a derived one would start the counter at 0, which is the
// reserved invalid EntryId and must never be handed out as a real row.
impl Default for LocalSource {
    fn default() -> Self {
        Self::new()
    }
}

impl DataSource for LocalSource {
    fn list(&self, location: &str) -> Result<Vec<SourceEntry>, SourceError> {
        let root = Path::new(location);
        // Missing location is NotFound (the trait's "folder is gone"); an
        // unreadable one is Unavailable, so the view can tell them apart.
        match fs::symlink_metadata(root) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(SourceError::NotFound(format!("location '{location}'")));
            }
            Err(e) => return Err(SourceError::Unavailable(format!("location '{location}': {e}"))),
        }
        let mut paths = Vec::new();
        let read_dir =
            fs::read_dir(root).map_err(|e| SourceError::Unavailable(format!("list '{location}': {e}")))?;
        for entry in read_dir {
            let entry =
                entry.map_err(|e| SourceError::Unavailable(format!("list '{location}': {e}")))?;
            paths.push(entry.path());
        }
        // read_dir order is unspecified; sorting by name gives the stable
        // display order the trait promises (and deterministic ids per list).
        paths.sort_by_key(|path| {
            path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default()
        });
        let mut rows = Vec::with_capacity(paths.len());
        let mut allocated = Vec::with_capacity(paths.len());
        for path in paths {
            let metadata = fs::symlink_metadata(&path)
                .map_err(|e| SourceError::Unavailable(format!("stat '{}': {e}", path.display())))?;
            let stat = entry_stat(&path, &metadata);
            let id = EntryId(self.next_id.fetch_add(1, Ordering::SeqCst));
            rows.push(SourceEntry {
                id,
                name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                is_dir: stat.is_dir,
                size: stat.size,
                modified_ms: stat.modified_ms,
            });
            allocated.push((id, path));
        }
        // Register only after the whole read succeeded, so a failed list
        // leaves no half-usable ids behind.
        self.by_id.lock().unwrap().extend(allocated);
        Ok(rows)
    }

    fn stat(&self, id: EntryId) -> Result<EntryStat, SourceError> {
        let path = self
            .path_of(id)
            .ok_or_else(|| SourceError::NotFound(format!("entry id {}", id.0)))?;
        // Re-stat live rather than replaying the listing snapshot, so size
        // and time reflect the file now; a row deleted since listing reads
        // as NotFound, not as stale metadata.
        let metadata = fs::symlink_metadata(&path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                SourceError::NotFound(format!("entry id {}", id.0))
            } else {
                SourceError::Unavailable(format!("stat '{}': {e}", path.display()))
            }
        })?;
        Ok(entry_stat(&path, &metadata))
    }

    fn watch(&self, location: &str) -> Result<WatchGuard, SourceError> {
        match fs::symlink_metadata(location) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(SourceError::NotFound(format!("location '{location}'")));
            }
            Err(e) => return Err(SourceError::Unavailable(format!("location '{location}': {e}"))),
        }
        // std has no watcher and this crate takes no new dependency for one:
        // a real watch must come from an external `notify` adapter injected
        // by the host. Until then, return the noop guard the trait provides
        // so callers never special-case "no watch" and refresh by re-listing.
        Ok(WatchGuard::noop())
    }

    fn resolve(&self, location: &str, name: &str) -> Result<SourceRef, SourceError> {
        match fs::symlink_metadata(location) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(SourceError::NotFound(format!("location '{location}'")));
            }
            Err(e) => return Err(SourceError::Unavailable(format!("location '{location}': {e}"))),
        }
        if name.is_empty() {
            // Resolving a location with no name means the location itself
            // (the trait's contract, same as the fake's).
            return Ok(SourceRef(location.to_string()));
        }
        let candidate = Path::new(location).join(name);
        if fs::symlink_metadata(&candidate).is_ok() {
            Ok(SourceRef(candidate.to_string_lossy().into_owned()))
        } else {
            Err(SourceError::NotFound(format!("'{name}' in '{location}'")))
        }
    }
}

#[cfg(test)]
mod tests_local_source {
    use super::*;
    use crate::source::DataSource;

    #[test]
    fn list_reads_real_entries_and_allocates_ids_from_one() {
        let tmp = TempDir::new("source-list");
        fs::write(tmp.path().join("b.txt"), b"hello").unwrap();
        fs::create_dir(tmp.path().join("adir")).unwrap();
        fs::write(tmp.path().join("a.md"), b"# hi").unwrap();

        let src = LocalSource::new();
        let rows = src.list(&tmp.path_str()).expect("a real temp dir");

        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["a.md", "adir", "b.txt"]);
        assert_eq!(
            rows.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![EntryId::new(1), EntryId::new(2), EntryId::new(3)]
        );
        let dir = rows.iter().find(|r| r.name == "adir").unwrap();
        assert!(dir.is_dir);
        assert_eq!(dir.size, 0);
        let file = rows.iter().find(|r| r.name == "b.txt").unwrap();
        assert!(!file.is_dir);
        assert_eq!(file.size, 5);
        assert!(file.modified_ms > 0);
    }

    #[test]
    fn stat_and_resolve_answer_from_the_allocated_rows() {
        let tmp = TempDir::new("source-stat-resolve");
        fs::write(tmp.path().join("bread.md"), b"12345").unwrap();

        let src = LocalSource::new();
        let rows = src.list(&tmp.path_str()).expect("a real temp dir");
        let file = rows.iter().find(|r| r.name == "bread.md").unwrap();

        assert_eq!(
            src.stat(file.id).expect("a row this source allocated"),
            EntryStat { is_dir: false, size: 5, modified_ms: file.modified_ms }
        );
        assert_eq!(
            src.stat(EntryId::new(999)),
            Err(SourceError::NotFound("entry id 999".to_string()))
        );

        let expected = tmp.path().join("bread.md").to_string_lossy().into_owned();
        assert_eq!(src.resolve(&tmp.path_str(), "bread.md"), Ok(SourceRef(expected)));
        assert_eq!(src.resolve(&tmp.path_str(), ""), Ok(SourceRef(tmp.path_str())));
        assert_eq!(
            src.resolve(&tmp.path_str(), "missing.md"),
            Err(SourceError::NotFound(format!("'missing.md' in '{}'", tmp.path_str())))
        );
    }

    #[test]
    fn list_and_watch_of_a_missing_location_are_not_found() {
        let tmp = TempDir::new("source-watch");
        let src = LocalSource::new();

        // A real folder watches fine for now: the guard is the noop the
        // trait provides (real watching needs an external notify adapter).
        let guard = src.watch(&tmp.path_str()).expect("a real temp dir");
        drop(guard);

        let missing = tmp.path().join("nope").to_string_lossy().into_owned();
        assert_eq!(
            src.list(&missing),
            Err(SourceError::NotFound(format!("location '{missing}'")))
        );
        assert_eq!(
            src.watch(&missing).unwrap_err(),
            SourceError::NotFound(format!("location '{missing}'"))
        );
    }
}

// ---------------------------------------------------------------------------
// LocalTransferService: real copy/move/link and delete over std::fs.
// ---------------------------------------------------------------------------

/// A `TransferService` over real paths.
///
/// `transfer` mints each placed row a fresh `EntryId` from this service's
/// own counter (starting at 1) and remembers where it put it, which is what
/// `delete` resolves ids through. Ids from a `LocalSource` listing are a
/// different counter's, so a host bridges them with `register`.
pub struct LocalTransferService {
    next_id: AtomicU64,
    by_id: Mutex<HashMap<EntryId, PathBuf>>,
}

impl LocalTransferService {
    pub fn new() -> Self {
        LocalTransferService { next_id: AtomicU64::new(1), by_id: Mutex::new(HashMap::new()) }
    }

    /// Remember `path` under an existing `id` so `delete` can resolve it.
    ///
    /// Why: `transfer` only knows the rows it placed itself, but a host
    /// listing through `LocalSource` holds that source's ids; registering
    /// the listed path under the listed id makes `delete` work for those
    /// rows too, without a second counter silently minting different ids.
    pub fn register(&self, id: EntryId, path: impl AsRef<Path>) {
        self.by_id.lock().unwrap().insert(id, path.as_ref().to_path_buf());
    }
}

// Manual Default for the same reason as LocalSource: 0 must never be handed
// out as a real row id.
impl Default for LocalTransferService {
    fn default() -> Self {
        Self::new()
    }
}

impl TransferService for LocalTransferService {
    fn transfer(
        &self,
        kind: Transfer,
        sources: &[String],
        target: &str,
    ) -> Result<Vec<EntryId>, SourceError> {
        let target_path = Path::new(target);
        match fs::symlink_metadata(target_path) {
            Ok(md) if entry_stat(target_path, &md).is_dir => {}
            Ok(_) => {
                return Err(SourceError::Unavailable(format!(
                    "target is not a directory: '{target}'"
                )));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(SourceError::NotFound(format!("target '{target}'")));
            }
            Err(e) => {
                return Err(SourceError::Unavailable(format!("target '{target}': {e}")));
            }
        }

        // Validate the whole batch before mutating any file, so a bad later
        // source cannot leave a half-applied transfer behind (renames and
        // copies already done cannot be un-done here).
        let mut dests: Vec<PathBuf> = Vec::with_capacity(sources.len());
        for source in sources {
            let src = Path::new(source);
            if fs::symlink_metadata(src).is_err() {
                return Err(SourceError::NotFound(format!("source '{source}'")));
            }
            let Some(file_name) = src.file_name() else {
                return Err(SourceError::Unavailable(format!(
                    "source has no file name: '{source}'"
                )));
            };
            let dest = target_path.join(file_name);
            if same_path(src, &dest) {
                return Err(SourceError::Unavailable(format!(
                    "source and destination are the same: '{source}'"
                )));
            }
            if fs::symlink_metadata(&dest).is_ok() || dests.contains(&dest) {
                // No overwrite policy exists in the trait, so refuse rather
                // than destroy whatever already sits at the destination.
                return Err(SourceError::Unavailable(format!(
                    "destination already exists: '{}'",
                    dest.display()
                )));
            }
            dests.push(dest);
        }

        let mut placed = Vec::with_capacity(sources.len());
        for (source, dest) in sources.iter().zip(dests.iter()) {
            let src = Path::new(source);
            // Move is rename with a copy+delete fallback inside move_path;
            // Copy recurses into directories; Link prefers a hard link for
            // files and falls back to a symlink (see make_link).
            let result = match kind {
                Transfer::Copy => copy_path(src, dest),
                Transfer::Move => move_path(src, dest),
                Transfer::Link => make_link(src, dest),
            };
            result.map_err(|e| {
                SourceError::Unavailable(format!(
                    "{kind:?} '{source}' -> '{}': {e}",
                    dest.display()
                ))
            })?;
            let id = EntryId(self.next_id.fetch_add(1, Ordering::SeqCst));
            self.by_id.lock().unwrap().insert(id, dest.clone());
            placed.push(id);
        }
        Ok(placed)
    }

    fn delete(&self, ids: &[EntryId], permanent: bool) -> Result<usize, SourceError> {
        // permanent == false still deletes for real here: the recycle bin
        // needs a shell adapter (Windows IFileOperation, macOS Trash) that
        // lives outside this std-only core. A host must swap that adapter in
        // before any UI offers "recycle" instead of "delete forever".
        let _ = permanent;

        // Resolve every id before deleting any, so one unknown id cannot
        // leave the first rows deleted and the rest untouched.
        let mut seen: HashSet<EntryId> = HashSet::new();
        let mut targets: Vec<(EntryId, PathBuf)> = Vec::new();
        for id in ids {
            if !seen.insert(*id) {
                continue;
            }
            let path = self
                .by_id
                .lock()
                .unwrap()
                .get(id)
                .cloned()
                .ok_or_else(|| SourceError::NotFound(format!("entry id {}", id.0)))?;
            if fs::symlink_metadata(&path).is_err() {
                return Err(SourceError::NotFound(format!("entry id {}", id.0)));
            }
            targets.push((*id, path));
        }

        let mut removed = 0;
        for (id, path) in &targets {
            // permanent=true and the not-yet-recyclable false share the real
            // removal: remove_file for files/links, remove_dir_all for dirs.
            remove_path(path).map_err(|e| {
                SourceError::Unavailable(format!("delete '{}': {e}", path.display()))
            })?;
            self.by_id.lock().unwrap().remove(id);
            removed += 1;
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests_local_transfer {
    use super::*;
    use crate::source::TransferService;

    fn s(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn copy_places_files_and_directories_recursively() {
        let tmp = TempDir::new("transfer-copy");
        let src_dir = tmp.path().join("src");
        fs::create_dir_all(src_dir.join("sub")).unwrap();
        fs::write(src_dir.join("file.txt"), b"hello").unwrap();
        fs::write(src_dir.join("sub").join("nested.txt"), b"nested").unwrap();
        let target = tmp.path().join("dest");
        fs::create_dir(&target).unwrap();

        let svc = LocalTransferService::new();
        let ids = svc
            .transfer(Transfer::Copy, &[s(&src_dir)], &s(&target))
            .expect("copy a real directory");

        assert_eq!(ids, vec![EntryId::new(1)]);
        assert_eq!(fs::read(target.join("src").join("file.txt")).unwrap(), b"hello");
        assert_eq!(
            fs::read(target.join("src").join("sub").join("nested.txt")).unwrap(),
            b"nested"
        );
        // Copy leaves the source where it was.
        assert!(src_dir.join("file.txt").exists());
    }

    #[test]
    fn move_places_the_file_and_removes_the_source() {
        let tmp = TempDir::new("transfer-move");
        let src = tmp.path().join("a.txt");
        fs::write(&src, b"move me").unwrap();
        let target = tmp.path().join("dest");
        fs::create_dir(&target).unwrap();

        let svc = LocalTransferService::new();
        let ids = svc
            .transfer(Transfer::Move, &[s(&src)], &s(&target))
            .expect("move a real file");

        assert_eq!(ids, vec![EntryId::new(1)]);
        assert!(!src.exists());
        assert_eq!(fs::read(target.join("a.txt")).unwrap(), b"move me");
    }

    #[test]
    fn link_places_a_readable_link_to_the_file() {
        let tmp = TempDir::new("transfer-link");
        let src = tmp.path().join("a.txt");
        fs::write(&src, b"linked").unwrap();
        let target = tmp.path().join("dest");
        fs::create_dir(&target).unwrap();

        let svc = LocalTransferService::new();
        let ids = svc
            .transfer(Transfer::Link, &[s(&src)], &s(&target))
            .expect("link a real file");

        assert_eq!(ids, vec![EntryId::new(1)]);
        // Hard link or symlink (see make_link): reading the placed path
        // follows either one back to the same contents.
        assert_eq!(fs::read(target.join("a.txt")).unwrap(), b"linked");
        assert!(src.exists());
    }

    #[test]
    fn delete_removes_what_transfer_placed() {
        let tmp = TempDir::new("transfer-delete");
        let src = tmp.path().join("gone.txt");
        fs::write(&src, b"bye").unwrap();
        let target = tmp.path().join("dest");
        fs::create_dir(&target).unwrap();

        let svc = LocalTransferService::new();
        let ids = svc
            .transfer(Transfer::Copy, &[s(&src)], &s(&target))
            .expect("copy before delete");
        let placed = target.join("gone.txt");

        assert_eq!(svc.delete(&ids, true), Ok(1));
        assert!(!placed.exists());
        assert!(src.exists(), "deleting the copy must not touch the source");
        // The id is forgotten with the row, so a second delete is NotFound.
        assert_eq!(
            svc.delete(&ids, true),
            Err(SourceError::NotFound("entry id 1".to_string()))
        );

        // permanent=false currently deletes for real too (recycle bin needs
        // a shell adapter, see the delete impl).
        let other = tmp.path().join("other.txt");
        fs::write(&other, b"other").unwrap();
        svc.register(EntryId::new(42), &other);
        assert_eq!(svc.delete(&[EntryId::new(42)], false), Ok(1));
        assert!(!other.exists());
    }

    #[test]
    fn transfer_rejects_bad_sources_without_mutating_anything() {
        let tmp = TempDir::new("transfer-reject");
        let target = tmp.path().join("dest");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("keep.txt"), b"keep").unwrap();
        let src_dir = tmp.path().join("src");
        fs::create_dir(&src_dir).unwrap();
        let src = src_dir.join("keep.txt");
        fs::write(&src, b"new").unwrap();

        let svc = LocalTransferService::new();

        let missing = tmp.path().join("missing.txt");
        assert_eq!(
            svc.transfer(Transfer::Copy, &[s(&missing)], &s(&target)),
            Err(SourceError::NotFound(format!("source '{}'", s(&missing))))
        );

        let dest = target.join("keep.txt");
        assert_eq!(
            svc.transfer(Transfer::Copy, &[s(&src)], &s(&target)),
            Err(SourceError::Unavailable(format!(
                "destination already exists: '{}'",
                dest.display()
            )))
        );

        let already = target.join("already.txt");
        fs::write(&already, b"here").unwrap();
        assert_eq!(
            svc.transfer(Transfer::Move, &[s(&already)], &s(&target)),
            Err(SourceError::Unavailable(format!(
                "source and destination are the same: '{}'",
                s(&already)
            )))
        );

        // Nothing above may have changed either side.
        assert_eq!(fs::read(&dest).unwrap(), b"keep");
        assert_eq!(fs::read(&src).unwrap(), b"new");
        assert_eq!(fs::read(&already).unwrap(), b"here");
    }
}

// ---------------------------------------------------------------------------
// LocalDragOut: validated drag-out requests, no OS session from the core.
// ---------------------------------------------------------------------------

/// A `DragOut` that validates real paths and records the request, but starts
/// no OS drag session.
///
/// Why no session here: a real drag-out (Windows OLE, macOS NSDragging)
/// needs the window and platform APIs that belong to the GPUI host layer,
/// and this std-only core must not call COM or any platform drag API. The
/// host adapter reads the recorded calls (or takes the same arguments) and
/// runs the session there; until then, arriving here proves only that every
/// path exists and nothing was moved.
#[derive(Debug, Default)]
pub struct LocalDragOut {
    recorded: std::sync::Arc<std::sync::Mutex<Vec<(Vec<String>, bool)>>>,
}

impl LocalDragOut {
    pub fn new() -> Self {
        Self::default()
    }

    /// Every validated `drag_out` request, in call order: paths plus the
    /// `copy_only` flag exactly as asked.
    pub fn calls(&self) -> Vec<(Vec<String>, bool)> {
        self.recorded.lock().unwrap().clone()
    }
}

impl DragOut for LocalDragOut {
    fn drag_out(&self, paths: &[String], copy_only: bool) -> Result<(), String> {
        if paths.is_empty() {
            return Err("drag_out requires at least one path".to_string());
        }
        for path in paths {
            if path.is_empty() || fs::symlink_metadata(path).is_err() {
                return Err(format!("path does not exist: '{path}'"));
            }
        }
        // copy_only restricts the drop effect the OS session may offer
        // (copy, never move); it does not restrict which paths may be
        // dragged. A directory can be copied out perfectly well, so files
        // and folders alike pass validation, and the flag is recorded
        // verbatim for the host adapter to enforce as the allowed effect.
        // No session starts here, so nothing is moved by this call.
        self.recorded.lock().unwrap().push((paths.to_vec(), copy_only));
        Ok(())
    }
}

#[cfg(test)]
mod tests_local_drag_out {
    use super::*;
    use crate::drag::DragOut;

    fn s(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn drag_out_validates_real_paths_and_records_the_request() {
        let tmp = TempDir::new("drag-out-ok");
        let file = tmp.path().join("a.txt");
        fs::write(&file, b"hi").unwrap();
        let dir = tmp.path().join("folder");
        fs::create_dir(&dir).unwrap();

        let drag = LocalDragOut::new();
        let paths = vec![s(&file), s(&dir)];
        // copy_only=true with a directory among the paths: still valid,
        // because copy_only limits the drop effect, not the paths.
        assert_eq!(drag.drag_out(&paths, true), Ok(()));
        assert_eq!(drag.calls(), vec![(paths, true)]);
        // No OS session ran, so both paths are exactly where they were.
        assert!(file.exists());
        assert!(dir.exists());
    }

    #[test]
    fn drag_out_rejects_missing_paths_and_records_nothing() {
        let tmp = TempDir::new("drag-out-reject");
        let drag = LocalDragOut::new();

        let missing = tmp.path().join("nope.txt");
        assert_eq!(
            drag.drag_out(&[s(&missing)], false),
            Err(format!("path does not exist: '{}'", s(&missing)))
        );
        assert!(drag.drag_out(&[], false).is_err());
        assert!(drag.drag_out(&["".to_string()], true).is_err());
        assert!(drag.calls().is_empty(), "failed validation must not be recorded");
    }
}

// ---------------------------------------------------------------------------
// LocalIconProvider: four hand-made 1x1 PNGs chosen by file name.
// ---------------------------------------------------------------------------

/// An `IconProvider` returning a minimal real PNG per name class.
///
/// Why classes by extension only: `IconRequest` carries a name and a size,
/// no `is_dir`, so the provider classifies from the name alone - trailing
/// separator or no extension reads as a folder, known image/text extensions
/// as their class, everything else as a generic file. A host that knows a
/// row is an extensionless file will see the folder glyph until the request
/// gains a kind; that is the name-only limit, stated rather than hidden.
#[derive(Clone, Copy, Debug, Default)]
pub struct LocalIconProvider;

impl LocalIconProvider {
    pub fn new() -> Self {
        LocalIconProvider
    }
}

impl IconProvider for LocalIconProvider {
    fn icon_for(&self, request: &IconRequest) -> IconBytes {
        // One solid pixel per class; the size honestly reported is the
        // encoded 1x1, and the view layer scales/decodes from there.
        IconBytes { bytes: png_1x1(icon_rgba(&request.name)), size_px: 1, format: "png" }
    }
}

fn icon_rgba(name: &str) -> [u8; 4] {
    const FOLDER: [u8; 4] = [217, 164, 65, 255];
    const IMAGE: [u8; 4] = [72, 160, 72, 255];
    const TEXT: [u8; 4] = [80, 120, 200, 255];
    const GENERIC: [u8; 4] = [128, 128, 128, 255];

    if name.is_empty() {
        return GENERIC;
    }
    if name.ends_with('/') || name.ends_with('\\') {
        return FOLDER;
    }
    let ext = Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "" => FOLDER,
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "ico" | "tif" | "tiff"
        | "avif" => IMAGE,
        "txt" | "md" | "markdown" | "log" | "csv" | "json" | "toml" | "yaml" | "yml" | "xml"
        | "html" | "htm" | "rs" | "py" | "js" | "ts" | "c" | "h" | "cpp" | "java" | "go"
        | "sh" => TEXT,
        _ => GENERIC,
    }
}

#[cfg(test)]
mod tests_local_icon_provider {
    use super::*;
    use crate::source::IconProvider;

    fn icon(name: &str) -> IconBytes {
        LocalIconProvider::new().icon_for(&IconRequest {
            id: EntryId::new(1),
            name: name.to_string(),
            size_px: 16,
        })
    }

    #[test]
    fn four_name_classes_return_distinct_real_pngs() {
        let folder = icon("photos/");
        let image = icon("photo.JPG");
        let text = icon("notes.txt");
        let generic = icon("archive.zip");

        for got in [&folder, &image, &text, &generic] {
            assert!(got.is_some());
            assert_eq!(got.format, "png");
            assert_eq!(got.size_px, 1);
            assert!(got.bytes.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10]));
            // Standard IEND tail: length 0, "IEND", its fixed CRC.
            assert!(got.bytes.ends_with(&[0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130]));
        }
        assert_ne!(folder.bytes, image.bytes);
        assert_ne!(folder.bytes, text.bytes);
        assert_ne!(folder.bytes, generic.bytes);
        assert_ne!(image.bytes, text.bytes);
        assert_ne!(image.bytes, generic.bytes);
        assert_ne!(text.bytes, generic.bytes);
    }

    #[test]
    fn extension_matching_is_case_insensitive_and_extensionless_is_a_folder() {
        assert_eq!(icon("PHOTO.PNG").bytes, icon("a.png").bytes);
        assert_eq!(icon("notes.MD").bytes, icon("a.txt").bytes);
        assert_eq!(icon("README").bytes, icon("photos/").bytes);
        assert_eq!(icon("").bytes, icon("data.bin").bytes);
    }
}
