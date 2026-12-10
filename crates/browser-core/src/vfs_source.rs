//! In-memory virtual filesystem source and its read-only archive view.
//!
//! Why a memory tree: the browser core must be testable without a disk, and
//! an archive being browsed has exactly this shape -- a fixed tree of named
//! entries, each with bytes and metadata, that lives only while the archive
//! is open. `VfsSource` is the mutable tree (files can be added, moved,
//! copied, linked, and deleted), and `ArchiveSource` is the same tree behind
//! a read-only door: it is built once from entry bytes and then refuses every
//! transfer, exactly as a real archive writer would refuse to mutate the
//! `.zip` the user merely opened.
//!
//! Paths here are canonical strings, not OS paths: components are joined
//! with `/`, there is no leading slash, and the empty string is the root
//! (so `"docs/readme.txt"` and `""` for the root folder). Backslashes are
//! accepted on the way in and normalised away, as are `.` components and
//! duplicate slashes. That spelling is what `resolve` hands back, what
//! `TransferService` sources carry, and what `drag_out` validates, so the
//! three always agree with each other.
//!
//! Ownership note: this file is one module of the browser core. It is not
//! wired into `lib.rs` here; that one-line declaration belongs to whoever
//! integrates the module, so this change stays a single new file.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use crate::drag::{DragOut, Transfer};
use crate::source::{
    DataSource, EntryId, EntryStat, IconBytes, IconProvider, IconRequest, SourceEntry, SourceError,
    SourceRef, TransferService, WatchGuard,
};

// ---------------------------------------------------------------------------
// Path helpers. Everything stored in the tree is already normalised, so
// these only run on caller-supplied spellings.
// ---------------------------------------------------------------------------

/// Canonical spelling of `path`: `/` separators, no leading or trailing
/// slash, no `.` components, `..` clamped at the root, backslashes folded
/// to slashes. `""`, `"/"` and `"."` all normalise to the root, `""`.
fn norm(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for comp in replaced.split('/') {
        match comp {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

/// The canonical parent of an already-normalised path (`""` for root
/// children and for the root itself).
fn parent_of(path: &str) -> &str {
    match path.rfind('/') {
        Some(i) => &path[..i],
        None => "",
    }
}

/// The last component of an already-normalised path: the row name.
fn basename(path: &str) -> &str {
    match path.rfind('/') {
        Some(i) => &path[i + 1..],
        None => path,
    }
}

/// Join a normalised directory and a caller-supplied name.
fn join_path(dir: &str, name: &str) -> String {
    let name = norm(name);
    if name.is_empty() {
        dir.to_string()
    } else if dir.is_empty() {
        name
    } else {
        format!("{dir}/{name}")
    }
}

/// True when `path` is `ancestor` itself or sits underneath it. The root
/// (`""`) is an ancestor of everything.
fn is_same_or_under(path: &str, ancestor: &str) -> bool {
    ancestor.is_empty() || path == ancestor || path.starts_with(&format!("{ancestor}/"))
}

// ---------------------------------------------------------------------------
// VfsSource: the mutable in-memory tree.
// ---------------------------------------------------------------------------

/// One node of the memory tree. A file carries its bytes (and the size,
/// kept explicit so `stat` never has to recount), a directory carries
/// nothing, and a link carries the canonical path it points at -- the
/// product of [`Transfer::Link`], where the placed row must not copy the
/// target's bytes.
#[derive(Debug, Clone)]
enum NodeKind {
    Dir,
    File { bytes: Vec<u8>, size: u64 },
    Link { target: String },
}

#[derive(Debug, Clone)]
struct Node {
    kind: NodeKind,
    modified_ms: i64,
    /// Insertion order, so `list` is deterministic (rows come back in the
    /// order they were added) instead of following hash iteration order.
    seq: u64,
}

/// The tree plus its identity maps, behind one lock in [`VfsSource`].
#[derive(Debug)]
struct VfsInner {
    /// Canonical path -> node. The root (`""`) is always present as a dir
    /// and never gets an `EntryId`: it is a location, not a row.
    nodes: HashMap<String, Node>,
    /// Canonical path -> row id, and the inverse map. Ids come from a
    /// counter starting at 1 (0 is `EntryId::NONE`) and are assigned once
    /// per path, so listing the same folder twice yields the same ids.
    id_by_path: HashMap<String, EntryId>,
    path_by_id: HashMap<EntryId, String>,
    next_id: u64,
    next_seq: u64,
}

impl VfsInner {
    fn new() -> Self {
        let mut nodes = HashMap::new();
        nodes.insert(String::new(), Node { kind: NodeKind::Dir, modified_ms: 0, seq: 0 });
        VfsInner { nodes, id_by_path: HashMap::new(), path_by_id: HashMap::new(), next_id: 1, next_seq: 1 }
    }

    fn fresh_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        seq
    }

    /// Assign the next id to a path that has none yet and record both
    /// directions of the path <-> id mapping.
    fn assign_id(&mut self, path: &str) -> EntryId {
        let id = EntryId(self.next_id);
        self.next_id += 1;
        self.id_by_path.insert(path.to_string(), id);
        self.path_by_id.insert(id, path.to_string());
        id
    }

    /// Create `path` (already normalised) and every missing ancestor as
    /// directories, assigning ids to the ones that are new. A path that
    /// already exists as a file or link on the way down becomes a dir so
    /// the subtree below it stays reachable.
    fn ensure_dirs(&mut self, path: &str) {
        if path.is_empty() {
            return;
        }
        let mut prefix = String::new();
        for comp in path.split('/') {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(comp);
            match self.nodes.get(&prefix) {
                Some(Node { kind: NodeKind::Dir, .. }) => {}
                Some(_) => {
                    if let Some(node) = self.nodes.get_mut(&prefix) {
                        node.kind = NodeKind::Dir;
                    }
                }
                None => {
                    self.assign_id(&prefix);
                    let seq = self.fresh_seq();
                    self.nodes.insert(prefix.clone(), Node { kind: NodeKind::Dir, modified_ms: 0, seq });
                }
            }
        }
    }

    /// Metadata for the node at `path`, following a link to its target for
    /// `is_dir`/`size` (the link row itself keeps its own timestamp). The
    /// hop count is bounded so a pathological link cycle cannot loop.
    fn stat_for(&self, path: &str) -> Option<EntryStat> {
        let mut node = self.nodes.get(path)?;
        for _ in 0..16 {
            match &node.kind {
                NodeKind::Dir => return Some(EntryStat { is_dir: true, size: 0, modified_ms: node.modified_ms }),
                NodeKind::File { size, .. } => {
                    return Some(EntryStat { is_dir: false, size: *size, modified_ms: node.modified_ms });
                }
                NodeKind::Link { target } => match self.nodes.get(target) {
                    Some(target_node) => node = target_node,
                    None => return Some(EntryStat { is_dir: false, size: 0, modified_ms: node.modified_ms }),
                },
            }
        }
        Some(EntryStat { is_dir: false, size: 0, modified_ms: node.modified_ms })
    }

    /// Every path in the subtree rooted at `src` (including `src`), parents
    /// before children, so a rebuild inserts directories before their rows.
    fn subtree(&self, src: &str) -> Vec<String> {
        let mut paths: Vec<String> = self.nodes.keys().filter(|p| is_same_or_under(p, src)).cloned().collect();
        paths.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
        paths
    }

    /// Remove `path` and its whole subtree, id mappings included.
    fn remove_subtree(&mut self, path: &str) {
        for p in self.subtree(path) {
            self.nodes.remove(&p);
            if let Some(id) = self.id_by_path.remove(&p) {
                self.path_by_id.remove(&id);
            }
        }
    }
}

/// An in-memory file tree behind the `DataSource` trait.
///
/// The tree lives behind a `Mutex` because every trait method takes `&self`
/// (the view holds the source by shared reference) while `transfer`,
/// `delete` and `drag_out` still have to mutate or record. A plain tree
/// with `&mut self` methods could not implement those traits at all.
#[derive(Debug)]
pub struct VfsSource {
    inner: Mutex<VfsInner>,
    /// The most recent successful `drag_out` request, kept so a test (or a
    /// caller debugging a drag) can read back exactly what was asked for,
    /// `copy_only` included.
    last_drag_out: Mutex<Option<(Vec<String>, bool)>>,
}

impl Default for VfsSource {
    fn default() -> Self {
        Self::new()
    }
}

impl VfsSource {
    /// An empty tree holding only the root folder.
    pub fn new() -> Self {
        VfsSource { inner: Mutex::new(VfsInner::new()), last_drag_out: Mutex::new(None) }
    }

    /// Add (or replace) the file at `path`, creating parent directories as
    /// needed. Replacing a file keeps its `EntryId`: the path is the same
    /// row, only the bytes changed. `bytes` may be a `Vec<u8>` or a byte
    /// slice; timestamps are recorded as 0 because this source has no
    /// clock of its own.
    pub fn add_file(&self, path: &str, bytes: impl Into<Vec<u8>>) {
        let path = norm(path);
        if path.is_empty() {
            return;
        }
        let bytes = bytes.into();
        let size = bytes.len() as u64;
        let mut inner = self.inner.lock().unwrap();
        let parent = parent_of(&path).to_string();
        inner.ensure_dirs(&parent);
        match inner.nodes.get_mut(&path) {
            Some(node) => {
                node.kind = NodeKind::File { bytes, size };
                node.modified_ms = 0;
            }
            None => {
                inner.assign_id(&path);
                let seq = inner.fresh_seq();
                inner.nodes.insert(path, Node { kind: NodeKind::File { bytes, size }, modified_ms: 0, seq });
            }
        }
    }

    /// Add the directory at `path`, creating parent directories as needed.
    /// Adding a directory that already exists is a no-op.
    pub fn add_dir(&self, path: &str) {
        let path = norm(path);
        self.inner.lock().unwrap().ensure_dirs(&path);
    }

    /// Whether `path` (in any accepted spelling) names a node in the tree.
    /// The root always exists.
    pub fn exists(&self, path: &str) -> bool {
        self.inner.lock().unwrap().nodes.contains_key(&norm(path))
    }

    /// The bytes of the file at `path`, following one link hop. `None` for
    /// directories, dangling links, and unknown paths.
    pub fn file_bytes(&self, path: &str) -> Option<Vec<u8>> {
        let inner = self.inner.lock().unwrap();
        match inner.nodes.get(&norm(path)) {
            Some(Node { kind: NodeKind::File { bytes, .. }, .. }) => Some(bytes.clone()),
            Some(Node { kind: NodeKind::Link { target }, .. }) => match inner.nodes.get(target) {
                Some(Node { kind: NodeKind::File { bytes, .. }, .. }) => Some(bytes.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    /// The most recent successful `drag_out`: the paths exactly as passed
    /// and the `copy_only` demand that came with them.
    pub fn last_drag_out(&self) -> Option<(Vec<String>, bool)> {
        self.last_drag_out.lock().unwrap().clone()
    }
}

impl DataSource for VfsSource {
    fn list(&self, location: &str) -> Result<Vec<SourceEntry>, SourceError> {
        let loc = norm(location);
        let inner = self.inner.lock().unwrap();
        match inner.nodes.get(&loc) {
            None => Err(SourceError::NotFound(format!("location '{location}'"))),
            Some(Node { kind: NodeKind::Dir, .. }) => {
                let mut children: Vec<(&String, &Node)> =
                    inner.nodes.iter().filter(|(p, _)| !p.is_empty() && parent_of(p) == loc).collect();
                children.sort_by_key(|(_, node)| node.seq);
                Ok(children
                    .into_iter()
                    .map(|(path, _node)| {
                        let stat = inner.stat_for(path).expect("a listed node has a stat");
                        SourceEntry {
                            id: inner.id_by_path.get(path).copied().unwrap_or(EntryId::NONE),
                            name: basename(path).to_string(),
                            is_dir: stat.is_dir,
                            size: stat.size,
                            modified_ms: stat.modified_ms,
                        }
                    })
                    .collect())
            }
            Some(_) => Err(SourceError::Unavailable(format!("'{location}' is not a directory"))),
        }
    }

    fn stat(&self, id: EntryId) -> Result<EntryStat, SourceError> {
        let inner = self.inner.lock().unwrap();
        let path = inner
            .path_by_id
            .get(&id)
            .ok_or_else(|| SourceError::NotFound(format!("entry id {}", id.0)))?;
        inner.stat_for(path).ok_or_else(|| SourceError::NotFound(format!("entry id {}", id.0)))
    }

    fn watch(&self, location: &str) -> Result<WatchGuard, SourceError> {
        // A memory tree changes only when this source itself changes it, so
        // there is nothing to subscribe to: callers get the noop guard the
        // trait provides for exactly this case. An unknown location is
        // still an error, matching the fake source's contract.
        let loc = norm(location);
        let inner = self.inner.lock().unwrap();
        if inner.nodes.contains_key(&loc) {
            Ok(WatchGuard::noop())
        } else {
            Err(SourceError::NotFound(format!("location '{location}'")))
        }
    }

    fn resolve(&self, location: &str, name: &str) -> Result<SourceRef, SourceError> {
        let loc = norm(location);
        let inner = self.inner.lock().unwrap();
        if !inner.nodes.contains_key(&loc) {
            return Err(SourceError::NotFound(format!("location '{location}'")));
        }
        if name.is_empty() {
            // Resolving a location with no name means the location itself.
            return Ok(SourceRef(loc));
        }
        // A name starting with a separator is absolute from the root;
        // anything else is relative to `location`, which is how the view
        // asks for the row it just listed.
        let candidate = if name.starts_with('/') || name.starts_with('\\') {
            norm(name)
        } else {
            join_path(&loc, name)
        };
        if inner.nodes.contains_key(&candidate) {
            Ok(SourceRef(candidate))
        } else {
            Err(SourceError::NotFound(format!("'{name}' in '{location}'")))
        }
    }
}

impl TransferService for VfsSource {
    /// Move, copy or link each source path into the target directory.
    ///
    /// Semantics per kind: `Move` renames the node (and, for a directory,
    /// its whole subtree) -- the row keeps its `EntryId`, because it is
    /// the same row at a new address. `Copy` clones the subtree with fresh
    /// ids and duplicated bytes. `Link` creates one new link node pointing
    /// at the source, with no bytes of its own.
    ///
    /// Every source and destination is validated before anything changes,
    /// so a failure leaves the tree untouched: unknown source or target is
    /// `NotFound`, and a destination collision, a transfer into the
    /// source's own subtree, or moving a row onto itself is `Unavailable`.
    fn transfer(
        &self,
        kind: Transfer,
        sources: &[String],
        target: &str,
    ) -> Result<Vec<EntryId>, SourceError> {
        let target_norm = norm(target);
        let mut inner = self.inner.lock().unwrap();
        match inner.nodes.get(&target_norm) {
            None => return Err(SourceError::NotFound(format!("location '{target}'"))),
            Some(Node { kind: NodeKind::Dir, .. }) => {}
            Some(_) => return Err(SourceError::Unavailable(format!("'{target}' is not a directory"))),
        }

        // Plan first, mutate second: a bad source late in the list must
        // not leave the earlier ones already moved.
        struct Plan {
            src: String,
            dest: String,
            subtree: Vec<String>,
        }
        let mut plans: Vec<Plan> = Vec::new();
        let mut dests: HashSet<String> = HashSet::new();
        for source in sources {
            let src = norm(source);
            if src.is_empty() {
                return Err(SourceError::Unavailable("cannot transfer the root".to_string()));
            }
            if !inner.nodes.contains_key(&src) {
                return Err(SourceError::NotFound(format!("source '{source}'")));
            }
            if is_same_or_under(&target_norm, &src) {
                return Err(SourceError::Unavailable(format!("cannot transfer '{src}' into itself")));
            }
            let dest = join_path(&target_norm, basename(&src));
            if dest == src {
                return Err(SourceError::Unavailable(format!("destination '{dest}' is the source itself")));
            }
            if inner.nodes.contains_key(&dest) || !dests.insert(dest.clone()) {
                return Err(SourceError::Unavailable(format!("destination '{dest}' already exists")));
            }
            let subtree = inner.subtree(&src);
            plans.push(Plan { src, dest, subtree });
        }

        let mut placed: Vec<EntryId> = Vec::new();
        for plan in plans {
            match kind {
                Transfer::Move => {
                    // Take the subtree out keyed by its old paths, then put
                    // it back under the destination prefix. Ids move with
                    // their rows; only the path side of the mapping changes.
                    let mut taken: Vec<(String, Node, EntryId)> = Vec::new();
                    for old in &plan.subtree {
                        if let Some(node) = inner.nodes.remove(old) {
                            let id = inner.id_by_path.remove(old).unwrap_or(EntryId::NONE);
                            if id.is_valid() {
                                inner.path_by_id.remove(&id);
                            }
                            taken.push((old.clone(), node, id));
                        }
                    }
                    for (old, node, id) in taken {
                        let new_path = if old == plan.src {
                            plan.dest.clone()
                        } else {
                            format!("{}{}", plan.dest, &old[plan.src.len()..])
                        };
                        inner.nodes.insert(new_path.clone(), node);
                        if id.is_valid() {
                            inner.id_by_path.insert(new_path.clone(), id);
                            inner.path_by_id.insert(id, new_path);
                        }
                    }
                    placed.push(inner.id_by_path[&plan.dest]);
                }
                Transfer::Copy => {
                    let mut top_id = EntryId::NONE;
                    for old in &plan.subtree {
                        let node = inner.nodes[old].clone();
                        let new_path = if *old == plan.src {
                            plan.dest.clone()
                        } else {
                            format!("{}{}", plan.dest, &old[plan.src.len()..])
                        };
                        let is_top = old == &plan.src;
                        let id = inner.assign_id(&new_path);
                        if is_top {
                            top_id = id;
                        }
                        if is_top {
                            let seq = inner.fresh_seq();
                            inner.nodes.insert(new_path, Node { seq, ..node });
                        } else {
                            inner.nodes.insert(new_path, node);
                        }
                    }
                    placed.push(top_id);
                }
                Transfer::Link => {
                    let id = inner.assign_id(&plan.dest);
                    let seq = inner.fresh_seq();
                    inner.nodes.insert(
                        plan.dest,
                        Node { kind: NodeKind::Link { target: plan.src }, modified_ms: 0, seq },
                    );
                    placed.push(id);
                }
            }
        }
        Ok(placed)
    }

    /// Delete the rows named by `ids`, subtrees included, and report how
    /// many of the named rows were removed. The memory tree has no trash
    /// to recycle into, so `permanent` makes no difference here: the rows
    /// are gone either way. All ids are validated first; one unknown id
    /// fails the whole call with `NotFound` and deletes nothing.
    fn delete(&self, ids: &[EntryId], _permanent: bool) -> Result<usize, SourceError> {
        let mut inner = self.inner.lock().unwrap();
        let mut paths: Vec<String> = Vec::new();
        for id in ids {
            match inner.path_by_id.get(id) {
                Some(path) => paths.push(path.clone()),
                None => return Err(SourceError::NotFound(format!("entry id {}", id.0))),
            }
        }
        let mut removed = 0;
        for path in paths {
            if inner.nodes.contains_key(&path) {
                inner.remove_subtree(&path);
                removed += 1;
            }
        }
        Ok(removed)
    }
}

impl DragOut for VfsSource {
    /// Start dragging `paths` out of the tree. There is no OS drag session
    /// behind a memory tree, so this validates that every path exists and
    /// records the request (including `copy_only`, which forbids a
    /// move-out) for `last_drag_out` to read back. A missing path is an
    /// error and records nothing.
    fn drag_out(&self, paths: &[String], copy_only: bool) -> Result<(), String> {
        {
            let inner = self.inner.lock().unwrap();
            for path in paths {
                if !inner.nodes.contains_key(&norm(path)) {
                    return Err(format!("path '{path}' not found in source"));
                }
            }
        }
        *self.last_drag_out.lock().unwrap() = Some((paths.to_vec(), copy_only));
        Ok(())
    }
}

impl IconProvider for VfsSource {
    /// The memory tree stores no icon bytes, so every row answers
    /// `IconBytes::none()` and the view draws its generic glyph. That is
    /// the trait's documented "nothing, and not an error" answer.
    fn icon_for(&self, _request: &IconRequest) -> IconBytes {
        IconBytes::none()
    }
}

#[cfg(test)]
mod vfs_source_tests {
    use super::*;

    fn names(source: &VfsSource, location: &str) -> Vec<String> {
        source.list(location).expect("a known location").into_iter().map(|row| row.name).collect()
    }

    fn sample() -> VfsSource {
        let src = VfsSource::new();
        src.add_dir("docs");
        src.add_file("docs/readme.txt", b"hello".to_vec());
        src.add_file("docs/sub/nested.txt", b"nested bytes");
        src.add_dir("empty");
        src.add_file("top.txt", b"t".to_vec());
        src
    }

    #[test]
    fn list_stat_and_resolve_read_back_the_tree_that_was_built() {
        let src = sample();

        // Only direct children: the root shows its three rows, not the
        // files inside them.
        assert_eq!(names(&src, ""), vec!["docs", "empty", "top.txt"]);
        assert_eq!(names(&src, "docs"), vec!["readme.txt", "sub"]);
        assert_eq!(names(&src, "docs/sub"), vec!["nested.txt"]);
        assert!(names(&src, "empty").is_empty());

        let docs = src.list("docs").expect("the docs folder");
        let readme = docs.iter().find(|row| row.name == "readme.txt").expect("the readme row");
        assert!(!readme.is_dir);
        assert_eq!(readme.size, 5);
        let sub = docs.iter().find(|row| row.name == "sub").expect("the sub row");
        assert!(sub.is_dir);

        // stat by the id list handed out.
        assert_eq!(
            src.stat(readme.id).expect("the readme id"),
            EntryStat { is_dir: false, size: 5, modified_ms: 0 }
        );
        assert_eq!(src.stat(sub.id).expect("the sub id"), EntryStat { is_dir: true, size: 0, modified_ms: 0 });

        // resolve joins a name against its location; an empty name is the
        // location itself, and an absolute name ignores the location.
        assert_eq!(src.resolve("docs", "readme.txt").expect("a known row"), SourceRef("docs/readme.txt".to_string()));
        assert_eq!(src.resolve("", "top.txt").expect("a root row"), SourceRef("top.txt".to_string()));
        assert_eq!(src.resolve("docs", "").expect("the location itself"), SourceRef("docs".to_string()));
        assert_eq!(src.resolve("docs", "/top.txt").expect("an absolute name"), SourceRef("top.txt".to_string()));
        assert_eq!(
            src.resolve("docs", "missing.md"),
            Err(SourceError::NotFound("'missing.md' in 'docs'".to_string()))
        );

        // Unknown locations and ids are NotFound, never a panic or empty Ok.
        assert_eq!(src.list("nope"), Err(SourceError::NotFound("location 'nope'".to_string())));
        assert_eq!(src.stat(EntryId(99)), Err(SourceError::NotFound("entry id 99".to_string())));
    }

    #[test]
    fn repeated_listing_keeps_the_same_ids() {
        let src = sample();
        let first = src.list("docs").expect("first listing");
        let second = src.list("docs").expect("second listing");
        assert_eq!(first, second);
        for row in &first {
            assert!(row.id.is_valid(), "id 0 is reserved and must never be assigned");
        }
        assert_ne!(first[0].id, first[1].id);
    }

    #[test]
    fn move_changes_both_listings_and_keeps_the_row_id() {
        let src = sample();
        src.add_dir("archive");
        let before = src.list("docs").expect("docs before").into_iter().find(|r| r.name == "readme.txt").expect("readme before").id;

        let placed = src.transfer(Transfer::Move, &["docs/readme.txt".to_string()], "archive").expect("move into archive");
        assert_eq!(placed, vec![before], "a moved row keeps its identity");
        assert_eq!(names(&src, "docs"), vec!["sub"]);
        assert_eq!(names(&src, "archive"), vec!["readme.txt"]);
        assert_eq!(src.stat(before).expect("still stat-able after the move").size, 5);
        assert_eq!(src.resolve("archive", "readme.txt").expect("the new place"), SourceRef("archive/readme.txt".to_string()));
        assert_eq!(src.resolve("docs", "readme.txt"), Err(SourceError::NotFound("'readme.txt' in 'docs'".to_string())));
    }

    #[test]
    fn copy_duplicates_the_subtree_with_fresh_ids_and_the_same_bytes() {
        let src = sample();
        src.add_dir("backup");

        // Copy a whole directory: the nested file must come along.
        let placed = src.transfer(Transfer::Copy, &["docs".to_string()], "backup").expect("copy the docs folder");
        assert_eq!(placed.len(), 1);
        assert_eq!(names(&src, "backup/docs"), vec!["readme.txt", "sub"]);
        assert_eq!(names(&src, "backup/docs/sub"), vec!["nested.txt"]);
        assert_eq!(src.file_bytes("backup/docs/readme.txt"), Some(b"hello".to_vec()));
        assert_eq!(src.file_bytes("backup/docs/sub/nested.txt"), Some(b"nested bytes".to_vec()));

        // The copy is a different row from the original, and the original
        // is untouched.
        let original = src.list("docs").expect("original docs").into_iter().find(|r| r.name == "readme.txt").expect("original readme").id;
        let copied = src.list("backup/docs").expect("copied docs").into_iter().find(|r| r.name == "readme.txt").expect("copied readme").id;
        assert_ne!(original, copied);
        assert_eq!(names(&src, "docs"), vec!["readme.txt", "sub"]);
    }

    #[test]
    fn link_creates_a_row_that_points_at_the_source_without_copying_it() {
        let src = sample();
        let placed = src.transfer(Transfer::Link, &["top.txt".to_string()], "docs").expect("link top.txt into docs");
        assert_eq!(placed.len(), 1);
        assert_eq!(names(&src, "docs"), vec!["readme.txt", "sub", "top.txt"]);
        // The link row stats like its target, and its bytes are the
        // target's, read through the link.
        assert_eq!(src.stat(placed[0]).expect("the link id").size, 1);
        assert_eq!(src.file_bytes("docs/top.txt"), Some(b"t".to_vec()));
        // The source row itself is untouched.
        assert_eq!(names(&src, ""), vec!["docs", "empty", "top.txt"]);
    }

    #[test]
    fn delete_removes_the_row_so_stat_says_not_found() {
        let src = sample();
        let readme = src.list("docs").expect("docs").into_iter().find(|r| r.name == "readme.txt").expect("readme").id;

        assert_eq!(src.delete(&[readme], true).expect("delete the readme"), 1);
        assert_eq!(names(&src, "docs"), vec!["sub"]);
        assert_eq!(src.stat(readme), Err(SourceError::NotFound(format!("entry id {}", readme.0))));

        // Deleting a directory takes its subtree with it.
        let sub = src.list("docs").expect("docs after").into_iter().find(|r| r.name == "sub").expect("sub").id;
        assert_eq!(src.delete(&[sub], true).expect("delete the sub folder"), 1);
        assert!(!src.exists("docs/sub/nested.txt"));
        assert_eq!(src.list("docs/sub"), Err(SourceError::NotFound("location 'docs/sub'".to_string())));

        // An unknown id fails the call instead of silently counting.
        assert_eq!(src.delete(&[EntryId(99)], true), Err(SourceError::NotFound("entry id 99".to_string())));
    }

    #[test]
    fn transfer_rejects_unknown_sources_collisions_and_self_moves_without_mutating() {
        let src = sample();
        assert_eq!(
            src.transfer(Transfer::Move, &["docs/nope.txt".to_string()], "empty"),
            Err(SourceError::NotFound("source 'docs/nope.txt'".to_string()))
        );
        assert_eq!(
            src.transfer(Transfer::Copy, &["top.txt".to_string()], "nope"),
            Err(SourceError::NotFound("location 'nope'".to_string()))
        );
        // top.txt already sits in the root: copying it onto itself fails.
        assert_eq!(
            src.transfer(Transfer::Copy, &["top.txt".to_string()], ""),
            Err(SourceError::Unavailable("destination 'top.txt' is the source itself".to_string()))
        );
        // A folder cannot be moved into its own subtree.
        assert_eq!(
            src.transfer(Transfer::Move, &["docs".to_string()], "docs/sub"),
            Err(SourceError::Unavailable("cannot transfer 'docs' into itself".to_string()))
        );
        // Nothing above changed the tree.
        assert_eq!(names(&src, ""), vec!["docs", "empty", "top.txt"]);
        assert_eq!(names(&src, "docs"), vec!["readme.txt", "sub"]);
    }

    #[test]
    fn watch_returns_a_noop_guard_for_known_locations_only() {
        let src = sample();
        let guard = src.watch("docs").expect("a known folder watches fine");
        drop(guard);
        assert!(src.watch("").is_ok(), "the root always exists");
        assert_eq!(src.watch("nope").unwrap_err(), SourceError::NotFound("location 'nope'".to_string()));
    }

    #[test]
    fn drag_out_validates_paths_and_records_the_last_request() {
        let src = sample();
        assert_eq!(src.last_drag_out(), None);

        src.drag_out(&["docs/readme.txt".to_string()], true).expect("an existing path drags out");
        assert_eq!(src.last_drag_out(), Some((vec!["docs/readme.txt".to_string()], true)));

        src.drag_out(&["top.txt".to_string()], false).expect("copy_only passes through as given");
        assert_eq!(src.last_drag_out(), Some((vec!["top.txt".to_string()], false)));

        // A path outside the tree is refused and leaves the record alone.
        let err = src.drag_out(&["docs/missing.txt".to_string()], true).expect_err("a missing path must fail");
        assert!(err.contains("docs/missing.txt"), "the error names the path: {err}");
        assert_eq!(src.last_drag_out(), Some((vec!["top.txt".to_string()], false)));
    }

    #[test]
    fn icons_are_none_because_the_tree_stores_no_icon_bytes() {
        let src = sample();
        let icon = src.icon_for(&IconRequest { id: EntryId(1), name: "readme.txt".to_string(), size_px: 16 });
        assert_eq!(icon, IconBytes::none());
        assert!(!icon.is_some());
    }
}

// ---------------------------------------------------------------------------
// ArchiveSource: the same tree, read-only.
// ---------------------------------------------------------------------------

/// The archive view of a [`VfsSource`]: an immutable tree built once from
/// entry bytes, for browsing an opened archive.
///
/// It wraps a `VfsSource` rather than duplicating the tree code, and then
/// cuts off the two ways in: `transfer_service` operations always fail
/// with `Unavailable("archive is read-only")`, because extracting or
/// deleting archive members is a different operation from browsing them,
/// and a caller that believed a delete had worked would corrupt its view
/// of the archive. Reads (`list`/`stat`/`resolve`/`watch`), the icon
/// answer, and `drag_out` (validated and recorded, with `copy_only`
/// passed through) behave exactly as the wrapped source's do.
#[derive(Debug)]
pub struct ArchiveSource {
    inner: VfsSource,
}

impl Default for ArchiveSource {
    fn default() -> Self {
        Self::new(&[])
    }
}

impl ArchiveSource {
    /// Build the archive tree from `(path, bytes)` entries. Paths use `/`
    /// as the separator; parent directories are created automatically, and
    /// an entry whose path ends in `/` is an explicit empty directory.
    pub fn new(entries: &[(&str, Vec<u8>)]) -> Self {
        let inner = VfsSource::new();
        for (path, bytes) in entries {
            if path.ends_with('/') || path.ends_with('\\') {
                inner.add_dir(path);
            } else if !norm(path).is_empty() {
                inner.add_file(path, bytes.clone());
            }
        }
        ArchiveSource { inner }
    }

    /// Alias for [`Self::new`], for call sites that read better with the
    /// entries named.
    pub fn from_entries(entries: &[(&str, Vec<u8>)]) -> Self {
        Self::new(entries)
    }

    /// The most recent successful `drag_out` on this archive, recorded by
    /// the wrapped source.
    pub fn last_drag_out(&self) -> Option<(Vec<String>, bool)> {
        self.inner.last_drag_out()
    }
}

impl DataSource for ArchiveSource {
    fn list(&self, location: &str) -> Result<Vec<SourceEntry>, SourceError> {
        self.inner.list(location)
    }

    fn stat(&self, id: EntryId) -> Result<EntryStat, SourceError> {
        self.inner.stat(id)
    }

    fn watch(&self, location: &str) -> Result<WatchGuard, SourceError> {
        self.inner.watch(location)
    }

    fn resolve(&self, location: &str, name: &str) -> Result<SourceRef, SourceError> {
        self.inner.resolve(location, name)
    }
}

impl TransferService for ArchiveSource {
    fn transfer(
        &self,
        _kind: Transfer,
        _sources: &[String],
        _target: &str,
    ) -> Result<Vec<EntryId>, SourceError> {
        Err(SourceError::Unavailable("archive is read-only".to_string()))
    }

    fn delete(&self, _ids: &[EntryId], _permanent: bool) -> Result<usize, SourceError> {
        Err(SourceError::Unavailable("archive is read-only".to_string()))
    }
}

impl DragOut for ArchiveSource {
    /// Dragging out of an archive can only ever copy (the members stay in
    /// the archive), which is the caller's `copy_only` demand to make;
    /// this validates the paths against the tree and records the request
    /// on the wrapped source, exactly as `VfsSource` does.
    fn drag_out(&self, paths: &[String], copy_only: bool) -> Result<(), String> {
        self.inner.drag_out(paths, copy_only)
    }
}

impl IconProvider for ArchiveSource {
    fn icon_for(&self, request: &IconRequest) -> IconBytes {
        self.inner.icon_for(request)
    }
}

#[cfg(test)]
mod archive_source_tests {
    use super::*;

    fn sample_archive() -> ArchiveSource {
        ArchiveSource::new(&[
            ("docs/readme.txt", b"hello".to_vec()),
            ("docs/sub/nested.txt", b"nested bytes".to_vec()),
            ("top.bin", vec![0, 1, 2]),
            ("empty/", Vec::new()),
        ])
    }

    fn names(source: &ArchiveSource, location: &str) -> Vec<String> {
        source.list(location).expect("a known location").into_iter().map(|row| row.name).collect()
    }

    #[test]
    fn archive_entries_build_a_tree_with_automatic_directories() {
        let src = sample_archive();

        // "docs" and "docs/sub" were never entries; the tree built them.
        assert_eq!(names(&src, ""), vec!["docs", "top.bin", "empty"]);
        assert_eq!(names(&src, "docs"), vec!["readme.txt", "sub"]);
        assert_eq!(names(&src, "docs/sub"), vec!["nested.txt"]);
        assert!(names(&src, "empty").is_empty(), "a trailing-slash entry is an empty directory");

        let readme = src.list("docs").expect("docs").into_iter().find(|r| r.name == "readme.txt").expect("readme");
        assert!(!readme.is_dir);
        assert_eq!(readme.size, 5);
        assert_eq!(src.stat(readme.id).expect("the readme id"), EntryStat { is_dir: false, size: 5, modified_ms: 0 });
        assert_eq!(
            src.resolve("docs", "readme.txt").expect("a known entry"),
            SourceRef("docs/readme.txt".to_string())
        );
        assert_eq!(src.resolve("", "docs").expect("a built directory"), SourceRef("docs".to_string()));
        assert_eq!(
            src.resolve("docs", "missing.md"),
            Err(SourceError::NotFound("'missing.md' in 'docs'".to_string()))
        );
        assert_eq!(src.list("nope"), Err(SourceError::NotFound("location 'nope'".to_string())));
    }

    #[test]
    fn repeated_listing_keeps_the_same_ids() {
        let src = sample_archive();
        let first = src.list("docs").expect("first listing");
        let second = src.list("docs").expect("second listing");
        assert_eq!(first, second);
        assert!(first.iter().all(|row| row.id.is_valid()));
    }

    #[test]
    fn archive_refuses_every_transfer_and_delete_as_read_only() {
        let src = sample_archive();
        let readme = src.list("docs").expect("docs").into_iter().find(|r| r.name == "readme.txt").expect("readme").id;
        let read_only = SourceError::Unavailable("archive is read-only".to_string());

        assert_eq!(src.transfer(Transfer::Move, &["docs/readme.txt".to_string()], "empty"), Err(read_only.clone()));
        assert_eq!(src.transfer(Transfer::Copy, &["docs/readme.txt".to_string()], "empty"), Err(read_only.clone()));
        assert_eq!(src.transfer(Transfer::Link, &["docs/readme.txt".to_string()], "empty"), Err(read_only.clone()));
        assert_eq!(src.delete(&[readme], true), Err(read_only.clone()));
        assert_eq!(src.delete(&[readme], false), Err(read_only));

        // The refusals changed nothing: the entry is still there to read.
        assert_eq!(names(&src, "docs"), vec!["readme.txt", "sub"]);
        assert_eq!(src.stat(readme).expect("the entry survived").size, 5);
    }

    #[test]
    fn archive_drag_out_validates_paths_and_records_the_last_request() {
        let src = sample_archive();
        assert_eq!(src.last_drag_out(), None);

        src.drag_out(&["docs/readme.txt".to_string()], true).expect("an archive member drags out as a copy");
        assert_eq!(src.last_drag_out(), Some((vec!["docs/readme.txt".to_string()], true)));

        let err = src.drag_out(&["nope.txt".to_string()], true).expect_err("a path outside the archive must fail");
        assert!(err.contains("nope.txt"), "the error names the path: {err}");
        assert_eq!(src.last_drag_out(), Some((vec!["docs/readme.txt".to_string()], true)));
    }
}
