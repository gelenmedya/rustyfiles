//! A saved copy or move (#4582). The plan is durable before the first file is written.
//! The numbers after it are hints for the prompt. Only a byte comparison can spare a copy.
use super::{Run, SourceVersion, Totals, check_move_destination, copy_file, walk};
use crate::fastcopy::{Interrupted, SourceAway, Verify};
use crate::fileops::{Tracker, Transfer};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, Metadata};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, atomic::{AtomicUsize, Ordering}};
use std::time::{Duration, Instant, SystemTime};

static DIR: OnceLock<PathBuf> = OnceLock::new();

pub fn set_journal_dir(dir: PathBuf) {
    let _ = DIR.set(dir);
}

/// The Status Center can offer Try again without waiting for the next launch.
#[derive(Debug)]
pub struct Pending(pub Interrupted);

impl std::fmt::Display for Pending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Transfer interrupted")
    }
}

#[derive(Debug)]
pub struct WrongDrive(pub PathBuf);

// A mount point and a device number can both be reused by the next USB stick.
// Without a filesystem UUID, only the same live mount in this boot qualifies.
#[derive(Serialize, Deserialize, PartialEq)]
enum Volume {
    Uuid(String, Option<String>),
    Mount(String, u64),
}

fn volume(path: &Path, dev: u64) -> io::Result<Volume> {
    let data = crate::devices::udev(&format!("{}:{}", libc::major(dev), libc::minor(dev)));
    let uuid = data.get("ID_FS_UUID").cloned().or_else(|| {
        fs::read_dir("/dev/disk/by-uuid").ok()?.flatten().find_map(|e| {
            (fs::metadata(e.path()).ok()?.rdev() == dev).then(|| e.file_name().to_string_lossy().into_owned())
        })
    });
    if let Some(id) = uuid.filter(|s| !s.is_empty()) {
        return Ok(Volume::Uuid(id, data.get("ID_SERIAL").cloned()));
    }
    let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())?;
    let mut stat = std::mem::MaybeUninit::<libc::statx>::uninit();
    // SAFETY: name is terminated and statx initializes stat on success.
    let stat = unsafe {
        if libc::statx(libc::AT_FDCWD, name.as_ptr(), 0, libc::STATX_MNT_ID_UNIQUE, stat.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        stat.assume_init()
    };
    if stat.stx_mask & libc::STATX_MNT_ID_UNIQUE == 0 {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok(Volume::Mount(fs::read_to_string("/proc/sys/kernel/random/boot_id")?, stat.stx_mnt_id))
}

// Linux names need not be UTF-8. Keep their exact bytes, including on a later launch.
mod name {
    use serde::Deserialize;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};
    pub fn serialize<S: serde::Serializer>(path: &Path, s: S) -> Result<S::Ok, S::Error> {
        match path.to_str() {
            Some(text) => s.serialize_str(text),
            None => s.serialize_bytes(path.as_os_str().as_bytes()),
        }
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<PathBuf, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Name { Text(String), Bytes(Vec<u8>) }
        Ok(match Name::deserialize(d)? {
            Name::Text(text) => text.into(),
            Name::Bytes(bytes) => std::ffi::OsString::from_vec(bytes).into(),
        })
    }
}

#[derive(Serialize, Deserialize)]
struct Drive {
    #[serde(with = "name")]
    at: PathBuf,
    id: Volume,
}

#[derive(Serialize, Deserialize)]
struct Item {
    #[serde(with = "name")]
    src: PathBuf,
    #[serde(with = "name")]
    dst: PathBuf,
    root: bool,
    drive: usize,
    // A folder's dates change when a move removes a child.
    file: Option<(u64, i64, i64, bool)>,
}

fn stamp(md: &Metadata) -> Option<(u64, i64, i64, bool)> {
    (!md.is_dir()).then(|| (md.len(), md.mtime(), md.mtime_nsec(), md.is_symlink()))
}

#[derive(Serialize, Deserialize)]
struct Plan {
    moving: bool,
    verify: u8,
    drives: Vec<Drive>, // destination first, then one entry per source volume
    items: Vec<Item>,
}

impl Plan {
    fn check(&self) -> Result<Vec<u64>> {
        self.drives.iter().map(|drive| {
            let at = &drive.at;
            let dev = fs::metadata(at).map_err(|_| SourceAway { at: at.clone() })?.dev();
            if volume(at, dev)? != drive.id {
                return Err(WrongDrive(at.clone()).into());
            }
            Ok(dev)
        }).collect()
    }
}

pub(super) struct Journal {
    pub(super) interrupted: bool,
    path: PathBuf,
    file: File,
    plan: Plan,
    index: HashMap<PathBuf, usize>,
    done: HashSet<usize>,
    sync: Instant,
}

pub(super) fn start(
    kind: Transfer, dest: &Path, pairs: &[(PathBuf, PathBuf)], tracker: &Tracker, totals: &mut Totals,
) -> Option<Journal> {
    let Some(dir) = DIR.get().filter(|_| !pairs.is_empty()) else {
        for (src, _) in pairs {
            super::measure(src, totals);
        }
        return None;
    };
    let mut items = Vec::new();
    let mut anchors = vec![dest.to_owned()];
    let mut disks = HashMap::new();
    let mut complete = true;
    // Take the list during the usual count. A later walk must not include new files in a move.
    for (src, dst) in pairs {
        complete &= walk(src, totals, &mut |p, md| {
            let drive = *disks.entry(md.dev()).or_insert_with(|| {
                let parent = p.parent().unwrap_or(p);
                let at = if parent.metadata().is_ok_and(|m| m.dev() == md.dev()) { parent } else { p };
                anchors.push(at.to_owned());
                anchors.len() - 1
            });
            let target = if p == src { dst.clone() } else { dst.join(p.strip_prefix(src).unwrap()) };
            items.push(Item { src: p.to_owned(), dst: target, root: p == src, drive, file: stamp(md) });
        });
    }
    // Never offer a partial list as the whole job when the count missed an unreadable folder.
    if !complete || items.is_empty() || items.iter().any(|i| !i.src.is_absolute() || !i.dst.starts_with(dest)) {
        return None;
    }
    let make = || -> Result<Journal> {
        let drives = anchors.into_iter().map(|at| {
            Ok(Drive { id: volume(&at, at.metadata()?.dev())?, at })
        }).collect::<Result<Vec<_>>>()?;
        let plan = Plan { moving: kind == Transfer::Move, verify: tracker.verify_mode() as u8, drives, items };
        Journal::create(dir, plan)
    };
    // A read-only settings folder must not disable ordinary transfers.
    make().map_err(|e| log::warn!("Could not save the transfer: {e}")).ok()
}

impl Journal {
    fn new(path: PathBuf, file: File, plan: Plan, done: HashSet<usize>) -> Self {
        let index = plan.items.iter().enumerate().map(|(n, i)| (i.src.clone(), n)).collect();
        Self { path, file, plan, index, done, sync: Instant::now(), interrupted: false }
    }

    fn create(dir: &Path, plan: Plan) -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        fs::create_dir_all(dir)?;
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_nanos();
        let path = dir.join(format!("{}-{now}-{}.rfjob", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let file = File::options().read(true).append(true).create_new(true).mode(0o600).open(&path)?;
        file.try_lock()?;
        let write = || -> Result<()> {
            let mut bytes = serde_json::to_vec(&plan)?;
            bytes.push(b'\n');
            (&file).write_all(&bytes)?;
            file.sync_all()?;
            File::open(dir)?.sync_all()?;
            Ok(())
        };
        if let Err(e) = write() {
            let _ = fs::remove_file(&path);
            return Err(e);
        }
        Ok(Self::new(path, file, plan, HashSet::new()))
    }

    fn lock(path: &Path) -> Result<File> {
        ensure!(path.parent() == DIR.get().map(PathBuf::as_path) && path.extension().is_some_and(|x| x == "rfjob"));
        let file = File::options().read(true).append(true).custom_flags(libc::O_NOFOLLOW).open(path)?;
        file.try_lock()?;
        let meta = file.metadata()?;
        ensure!(meta.is_file() && meta.nlink() == 1);
        Ok(file)
    }

    fn open(path: &Path) -> Result<Self> {
        let file = Self::lock(path)?;
        let mut reader = BufReader::new(&file);
        let mut head = Vec::new();
        reader.read_until(b'\n', &mut head)?;
        ensure!(head.last() == Some(&b'\n'), "Incomplete transfer plan");
        let plan: Plan = serde_json::from_slice(&head)?;
        ensure!(!plan.drives.is_empty() && !plan.items.is_empty() && plan.verify <= 2);
        let mut done = HashSet::new();
        let mut line = String::new();
        let mut end = head.len() as u64;
        while reader.read_line(&mut line)? > 0 {
            if !line.ends_with('\n') {
                // A crash can split the last progress record. The synced plan is still complete.
                file.set_len(end)?;
                break;
            }
            let n = line.trim().parse::<usize>()?;
            ensure!(n < plan.items.len());
            done.insert(n);
            end += line.len() as u64;
            line.clear();
        }
        Ok(Self::new(path.to_owned(), file, plan, done))
    }

    fn info(&self) -> Interrupted {
        let files = self.plan.items.iter().filter(|i| i.file.is_some()).count();
        Interrupted {
            journal: self.path.clone(),
            kind: if self.plan.moving { Transfer::Move } else { Transfer::Copy },
            verify: match self.plan.verify { 1 => Verify::Quick, 2 => Verify::Full, _ => Verify::Off },
            sources: self.plan.items.iter().filter(|i| i.root).map(|i| i.src.clone()).collect(),
            dest: self.plan.drives[0].at.clone(),
            files, done: self.done.iter().filter(|&&n| self.plan.items[n].file.is_some()).count(),
        }
    }

    fn mark(&mut self, n: usize) -> io::Result<()> {
        if self.done.insert(n) {
            self.file.write_all(format!("{n}\n").as_bytes())?;
            if self.sync.elapsed() >= Duration::from_millis(250) {
                self.file.sync_data()?;
                self.sync = Instant::now();
            }
        }
        Ok(())
    }

    pub(super) fn copied(&mut self, src: &Path, dst: &Path) {
        let Some(&n) = self.index.get(src) else { return };
        if self.plan.items[n].dst != dst {
            return;
        }
        // Renaming a folder on one drive carries all its children in one step.
        let mut end = n + 1;
        if self.plan.items[n].file.is_none() {
            while end < self.plan.items.len() && !self.plan.items[end].root {
                end += 1;
            }
        }
        for i in n..end {
            if let Err(e) = self.mark(i) {
                log::warn!("Could not record a completed file: {e}");
                break;
            }
        }
    }

    pub(super) fn failed(&mut self, error: &io::Error) {
        self.interrupted |= matches!(error.raw_os_error(), Some(libc::EIO | libc::ENODEV | libc::ENXIO | libc::ESTALE | libc::ENOTCONN))
            || self.plan.check().is_err();
    }

    pub(super) fn finish(self, result: Result<bool>) -> Result<bool> {
        if self.interrupted {
            let _ = self.file.sync_data();
            return Err(result.err().unwrap_or_else(|| anyhow::anyhow!("Reconnect the drive and try again")).context(Pending(self.info())));
        }
        if let Err(e) = fs::remove_file(&self.path) {
            log::warn!("Could not forget the finished transfer: {e}");
        }
        result
    }
}

pub fn interrupted() -> Vec<Interrupted> {
    let Some(dir) = DIR.get() else { return vec![] };
    let Ok(list) = fs::read_dir(dir) else { return vec![] };
    let mut jobs: Vec<_> = list.flatten().filter_map(|e| Journal::open(&e.path()).ok().map(|j| j.info())).collect();
    jobs.sort_by(|a, b| a.journal.cmp(&b.journal));
    jobs
}

pub fn discard(path: &Path) {
    if let Ok(_locked) = Journal::lock(path) {
        let _ = fs::remove_file(path);
    }
}

impl std::fmt::Display for WrongDrive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Connect the original drive at {}", self.0.display())
    }
}
impl std::error::Error for WrongDrive {}

/// Recheck even a completed file. A date and size can still match after an edit (#6975).
fn compare(item: &Item, run: &Run, a: &mut [u8], b: &mut [u8]) -> Result<bool> {
    let (size, _, _, link) = item.file.unwrap();
    let dst = fs::symlink_metadata(&item.dst)?;
    let different = || anyhow::anyhow!("{} differs from the original. Move it aside and try again.", item.dst.display());
    if link {
        if !dst.is_symlink() || fs::read_link(&item.src)? != fs::read_link(&item.dst)? {
            return Err(different());
        }
        return Ok(true);
    }
    if !dst.is_file() || dst.len() != size {
        return Err(different());
    }
    let mut from = File::open(&item.src)?;
    let mut to = File::open(&item.dst)?;
    let mut left = size;
    while left > 0 {
        if run.cancelled() {
            return Ok(false);
        }
        let n = left.min(a.len() as u64) as usize;
        from.read_exact(&mut a[..n])?;
        to.read_exact(&mut b[..n])?;
        if a[..n] != b[..n] {
            return Err(different());
        }
        left -= n as u64;
    }
    Ok(true)
}

fn present(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

impl Journal {
    fn carry_on(&mut self, tracker: &Tracker) -> Result<bool> {
        // Check both ends before creating anything, including the folder under an empty mount.
        let devices = self.plan.check()?;
        let info = self.info();
        let dest = File::open(&info.dest)?;
        tracker.set_verify(info.verify);
        let total_bytes = self.plan.items.iter().filter_map(|i| i.file.map(|f| f.0)).sum();
        let mut run = Run {
            tracker, journal: None, done_items: 0, total_items: self.plan.items.len() as u32,
            done_bytes: 0, total_bytes, last_report: None, errors: Vec::new(),
        };
        tracker.bytes.set(0, total_bytes);
        let mut remove = Vec::new();
        let mut created = Vec::new();
        let mut a = vec![0; 256 << 10];
        let mut b = vec![0; a.len()];
        for n in 0..self.plan.items.len() {
            if run.cancelled() {
                return Ok(false);
            }
            let item = &self.plan.items[n];
            let (src, dst) = (&item.src, &item.dst);
            ensure!(src.is_absolute() && dst.starts_with(&info.dest) && src != dst
                && !dst.components().any(|c| c == std::path::Component::ParentDir), "Invalid transfer path");
            let existing = present(dst)?;
            let Some(md) = present(src)? else {
                // A crash may come after removal, including a whole folder renamed on one drive.
                if self.plan.moving && existing.as_ref().is_some_and(|m| match item.file {
                    None => m.is_dir(),
                    Some((size, _, _, link)) => m.len() == size && (if link { m.is_symlink() } else { m.is_file() }) && self.done.contains(&n),
                }) {
                    run.drop_bytes(item.file.map_or(0, |f| f.0));
                    run.step(dst);
                    continue;
                }
                return Err(SourceAway { at: src.clone() }.into());
            };
            ensure!(devices.get(item.drive) == Some(&md.dev()), "The drive at {} changed", src.display());
            ensure!(stamp(&md) == item.file, "{} changed since the transfer stopped", src.display());
            let source = SourceVersion::of(&md);
            let parent = dst.parent().ok_or_else(|| anyhow::anyhow!("Missing destination folder"))?;
            ensure!(parent.metadata()?.dev() == devices[0], "The drive at {} changed", parent.display());
            if md.is_dir() {
                if let Some(old) = existing {
                    ensure!(old.is_dir() && old.dev() == devices[0], "The folder at {} changed", dst.display());
                } else {
                    use std::os::unix::fs::DirBuilderExt;
                    fs::DirBuilder::new().mode(0o700).create(dst)?;
                    created.push((n, md));
                }
            } else {
                ensure!(md.is_file() || md.is_symlink(), "Unsupported file at {}", src.display());
                if existing.is_some() {
                    run.drop_bytes(md.len());
                } else if !copy_file(src, dst, &mut run)? {
                    return Ok(false);
                }
                if !compare(item, &run, &mut a, &mut b)? {
                    return Ok(false);
                }
                ensure!(source == SourceVersion::of(&fs::symlink_metadata(src)?), "{} changed during the check", src.display());
            }
            if self.plan.moving {
                remove.push((n, source, SourceVersion::of(&fs::symlink_metadata(dst)?)));
            }
            run.step(src);
            self.mark(n)?;
        }
        for (n, md) in created.into_iter().rev() {
            let path = &self.plan.items[n].dst;
            if let (Ok(f), Ok(time)) = (File::open(path), md.modified()) {
                let _ = f.set_modified(time);
            }
            fs::set_permissions(path, fs::Permissions::from_mode(md.mode() & 0o7777))?;
        }
        if run.cancelled() {
            return Ok(false);
        }
        if self.plan.moving {
            self.file.sync_data()?;
            self.plan.check()?;
            check_move_destination(&dest, &info.dest)?;
            for (n, version, copy) in remove.into_iter().rev() {
                if run.cancelled() {
                    return Ok(false);
                }
                let item = &self.plan.items[n];
                ensure!(copy == SourceVersion::of(&fs::symlink_metadata(&item.dst)?), "{} changed before removal", item.dst.display());
                if let Err(e) = version.remove(&item.src) {
                    // A file added after the interruption was never part of this move.
                    if item.file.is_some() || e.kind() != io::ErrorKind::DirectoryNotEmpty {
                        return Err(e.into());
                    }
                }
            }
        }
        Ok(true)
    }
}

pub fn resume(path: &Path, tracker: Arc<Tracker>) -> Result<bool> {
    let mut journal = Journal::open(path)?;
    let result = journal.carry_on(&tracker);
    journal.interrupted = result.is_err();
    journal.finish(result)
}
