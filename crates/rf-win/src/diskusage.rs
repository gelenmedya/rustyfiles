//! Disk usage: where the space under a folder goes (the "Show disk usage" view).
//!
//! The folder is walked in parallel by a few below-normal-priority rayon threads (the same
//! recipe as the name index and the folder sizes: reparse points neither counted nor followed,
//! unreadable folders skipped) and kept as a compact struct-of-arrays tree: 85 bytes per entry
//! with its name (measured on C:\Windows, `examples/diskusage_mem.rs`), so a million files cost
//! under 100 MB.
//!
//! Every directory's entries get a contiguous run of ids, reserved when the directory is
//! listed. A parent is therefore always listed before its children, its id is smaller than
//! theirs, and one backwards pass over the ids adds every entry to its parent: folder totals
//! need no recursion. A directory's children are a plain id range.
//!
//! A directory is listed with `GetFileInformationByHandleEx(FileIdExtdDirectoryInfo)` ([`list`]):
//! besides what `FindFirstFileExW` gives, it says each file's size on disk as the file system
//! counts it and its file id, at the same speed. The size on disk is therefore the real one: a
//! file kept inside its MFT record (100 bytes) takes 104 bytes, not a whole 4 KB cluster, and a
//! compressed or sparse file takes what it takes (a file compressed by Windows' CompactOS lists 0
//! and is asked for on its own, see [`walk`]). Hard links share their file id, so on a local NTFS
//! or ReFS volume a file with several names is counted once, at the name with the smallest path
//! (issue 1155); its other names stay in the list with nothing counted for them.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use parking_lot::Mutex;
use rf_core::attrs;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_INVALID_FUNCTION, ERROR_INVALID_LEVEL, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, ERROR_NOT_SUPPORTED, GetLastError,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_EXTD_DIR_INFO, FILE_LIST_DIRECTORY, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FileIdExtdDirectoryInfo, GetDriveTypeW, GetFileInformationByHandleEx, GetVolumeInformationW,
    GetVolumePathNameW, OPEN_EXISTING,
};
use windows::core::PCWSTR;

use crate::search::for_each_raw;
use crate::wide::{from_wide, long_path};

const DIR: u8 = 1;
/// A further name (hard link) of a file already counted at another place in the tree.
const LINK: u8 = 2;
/// No parent: the root.
const NONE: u32 = u32::MAX;

/// Which size ranks and measures the entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Metric {
    /// What the files hold.
    #[default]
    Logical,
    /// What they take on the disk (whole clusters).
    OnDisk,
}

/// What the walk has found so far, readable from any thread while it runs.
#[derive(Default)]
pub struct Progress {
    pub entries: AtomicU64,
    pub bytes: AtomicU64,
}

/// The finished tree. Id 0 is the folder that was walked.
pub struct DiskTree {
    root: PathBuf,
    parent: Vec<u32>,
    name_off: Vec<u32>,
    name_len: Vec<u16>,
    size: Vec<u64>,
    /// Size on disk: a file's own, a folder's total.
    alloc: Vec<u64>,
    /// A folder's place in the folder-only arrays below; `NONE` for files. Most entries are
    /// files, which need neither a file count nor a child range: 12 bytes less for each of them.
    slot: Vec<u32>,
    /// Per folder (by slot): files below, children `first..first + count`.
    dir_files: Vec<u32>,
    dir_first: Vec<u32>,
    dir_count: Vec<u32>,
    flags: Vec<u8>,
    names: Vec<u8>,
    /// Folders that could not be listed (access denied and the like).
    skipped: u32,
    cancelled: bool,
}

/// One listed directory, waiting to be put into the arrays.
struct Chunk {
    base: u32,
    parent: u32,
    names: Vec<u8>,
    lens: Vec<u16>,
    sizes: Vec<u64>,
    allocs: Vec<u64>,
    /// File ids of the files that have one (0: not known), by their place in this listing.
    ids: Vec<(u32, u128)>,
    flags: Vec<u8>,
}

struct Build<'a> {
    next: &'a AtomicU32,
    chunks: &'a Mutex<Vec<Chunk>>,
    cancel: &'a AtomicBool,
    progress: &'a Progress,
    skipped: &'a AtomicU32,
    /// For a listing that does not say the size on disk: the size rounded up to whole clusters.
    cluster: Option<u64>,
}

/// One entry of a directory listing.
struct Found {
    name: String,
    attrs: u32,
    size: u64,
    /// Size on disk; `None` when the listing does not say it.
    alloc: Option<u64>,
    /// File id (hard links share it); 0 when not known.
    id: u128,
}

/// Bytes of the listing buffer of each walking thread. With FileFullDirectoryInfo, whose entries
/// are a little smaller, 4 KB and 256 KB measured the same on a 1.6 million entry C: drive
/// (`examples/diskusage_bench.rs`, warm cache); 64 KB keeps a big folder to a few calls.
const LIST_BUF: usize = 64 * 1024;

thread_local! {
    static LIST: RefCell<Vec<u64>> = RefCell::new(vec![0u64; LIST_BUF / 8]);
}

// Byte offsets in a FILE_ID_EXTD_DIR_INFO entry.
const EOF_AT: usize = std::mem::offset_of!(FILE_ID_EXTD_DIR_INFO, EndOfFile);
const ALLOC_AT: usize = std::mem::offset_of!(FILE_ID_EXTD_DIR_INFO, AllocationSize);
const ATTRS_AT: usize = std::mem::offset_of!(FILE_ID_EXTD_DIR_INFO, FileAttributes);
const NAME_LEN_AT: usize = std::mem::offset_of!(FILE_ID_EXTD_DIR_INFO, FileNameLength);
const ID_AT: usize = std::mem::offset_of!(FILE_ID_EXTD_DIR_INFO, FileId);
const NAME_AT: usize = std::mem::offset_of!(FILE_ID_EXTD_DIR_INFO, FileName);

/// Lists `dir` (`.` and `..` included) with `GetFileInformationByHandleEx(FileIdExtdDirectoryInfo)`.
/// A file system that does not answer that class on the first call is listed with
/// `FindFirstFileExW` instead, with no size on disk and no file id. `Err` holds the Win32 error
/// of a folder that could not be read.
fn list(dir: &Path, f: &mut dyn FnMut(Found)) -> Result<(), u32> {
    let path = long_path(dir);
    let Ok(h) = (unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            FILE_LIST_DIRECTORY.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            // a folder can only be opened with this flag; it grants nothing unless the backup
            // privilege is enabled, which nothing here does
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    }) else {
        return Err(unsafe { GetLastError() }.0);
    };
    let r = LIST.with_borrow_mut(|buf| {
        let bytes = std::mem::size_of_val(buf.as_slice());
        let base = buf.as_mut_ptr() as *mut u8;
        let mut first = true;
        loop {
            if unsafe { GetFileInformationByHandleEx(h, FileIdExtdDirectoryInfo, base.cast(), bytes as u32) }.is_err() {
                let e = unsafe { GetLastError() };
                break if e == ERROR_NO_MORE_FILES {
                    Ok(true)
                } else if first && [ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, ERROR_INVALID_LEVEL].contains(&e) {
                    Ok(false)
                } else {
                    Err(e.0)
                };
            }
            first = false;
            // every field is read on its own, unaligned and inside the buffer: the struct's
            // declared size (with its one-character FileName) may run past the last entry
            let mut at = 0usize;
            while at + NAME_AT <= bytes {
                let field = |off: usize, len: usize| -> &[u8] { unsafe { std::slice::from_raw_parts(base.add(at + off), len) } };
                let u32_at = |off: usize| u32::from_le_bytes(field(off, 4).try_into().unwrap());
                let u64_at = |off: usize| u64::from_le_bytes(field(off, 8).try_into().unwrap());
                let name_len = (u32_at(NAME_LEN_AT) as usize).min(bytes - (at + NAME_AT)) / 2;
                let units = field(NAME_AT, name_len * 2).as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c));
                let name: String = char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect();
                f(Found {
                    name,
                    attrs: u32_at(ATTRS_AT),
                    size: u64_at(EOF_AT),
                    alloc: Some(u64_at(ALLOC_AT)),
                    id: u128::from_le_bytes(field(ID_AT, 16).try_into().unwrap()),
                });
                let next = u32_at(0) as usize;
                if next == 0 {
                    break;
                }
                at += next;
            }
        }
    });
    unsafe {
        let _ = CloseHandle(h);
    }
    match r {
        Ok(true) => Ok(()),
        Ok(false) => for_each_raw(dir, |d| {
            f(Found {
                name: from_wide(&d.cFileName),
                attrs: d.dwFileAttributes,
                size: ((d.nFileSizeHigh as u64) << 32) | d.nFileSizeLow as u64,
                alloc: None,
                id: 0,
            })
        }),
        Err(e) => Err(e),
    }
}

/// Whether the file ids under `root` name one file each: a local NTFS or ReFS volume. On a network
/// share the server may join several file systems whose ids collide, and two different files
/// would then be taken for one.
fn ids_name_one_file(root: &Path) -> bool {
    // GetDriveTypeW's answer for a network drive
    const DRIVE_REMOTE: u32 = 4;
    let src = crate::wide::wide(root);
    let mut vol = [0u16; 261];
    let mut fs = [0u16; 32];
    unsafe {
        GetVolumePathNameW(PCWSTR(src.as_ptr()), &mut vol).is_ok()
            && GetDriveTypeW(PCWSTR(vol.as_ptr())) != DRIVE_REMOTE
            && GetVolumeInformationW(PCWSTR(vol.as_ptr()), None, None, None, None, Some(&mut fs)).is_ok()
            && matches!(from_wide(&fs).to_ascii_uppercase().as_str(), "NTFS" | "REFS")
    }
}

fn walk<'s>(sc: &rayon::Scope<'s>, b: &'s Build<'s>, dir: PathBuf, id: u32) {
    if b.cancel.load(Ordering::Relaxed) {
        return;
    }
    let (mut names, mut lens, mut sizes, mut allocs, mut ids, mut flags, mut subs) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut bytes, mut entries) = (0u64, 0u64);
    let r = list(&dir, &mut |d| {
        if d.name == "." || d.name == ".." {
            return;
        }
        let a = d.attrs;
        if a & attrs::REPARSE_POINT != 0 {
            return;
        }
        let name = d.name;
        let is_dir = a & attrs::DIRECTORY != 0;
        let size = if is_dir { 0 } else { d.size };
        let alloc = match d.alloc {
            _ if is_dir => 0,
            // A file compressed by Windows (CompactOS, `compact /exe`) lists 0 bytes on disk: its data
            // lives in a stream of its own (measured: a 1.36 MB text file listed 0, GetCompressedFileSizeW
            // said 98304). Ask for that one file as Properties does; not for cloud placeholders, which
            // also take 0 and must not be opened.
            Some(0) if size > 0 && a & (attrs::OFFLINE | attrs::RECALL_ON_OPEN | attrs::RECALL_ON_DATA_ACCESS) == 0 => {
                crate::fileinfo::size_on_disk(&dir.join(&name)).unwrap_or(0)
            }
            Some(n) => n,
            None => b.cluster.map_or(size, |cl| size.div_ceil(cl) * cl),
        };
        if is_dir {
            subs.push((flags.len() as u32, name.clone()));
        } else if d.id != 0 {
            ids.push((flags.len() as u32, d.id));
        }
        lens.push(name.len().min(u16::MAX as usize) as u16);
        names.extend_from_slice(&name.as_bytes()[..name.len().min(u16::MAX as usize)]);
        sizes.push(size);
        allocs.push(alloc);
        flags.push(if is_dir { DIR } else { 0 });
        bytes += size;
        entries += 1;
    });
    if r.is_err() {
        b.skipped.fetch_add(1, Ordering::Relaxed);
    }
    if lens.is_empty() {
        return;
    }
    b.progress.entries.fetch_add(entries, Ordering::Relaxed);
    b.progress.bytes.fetch_add(bytes, Ordering::Relaxed);
    let base = b.next.fetch_add(lens.len() as u32, Ordering::Relaxed);
    for (k, name) in subs {
        let sub = dir.join(name);
        let child = base + k;
        sc.spawn(move |sc| walk(sc, b, sub, child));
    }
    b.chunks.lock().push(Chunk { base, parent: id, names, lens, sizes, allocs, ids, flags });
}

fn pool() -> rayon::ThreadPool {
    rayon::ThreadPoolBuilder::new()
        .num_threads(std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(4, 8))
        .thread_name(|i| format!("rf-diskusage-{i}"))
        .start_handler(|_| unsafe {
            use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        })
        .build()
        .expect("disk usage thread pool")
}

impl DiskTree {
    /// Walks `root` (blocking; `cancel` stops it early, and the tree then holds what was found
    /// so far, see [`DiskTree::cancelled`]). `progress` is updated as directories are listed.
    pub fn build(root: &Path, cancel: &AtomicBool, progress: &Progress) -> DiskTree {
        let next = AtomicU32::new(1);
        let chunks = Mutex::new(Vec::new());
        let skipped = AtomicU32::new(0);
        let cluster = crate::foldersize::cluster_size(root);
        let b = Build { next: &next, chunks: &chunks, cancel, progress, skipped: &skipped, cluster };
        pool().scope(|sc| walk(sc, &b, root.to_path_buf(), 0));
        let total = next.load(Ordering::Relaxed) as usize;
        let mut chunks = chunks.into_inner();
        chunks.sort_unstable_by_key(|c| c.base);
        let dirs = 1 + chunks.iter().map(|c| c.flags.iter().filter(|&&f| f & DIR != 0).count()).sum::<usize>();
        let mut ids: Vec<(u128, u32)> = Vec::with_capacity(chunks.iter().map(|c| c.ids.len()).sum());
        let mut t = DiskTree {
            root: root.to_path_buf(),
            parent: vec![NONE; total],
            name_off: vec![0; total],
            name_len: vec![0; total],
            size: vec![0; total],
            alloc: vec![0; total],
            slot: vec![NONE; total],
            dir_files: Vec::with_capacity(dirs),
            dir_first: Vec::with_capacity(dirs),
            dir_count: Vec::with_capacity(dirs),
            flags: vec![0; total],
            names: Vec::with_capacity(chunks.iter().map(|c| c.names.len()).sum()),
            skipped: skipped.load(Ordering::Relaxed),
            cancelled: cancel.load(Ordering::Relaxed),
        };
        t.flags[0] = DIR;
        t.new_slot(0);
        // chunks in id order: a folder's own entry (in its parent's listing) is laid out, and
        // gets its slot, before its listing comes
        for c in chunks {
            let ps = t.slot[c.parent as usize] as usize;
            t.dir_count[ps] = c.lens.len() as u32;
            t.dir_first[ps] = c.base;
            let mut off = 0usize;
            for (k, (&len, &f)) in c.lens.iter().zip(&c.flags).enumerate() {
                let i = c.base as usize + k;
                t.parent[i] = c.parent;
                t.name_off[i] = t.names.len() as u32;
                t.name_len[i] = len;
                t.flags[i] = f;
                t.names.extend_from_slice(&c.names[off..off + len as usize]);
                off += len as usize;
                if f & DIR == 0 {
                    t.size[i] = c.sizes[k];
                    t.alloc[i] = c.allocs[k];
                } else {
                    t.new_slot(i as u32);
                }
            }
            ids.extend(c.ids.iter().map(|&(k, id)| (id, c.base + k)));
        }
        // one file under several names (hard links): one name keeps the sizes, the others count
        // nothing. All names lie on one volume (reparse points are not followed); only a local
        // NTFS or ReFS volume is trusted to give every file an id of its own (a network share can
        // join several file systems whose ids collide).
        if ids_name_one_file(root) {
            ids.sort_unstable();
            for group in ids.chunk_by(|a, b| a.0 == b.0).filter(|g| g.len() > 1) {
                t.merge_links(group);
            }
        }
        drop(ids);
        // ids reserved by a cancelled walk but never filled keep parent NONE and size 0; a
        // child's id is always greater than its parent's, so one pass backwards totals everything
        for i in (1..total).rev() {
            let p = t.parent[i];
            if p != NONE {
                let ps = t.slot[p as usize] as usize;
                let (size, alloc, files) = (t.size[i], t.alloc[i], t.files(i as u32));
                t.size[p as usize] += size;
                t.alloc[p as usize] += alloc;
                t.dir_files[ps] = t.dir_files[ps].saturating_add(files);
            }
        }
        t
    }

    /// The names of one file (`group`: its file id and their tree ids): the one with the smallest
    /// path keeps the sizes, so two scans of the same tree agree whatever order the threads
    /// listed it in; the others are marked as further names and count nothing.
    fn merge_links(&mut self, group: &[(u128, u32)]) {
        let Some(keep) = group.iter().map(|&(_, i)| i).min_by_key(|&i| self.path(i)) else { return };
        let (mut size, mut alloc) = (self.size[keep as usize], self.alloc[keep as usize]);
        // NTFS updates the sizes in a name's directory entry when the file is changed through that
        // name: a link in another folder keeps its old sizes (measured: a 1 MB append through one
        // name left the other at 1 byte). Names that disagree: ask the file itself.
        if group.iter().any(|&(_, i)| self.size[i as usize] != size) {
            let p = self.path(keep);
            match std::fs::metadata(&p) {
                Ok(m) => {
                    size = m.len();
                    alloc = crate::fileinfo::size_on_disk(&p).unwrap_or(alloc);
                }
                Err(_) => {
                    size = group.iter().map(|&(_, i)| self.size[i as usize]).max().unwrap_or(size);
                    alloc = group.iter().map(|&(_, i)| self.alloc[i as usize]).max().unwrap_or(alloc);
                }
            }
        }
        for &(_, i) in group {
            let i = i as usize;
            if i == keep as usize {
                (self.size[i], self.alloc[i]) = (size, alloc);
            } else {
                self.flags[i] |= LINK;
                (self.size[i], self.alloc[i]) = (0, 0);
            }
        }
    }

    fn new_slot(&mut self, i: u32) {
        self.slot[i as usize] = self.dir_files.len() as u32;
        self.dir_files.push(0);
        self.dir_first.push(0);
        self.dir_count.push(0);
    }

    pub fn root_path(&self) -> &Path {
        &self.root
    }

    /// Entries, the root included.
    pub fn len(&self) -> usize {
        self.parent.len()
    }

    pub fn is_empty(&self) -> bool {
        self.parent.len() <= 1
    }

    /// The walk was stopped before it finished.
    pub fn cancelled(&self) -> bool {
        self.cancelled
    }

    /// Folders that could not be read.
    pub fn skipped(&self) -> u32 {
        self.skipped
    }

    /// Bytes held (arrays and names).
    pub fn memory(&self) -> usize {
        let n = self.parent.capacity();
        n * (4 + 4 + 2 + 8 + 8 + 4 + 1) + self.dir_files.capacity() * (4 + 4 + 4) + self.names.capacity()
    }

    pub fn name(&self, i: u32) -> &str {
        let (o, l) = (self.name_off[i as usize] as usize, self.name_len[i as usize] as usize);
        // names are written from Strings; a name cut at the length limit may end inside a
        // character, which reads as empty rather than panicking
        std::str::from_utf8(&self.names[o..o + l]).unwrap_or("")
    }

    pub fn is_dir(&self, i: u32) -> bool {
        self.flags[i as usize] & DIR != 0
    }

    pub fn parent(&self, i: u32) -> Option<u32> {
        Some(self.parent[i as usize]).filter(|&p| p != NONE)
    }

    pub fn size(&self, i: u32) -> u64 {
        self.size[i as usize]
    }

    pub fn allocated(&self, i: u32) -> u64 {
        self.alloc[i as usize]
    }

    /// A further name (hard link) of a file counted at another place in the tree: its sizes
    /// read 0 here.
    pub fn is_extra_link(&self, i: u32) -> bool {
        self.flags[i as usize] & LINK != 0
    }

    pub fn weight(&self, i: u32, m: Metric) -> u64 {
        match m {
            Metric::Logical => self.size(i),
            Metric::OnDisk => self.allocated(i),
        }
    }

    /// Files below `i` (1 for a file).
    pub fn files(&self, i: u32) -> u32 {
        match self.slot[i as usize] {
            // a file counts itself; a reserved id a cancelled walk never filled counts nothing, nor
            // does a further name of a file counted elsewhere
            NONE => (self.parent[i as usize] != NONE && self.flags[i as usize] & LINK == 0) as u32,
            d => self.dir_files[d as usize],
        }
    }

    /// The ids of `i`'s direct children (empty for files and empty folders).
    pub fn children(&self, i: u32) -> std::ops::Range<u32> {
        match self.slot[i as usize] {
            NONE => 0..0,
            d => {
                let f = self.dir_first[d as usize];
                f..f + self.dir_count[d as usize]
            }
        }
    }

    /// `i`'s children, biggest first (ties by name, plain byte order: this runs on every redraw
    /// of a big folder).
    pub fn sorted_children(&self, i: u32, m: Metric) -> Vec<u32> {
        let mut v: Vec<u32> = self.children(i).collect();
        v.sort_unstable_by(|&a, &b| self.weight(b, m).cmp(&self.weight(a, m)).then_with(|| self.name(a).cmp(self.name(b))));
        v
    }

    /// Full path of `i`.
    pub fn path(&self, i: u32) -> PathBuf {
        let mut parts = Vec::new();
        let mut cur = i;
        while let Some(p) = self.parent(cur) {
            parts.push(cur);
            cur = p;
        }
        let mut path = self.root.clone();
        for &c in parts.iter().rev() {
            path.push(self.name(c));
        }
        path
    }

    /// Id of the entry at `path` if it lies in the tree.
    pub fn find(&self, path: &Path) -> Option<u32> {
        let rel = path.strip_prefix(&self.root).ok()?;
        let mut cur = 0u32;
        for comp in rel.components() {
            let want = comp.as_os_str().to_string_lossy();
            cur = self.children(cur).find(|&c| self.name(c).eq_ignore_ascii_case(&want))?;
        }
        Some(cur)
    }
}

/// A walk running in the background. Dropping it (closing the tab) stops the walk.
pub struct DiskScan {
    cancel: Arc<AtomicBool>,
    progress: Arc<Progress>,
    result: Arc<Mutex<Option<DiskTree>>>,
}

impl DiskScan {
    pub fn start(root: PathBuf) -> DiskScan {
        let scan = DiskScan { cancel: Arc::default(), progress: Arc::default(), result: Arc::default() };
        let (cancel, progress, result) = (scan.cancel.clone(), scan.progress.clone(), scan.result.clone());
        let _ = std::thread::Builder::new().name("rf-diskusage".into()).spawn(move || {
            let t = DiskTree::build(&root, &cancel, &progress);
            *result.lock() = Some(t);
        });
        scan
    }

    /// (entries, bytes) found so far.
    pub fn progress(&self) -> (u64, u64) {
        (self.progress.entries.load(Ordering::Relaxed), self.progress.bytes.load(Ordering::Relaxed))
    }

    /// The tree once the walk has finished (taken: later calls return `None`).
    pub fn take(&self) -> Option<DiskTree> {
        self.result.lock().take()
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Drop for DiskScan {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_tree(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("rf-diskusage-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("a/deep")).unwrap();
        fs::create_dir_all(root.join("b")).unwrap();
        fs::create_dir_all(root.join("empty")).unwrap();
        fs::write(root.join("top.txt"), vec![1u8; 100]).unwrap();
        fs::write(root.join("a/one.bin"), vec![1u8; 1000]).unwrap();
        fs::write(root.join("a/deep/two.mp4"), vec![1u8; 5000]).unwrap();
        fs::write(root.join("a/deep/three.dll"), vec![1u8; 20]).unwrap();
        fs::write(root.join("b/four.zip"), vec![1u8; 300]).unwrap();
        root
    }

    fn build(root: &Path) -> DiskTree {
        DiskTree::build(root, &AtomicBool::new(false), &Progress::default())
    }

    #[test]
    fn totals_are_subtree_sums() {
        let root = temp_tree("totals");
        let progress = Progress::default();
        let t = DiskTree::build(&root, &AtomicBool::new(false), &progress);
        // 4 folders (a, deep, b, empty) + 5 files + the root
        assert_eq!(t.len(), 10);
        assert_eq!(progress.entries.load(Ordering::Relaxed), 9);
        assert_eq!(progress.bytes.load(Ordering::Relaxed), 6420);
        assert_eq!(t.size(0), 6420);
        assert_eq!(t.files(0), 5);
        let a = t.find(&root.join("a")).unwrap();
        assert_eq!(t.size(a), 6020);
        assert_eq!(t.files(a), 3);
        let deep = t.find(&root.join("a").join("deep")).unwrap();
        assert_eq!(t.size(deep), 5020);
        assert_eq!(t.parent(deep), Some(a));
        assert_eq!(t.path(deep), root.join("a").join("deep"));
        let empty = t.find(&root.join("empty")).unwrap();
        assert!(t.is_dir(empty) && t.size(empty) == 0 && t.children(empty).is_empty());
        // children sum to the parent (on disk may be below the logical size: a small file kept in
        // its MFT record, a compressed one)
        for i in 0..t.len() as u32 {
            if t.is_dir(i) {
                assert_eq!(t.children(i).map(|c| t.size(c)).sum::<u64>(), t.size(i));
                assert_eq!(t.children(i).map(|c| t.allocated(c)).sum::<u64>(), t.allocated(i));
            }
        }
        // a 5000-byte file does not fit in an MFT record: whole clusters on disk
        let two = t.find(&root.join("a").join("deep").join("two.mp4")).unwrap();
        assert!(t.allocated(two) >= 5000);
        let order: Vec<&str> = t.sorted_children(0, Metric::Logical).into_iter().map(|c| t.name(c)).collect();
        assert_eq!(order, ["a", "b", "top.txt", "empty"]);
        assert!(t.memory() > 0 && !t.cancelled());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_hard_linked_file_counts_once() {
        let root = temp_tree("links");
        // b/four.zip (300 bytes) gets a second name in a/
        fs::hard_link(root.join("b/four.zip"), root.join("a/four-link.zip")).unwrap();
        let t = build(&root);
        // the same totals as without the link: 6420 bytes in 5 files
        assert_eq!(t.size(0), 6420);
        assert_eq!(t.files(0), 5);
        let (a, b) = (t.find(&root.join("a")).unwrap(), t.find(&root.join("b")).unwrap());
        let (link, four) = (t.find(&root.join("a/four-link.zip")).unwrap(), t.find(&root.join("b/four.zip")).unwrap());
        // the name with the smallest path keeps the size, whatever order the walk took
        let (kept, extra) = (link, four);
        assert_eq!((t.size(kept), t.is_extra_link(kept)), (300, false));
        assert_eq!((t.size(extra), t.allocated(extra), t.files(extra), t.is_extra_link(extra)), (0, 0, 0, true));
        assert_eq!(t.size(a) + t.size(b), 6320);
        assert_eq!(t.allocated(0), t.children(0).map(|c| t.allocated(c)).sum::<u64>());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_link_with_an_old_size_in_its_folder_counts_the_file_as_it_is() {
        let root = temp_tree("stale");
        // x/a.log gets a second name in y/; growing the file through y/ leaves x/'s entry at 1 byte
        fs::create_dir_all(root.join("x")).unwrap();
        fs::create_dir_all(root.join("y")).unwrap();
        fs::write(root.join("x/a.log"), b"x").unwrap();
        fs::hard_link(root.join("x/a.log"), root.join("y/b.log")).unwrap();
        {
            use std::io::Write as _;
            let mut f = fs::OpenOptions::new().append(true).open(root.join("y/b.log")).unwrap();
            f.write_all(&vec![0u8; 100_000]).unwrap();
        }
        let t = build(&root);
        let kept = t.find(&root.join("x/a.log")).unwrap();
        assert_eq!(t.size(kept), 100_001);
        assert!(t.is_extra_link(t.find(&root.join("y/b.log")).unwrap()));
        // 6420 bytes of the fixture and the one file
        assert_eq!(t.size(0), 6420 + 100_001);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_folder_is_an_empty_tree() {
        let t = build(Path::new(r"C:\rf-diskusage-no-such-folder"));
        assert!(t.is_empty());
        assert_eq!(t.size(0), 0);
        assert_eq!(t.skipped(), 1);
    }

    #[test]
    fn cancel_stops_the_walk() {
        let root = temp_tree("cancel");
        let t = DiskTree::build(&root, &AtomicBool::new(true), &Progress::default());
        assert!(t.cancelled());
        assert!(t.len() <= 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn dropping_a_scan_cancels_and_a_scan_finishes() {
        let root = temp_tree("scan");
        let scan = DiskScan::start(root.clone());
        let mut tree = None;
        for _ in 0..200 {
            tree = scan.take();
            if tree.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert_eq!(tree.expect("scan finished").size(0), 6420);
        assert_eq!(scan.progress().0, 9);
        drop(scan);
        let _ = fs::remove_dir_all(&root);
    }
}
