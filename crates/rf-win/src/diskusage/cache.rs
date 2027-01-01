//! A per-root NTFS cache. Each frame replaces the listings of just the folders that
//! changed since the preceding checkpoint. A torn frame invalidates the cache.
//! Never use cached names as action targets until the journal has been reconciled.
use super::*;
use crate::usn;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::time::SystemTime;

pub(super) type Summary = (i64, u64, u64, Vec<(String, u64)>);
const MAGIC: &[u8; 8] = b"RFDU0001";
const LIMIT: usize = 512 << 20;
const MAX_DIRS: usize = 50_000;
const MAX_ENTRIES: usize = 12_000_000;
/// On a page's record: the folder's saved page no longer holds and nothing takes its place.
const GONE: u64 = 1 << 62;

// NTFS file references include a 16-bit sequence. The helper sends only the record.
pub(super) fn record(id: u64) -> u64 { id & 0x0000_ffff_ffff_ffff }

pub(super) struct Store {
    path: PathBuf,
    journal: usn::Journal,
    root_id: u64,
}

fn now() -> i64 { chrono::Utc::now().timestamp_millis() }

fn take<'a>(buf: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (head, rest) = buf.split_at_checked(n)?;
    *buf = rest;
    Some(head)
}

fn number(buf: &mut &[u8]) -> Option<u64> {
    Some(u64::from_le_bytes(take(buf, 8)?.try_into().ok()?))
}

fn write_num(out: &mut Vec<u8>, n: u64) { out.extend_from_slice(&n.to_le_bytes()); }

fn valid_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['\\', '/', ':', '\0'])
}

struct Index<'a> {
    dirs: HashMap<u64, (bool, &'a [u8])>,
    next: i64,
    entries: usize,
    base_len: usize,
}

impl Store {
    pub(super) fn open(root: &Path, dir: PathBuf) -> Option<Self> {
        let letter = drive_letter(root)?;
        if !root.is_absolute() || crate::drives::kind_of(letter) != crate::drives::DriveKind::Fixed || !is_ntfs(letter) {
            return None;
        }
        let journal = usn::query(root)?;
        let root_id = usn::file_id(root)?;
        let mut key = blake3::Hasher::new();
        key.update(root.as_os_str().as_encoded_bytes());
        key.update(&journal.id.to_le_bytes());
        key.update(&root_id.to_le_bytes());
        let path = dir.join(format!("{}.rfdu", key.finalize().to_hex()));
        Some(Self { path, journal, root_id })
    }

    // Frames contain the preceding cursor, new cursor, summary and length-prefixed directory pages.
    fn index<'a>(&self, mut buf: &'a [u8], cached: &Mutex<Option<Summary>>, cancel: &AtomicBool) -> Option<Index<'a>> {
        let mut index = Index { dirs: HashMap::new(), next: 0, entries: 0, base_len: 0 };
        let mut summary = None;
        while !buf.is_empty() {
            if cancel.load(Ordering::Relaxed) || take(&mut buf, 8)? != MAGIC { return None; }
            let len = usize::try_from(number(&mut buf)?).ok()?;
            let digest = take(&mut buf, 32)?;
            let mut data = take(&mut buf, len)?;
            if blake3::hash(data).as_bytes() != digest { return None; }
            if number(&mut data)? != self.journal.id || number(&mut data)? != self.root_id
                || number(&mut data)? != index.next as u64 { return None; }
            let next = i64::try_from(number(&mut data)?).ok()?;
            if next < index.next || next > self.journal.next { return None; }
            index.next = next;
            index.entries = usize::try_from(number(&mut data)?).ok()?;
            if !(1..=MAX_ENTRIES).contains(&index.entries) { return None; }
            let n = usize::try_from(number(&mut data)?).ok()?;
            if n > 32768 { return None; }
            summary = Some(serde_json::from_slice::<Summary>(take(&mut data, n)?).ok()?);
            if index.base_len == 0 { index.base_len = len + 48; }
            while !data.is_empty() {
                let id = number(&mut data)?;
                let bytes = usize::try_from(number(&mut data)?).ok()?;
                let page = take(&mut data, bytes)?;
                if id & GONE != 0 {
                    index.dirs.remove(&record(id));
                } else {
                    index.dirs.insert(record(id), (id >> 63 != 0, page));
                }
                if index.dirs.len() > MAX_ENTRIES { return None; }
            }
        }
        if index.next < self.journal.first || !index.dirs.contains_key(&record(self.root_id)) { return None; }
        *cached.lock() = summary;
        Some(index)
    }

    fn frame(&self, tree: &DiskTree, previous: i64, next: i64, changed: Option<(&[u32], &HashSet<u64>)>, cancel: &AtomicBool) -> Option<Vec<u8>> {
        if tree.len() > MAX_ENTRIES || tree.cancelled() { return None; }
        let mut out = vec![0; 48];
        let mut top = Vec::new();
        for i in tree.children(0) {
            let size = tree.size(i);
            let pos = top.partition_point(|&(_, n)| n >= size);
            if pos < 5 {
                top.insert(pos, (tree.name(i).to_owned(), size));
                top.truncate(5);
            }
        }
        let summary: Summary = (now(), tree.len() as u64 - 1, tree.size(0), top);
        let bytes = serde_json::to_vec(&summary).ok()?;
        for n in [self.journal.id, self.root_id, previous as u64, next as u64, tree.len() as u64, bytes.len() as u64] {
            write_num(&mut out, n);
        }
        out.extend_from_slice(&bytes);
        // Store the real size under every name so that deleting the counted link promotes another.
        let owners: HashMap<_, _> = tree.link_targets.iter().copied().collect();
        let mut page = |i: u32| -> Option<()> {
            if cancel.load(Ordering::Relaxed) { return None; }
            let id = if i == 0 { record(self.root_id) } else { tree.records[i as usize] };
            let skipped = tree.flags[i as usize] & UNREADABLE != 0;
            write_num(&mut out, id | ((skipped as u64) << 63));
            let at = out.len();
            write_num(&mut out, 0);
            for child in tree.children(i) {
                let rec = tree.records[child as usize];
                let name = tree.name(child);
                if rec == 0 || !valid_name(name) || out.len() > LIMIT { return None; }
                let dir = tree.is_dir(child);
                write_num(&mut out, rec | ((dir as u64) << 63));
                if !dir {
                    let src = owners.get(&child).copied().unwrap_or(child);
                    write_num(&mut out, tree.size(src));
                    write_num(&mut out, tree.allocated(src));
                }
                out.extend_from_slice(&(name.len() as u16).to_le_bytes());
                out.extend_from_slice(name.as_bytes());
            }
            let len = (out.len() - at - 8) as u64;
            out[at..at + 8].copy_from_slice(&len.to_le_bytes());
            Some(())
        };
        match changed {
            Some((dirs, gone)) => {
                for &id in dirs { page(id)?; }
                for &rec in gone {
                    write_num(&mut out, rec | GONE);
                    write_num(&mut out, 0);
                }
            }
            None => for i in 0..tree.len() as u32 { if tree.is_dir(i) { page(i)?; } },
        }
        if out.len() > LIMIT { return None; }
        let digest = blake3::hash(&out[48..]);
        let len = (out.len() - 48) as u64;
        out[..8].copy_from_slice(MAGIC);
        out[8..16].copy_from_slice(&len.to_le_bytes());
        out[16..48].copy_from_slice(digest.as_bytes());
        Some(out)
    }

    pub(super) fn save(&self, tree: &DiskTree, cancel: &AtomicBool) {
        if let Some(data) = self.frame(tree, 0, self.journal.next, None, cancel) {
            self.commit(&data, None, cancel);
        }
    }

    fn commit(&self, data: &[u8], append: Option<(u64, SystemTime)>, cancel: &AtomicBool) {
        let Some(dir) = self.path.parent() else { return };
        // Tabs can finish out of order. Never append a delta to a different snapshot.
        let write = || -> std::io::Result<()> {
            fs::create_dir_all(dir)?;
            let lock = File::options().create(true).truncate(false).write(true).open(dir.join("writer.lock"))?;
            if lock.try_lock().is_err() || cancel.load(Ordering::Relaxed) { return Ok(()); }
            if let Some((len, stamp)) = append {
                let mut f = File::options().append(true).open(&self.path)?;
                let m = f.metadata()?;
                if m.len() == len && m.modified()? == stamp {
                    f.write_all(data)?;
                    f.sync_data()?;
                }
            } else {
                let tmp = self.path.with_extension("tmp");
                let mut f = File::create(&tmp)?;
                f.write_all(data)?;
                f.sync_data()?;
                drop(f);
                fs::rename(&tmp, &self.path)?;
                trim(dir, &self.path);
            }
            Ok(())
        };
        if let Err(e) = write() { log::warn!("disk usage cache: write failed ({:?})", e.kind()); }
    }

    pub(super) fn refresh(&self, root: &Path, cancel: &AtomicBool, cached: &Mutex<Option<Summary>>) -> Option<DiskTree> {
        let start = std::time::Instant::now();
        let f = File::open(&self.path).ok()?;
        let meta = f.metadata().ok()?;
        if !meta.is_file() || meta.len() > LIMIT as u64 { return None; }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        f.take(meta.len()).read_to_end(&mut bytes).ok()?;
        let index = self.index(&bytes, cached, cancel)?;
        let loaded = start.elapsed();
        let (folders, next) = usn::disk_changes(root, self.journal.id, index.next, MAX_DIRS).ok()?;
        let dirty: HashSet<_> = folders.into_iter().map(record).collect();
        let (tree, changed) = restore(root, record(self.root_id), &index, &dirty, cancel, list).or_else(|| {
            log::info!("disk usage cache: incomplete listing, refreshing from disk");
            None
        })?;
        let refreshed = start.elapsed();
        let latest = usn::query(root)?;
        if latest.id != self.journal.id || latest.first > next || latest.next < next || usn::file_id(root)? != self.root_id {
            return None;
        }
        if next != index.next {
            // A folder that changed while it was outside the root (moved away, or in the Recycle Bin) was not listed, and the journal
            // does not name it again when it comes back: its old page has to go, or the old sizes return with it.
            let mut gone: HashSet<u64> = dirty.iter().copied().filter(|r| index.dirs.contains_key(r)).collect();
            for &i in &changed { gone.remove(&tree.records[i as usize]); }
            let delta = self.frame(&tree, index.next, next, Some((&changed, &gone)), cancel)?;
            if bytes.len() + delta.len() > LIMIT.min(index.base_len + (index.base_len / 4).max(1 << 20)) {
                if let Some(data) = self.frame(&tree, 0, next, None, cancel) { self.commit(&data, None, cancel); }
            } else {
                self.commit(&delta, Some((meta.len(), meta.modified().ok()?)), cancel);
            }
        }
        log::info!("disk usage cache: {} entries, {} directories listed, read {loaded:?}, refreshed {refreshed:?}, total {:?}",
            tree.len(), changed.len(), start.elapsed());
        Some(tree)
    }
}

// Keep the newest snapshots within a one GiB budget. Only our hash-named files are eligible.
fn trim(dir: &Path, keep: &Path) {
    let Ok(files) = fs::read_dir(dir) else { return };
    let mut entries = Vec::new();
    for file in files.flatten() {
        let path = file.path();
        if path.extension().is_none_or(|e| e != "rfdu") || !path.file_stem().and_then(|s| s.to_str())
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())) { continue; }
        if let Ok(m) = file.metadata() && m.is_file() {
            entries.push((path == keep, m.modified().ok(), m.len(), path));
        }
    }
    entries.sort_unstable();
    let mut total = 0;
    for (i, (_, _, len, path)) in entries.into_iter().rev().enumerate() {
        total += len;
        if i >= 32 || total > 1 << 30 { let _ = fs::remove_file(path); }
    }
}

fn restore(root: &Path, root_id: u64, index: &Index<'_>, dirty: &HashSet<u64>, cancel: &AtomicBool,
    list: impl Fn(&Path, &mut dyn FnMut(Found)) -> Result<(), u32>) -> Option<(DiskTree, Vec<u32>)> {
    let n = index.entries;
    let mut tree = DiskTree {
        root: root.to_path_buf(), parent: Vec::with_capacity(n), name_off: Vec::with_capacity(n),
        name_len: Vec::with_capacity(n), size: Vec::with_capacity(n), alloc: Vec::with_capacity(n),
        slot: Vec::with_capacity(n), flags: Vec::with_capacity(n), names: Vec::with_capacity(n * 20),
        records: Vec::with_capacity(n), link_targets: Vec::new(), skipped: 0, cancelled: false,
        dir_files: Vec::new(), dir_first: Vec::new(), dir_count: Vec::new(),
    };
    tree.push_cached(NONE, root_id, "", true, 0, 0)?;
    let mut changed = Vec::new();
    let mut visited = HashSet::with_capacity(index.dirs.len());
    // Parents precede children. Each directory's immediate children stay contiguous.
    let mut at = 0;
    while at < tree.len() {
        let i = at as u32;
        at += 1;
        if !tree.is_dir(i) { continue; }
        if cancel.load(Ordering::Relaxed) { return None; }
        let rec = tree.records[i as usize];
        if !visited.insert(rec) { return None; }
        let slot = tree.slot[i as usize] as usize;
        let first = tree.len();
        if !dirty.contains(&rec) && let Some(&(skipped, mut page)) = index.dirs.get(&rec) {
            if skipped {
                tree.skipped += 1;
                tree.flags[i as usize] |= UNREADABLE;
            }
            while !page.is_empty() {
                let tag = number(&mut page)?;
                let dir = tag >> 63 != 0;
                let id = record(tag);
                let (size, alloc) = if dir { (0, 0) } else { (number(&mut page)?, number(&mut page)?) };
                let len = u16::from_le_bytes(take(&mut page, 2)?.try_into().ok()?);
                let name = std::str::from_utf8(take(&mut page, len as usize)?).ok()?;
                tree.push_cached(i, id, name, dir, size, alloc)?;
            }
        } else {
            changed.push(i);
            if changed.len() > MAX_DIRS { return None; }
            let path = tree.path(i);
            // A rename, replacement or junction raced the journal read. Fall back rather
            // than attaching a different directory's contents under the old record.
            let identity = usn::file_id(&path).map(record);
            if identity.is_some_and(|id| id != rec) { return None; }
            let mut valid = true;
            let result = list(&path, &mut |d| {
                if !valid || d.name == "." || d.name == ".." || d.attrs & attrs::REPARSE_POINT != 0 { return; }
                let dir = d.attrs & attrs::DIRECTORY != 0;
                let alloc = allocated_bytes(&path, &d, None);
                valid = tree.push_cached(i, record(d.id as u64), &d.name, dir, if dir { 0 } else { d.size }, alloc).is_some();
            });
            if !valid { return None; }
            match result {
                Ok(()) if identity == Some(rec) => {}
                Err(code) if code == windows::Win32::Foundation::ERROR_ACCESS_DENIED.0 && first == tree.len() => {
                    // #7299: the helper may still be able to count these children on a full scan.
                    if index.dirs.get(&rec).is_some_and(|(_, page)| !page.is_empty()) { return None; }
                    tree.skipped += 1;
                    tree.flags[i as usize] |= UNREADABLE;
                }
                _ => return None,
            }
        }
        tree.dir_first[slot] = first as u32;
        tree.dir_count[slot] = (tree.len() - first) as u32;
    }

    // Only repeated record numbers need full path comparisons, as in from_mft.
    let max = tree.records.iter().copied().max()?;
    if max > 100_000_000 { return None; }
    let mut counts = vec![0u8; max as usize + 1];
    for &r in &tree.records { counts[r as usize] = counts[r as usize].saturating_add(1); }
    let mut links: Vec<_> = tree.records.iter().enumerate()
        .filter(|&(i, &r)| counts[r as usize] > 1 && !tree.is_dir(i as u32))
        .map(|(i, &r)| (r as u128, i as u32)).collect();
    links.sort_unstable();
    for group in links.chunk_by(|a, b| a.0 == b.0) {
        if cancel.load(Ordering::Relaxed) { return None; }
        tree.merge_links(group);
    }
    tree.total_up();
    Some((tree, changed))
}

impl DiskTree {
    fn push_cached(&mut self, parent: u32, record: u64, name: &str, dir: bool, size: u64, alloc: u64) -> Option<()> {
        if record == 0 || self.len() >= MAX_ENTRIES || (parent != NONE && !valid_name(name)) || name.len() > 1024 {
            return None;
        }
        let id = self.len() as u32;
        self.parent.push(parent);
        self.records.push(record);
        self.name_off.push(u32::try_from(self.names.len()).ok()?);
        self.name_len.push(name.len() as u16);
        self.names.extend_from_slice(name.as_bytes());
        self.slot.push(NONE);
        self.flags.push(if dir { DIR } else { 0 });
        self.size.push(size);
        self.alloc.push(alloc);
        if dir { self.new_slot(id); }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denied_listing_of_a_populated_page_requires_a_full_scan() {
        let root = super::super::tests::temp_tree("cache-denied");
        let Some(store) = Store::open(&root, root.clone()) else { fs::remove_dir_all(root).unwrap(); return };
        let stop = AtomicBool::new(false);
        let tree = DiskTree::build(&root, &stop, &Progress::default());
        let data = store.frame(&tree, 0, store.journal.next, None, &stop).unwrap();
        let index = store.index(&data, &Mutex::new(None), &stop).unwrap();
        let denied = |name: &str| {
            let dirty = HashSet::from([record(usn::file_id(&root.join(name)).unwrap())]);
            restore(&root, record(store.root_id), &index, &dirty, &stop,
                |_, _| Err(windows::Win32::Foundation::ERROR_ACCESS_DENIED.0))
        };
        assert_eq!(denied("empty").unwrap().0.skipped, 1);
        let result = denied("b");
        fs::remove_dir_all(root).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn persisted_pages_reconcile_changes_and_reject_incomplete_frames() {
        let root = super::super::tests::temp_tree("cache");
        let dir = root.with_file_name(format!("rf-cache-test-{}", std::process::id()));
        let make = || Store::open(&root, dir.clone());
        let Some(store) = make() else { fs::remove_dir_all(root).unwrap(); return };
        let stop = AtomicBool::new(false);
        let build = || DiskTree::build(&root, &stop, &Progress::default());
        let summary = Mutex::new(None);
        let initial = build();
        store.save(&initial, &stop);
        let first = fs::read(&store.path).unwrap();
        assert!(store.index(&first[..first.len()-1], &summary, &stop).is_none());
        let mut bad = first.clone();
        bad[50] ^= 1;
        assert!(store.index(&bad, &summary, &stop).is_none());
        let mut lost = make().unwrap();
        lost.journal.first = store.journal.next + 1;
        assert!(lost.index(&first, &summary, &stop).is_none());
        fs::write(root.join("a/one.bin"), [7; 1234]).unwrap();
        fs::rename(root.join("a/deep/two.mp4"), root.join("b/moved.mp4")).unwrap();
        fs::remove_file(root.join("top.txt")).unwrap();
        fs::create_dir_all(root.join("c/new")).unwrap();
        fs::write(root.join("c/new/한글"), [2; 78]).unwrap();
        fs::hard_link(root.join("a/one.bin"), root.join("b/hard.bin")).unwrap();
        let check = || {
            let actual = make().unwrap().refresh(&root, &stop, &summary).expect("journal catch-up");
            let expected = build();
            assert_eq!(actual.len(), expected.len());
            for i in 0..expected.len() as u32 {
                let j = actual.find(&expected.path(i)).unwrap();
                assert_eq!((actual.size(j), actual.allocated(j), actual.files(j)),
                    (expected.size(i), expected.allocated(i), expected.files(i)), "{:?}", expected.path(i));
            }
        };
        check();
        assert_eq!(summary.lock().as_ref().unwrap().2, initial.size(0));
        let delta = fs::read(&store.path).unwrap();
        assert!(delta.len() > first.len() && delta.starts_with(&first));
        fs::remove_file(root.join("a/one.bin")).unwrap();
        fs::rename(root.join("c"), root.join("renamed")).unwrap();
        fs::remove_dir_all(root.join("a/deep")).unwrap();
        check();
        check();
        // #7299: the edit and the moves fall in three separate journal intervals.
        let outside = dir.join("outside");
        fs::rename(root.join("b"), &outside).unwrap();
        check();
        fs::write(outside.join("moved.mp4"), [9; 4321]).unwrap();
        check();
        fs::rename(outside, root.join("b")).unwrap();
        check();
        let data = fs::read(&store.path).unwrap();
        let current = make().unwrap();
        let index = current.index(&data, &summary, &stop).unwrap();
        let (_, unchanged) = restore(&root, record(store.root_id), &index, &HashSet::new(), &stop, list).unwrap();
        assert!(unchanged.is_empty());
        let dirty = HashSet::from([record(usn::file_id(&root.join("b")).unwrap())]);
        let (_, listed) = restore(&root, record(store.root_id), &index, &dirty, &stop, list).unwrap();
        assert_eq!(listed.len(), 1);
        // a folder that changes outside the root, and its subfolder, come back with what they hold now
        let away = dir.join("away");
        fs::create_dir_all(root.join("b/sub")).unwrap();
        fs::write(root.join("b/sub/five.bin"), [5; 500]).unwrap();
        check();
        fs::rename(root.join("b"), &away).unwrap();
        check();
        let before = fs::metadata(&store.path).unwrap().len();
        fs::write(away.join("more.bin"), [6; 6000]).unwrap();
        fs::write(away.join("sub/more.bin"), [7; 7000]).unwrap();
        check();
        assert!(fs::metadata(&store.path).unwrap().len() < before + 1000, "only what no longer holds is written");
        fs::rename(&away, root.join("b")).unwrap();
        check();
        let data = fs::read(&store.path).unwrap();
        stop.store(true, Ordering::Relaxed);
        current.save(&initial, &stop);
        assert_eq!(data, fs::read(&store.path).unwrap());
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }
}
