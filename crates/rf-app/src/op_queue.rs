//! Renames, moves and deletes that wait for a copy or a move of ours (issue 6774).
//!
//! WHY: renaming the folder a copy writes into failed with the "in use" window, because the copy itself held the folder. The user had
//! to remember what they wanted and try again when the copy was over. Such an operation now stays in the Status Center until the ones
//! using its items are over, and then goes through. When another program holds the item by then, it pauses and its card offers Retry
//! and Abort; without an answer it stays paused.
//!
//! A copy never waits here: reading an item that is in use works.
//!
//! An operation is noted when it is ASKED for, not when its worker begins: with "Queue copy and move jobs one at a time" on, one that
//! waits its turn would otherwise find its folder renamed away and make the old one again.
//!
//! NO DEADLOCK: an operation waits only for ones asked for before it, and for later ones that have begun. One that has begun waits for
//! nothing here.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use gpui::App;
use rf_core::navtree::norm;
use rf_win::fileops::{self, Tracker};

use crate::t;

/// How often a waiting operation looks at its Cancel and Pause buttons (the end of another operation wakes it at once).
const LOOK: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Copy,
    Move,
    Delete,
    Rename,
}

/// What an operation works on.
struct Paths {
    sources: Vec<PathBuf>,
    dest: Option<PathBuf>,
    /// Made by the first who compares with it, on a worker: a transfer can have 100,000 items.
    index: OnceLock<Index>,
}

struct Index {
    /// The items, also under the names they arrive with: they are in use with all they hold.
    items: HashSet<String>,
    /// The destination and every folder above it or above an item: in use themselves, but not what else is in them.
    above: HashSet<String>,
}

fn parent_key(key: &str) -> Option<&str> {
    let (dir, _) = key.rsplit_once('\\')?;
    (!dir.is_empty()).then_some(dir)
}

/// [`norm`] with a drive's root as the keys under it begin (`c:`).
fn key(p: &Path) -> String {
    let mut k = norm(p);
    k.truncate(k.trim_end_matches('\\').len());
    k
}

impl Paths {
    fn new(sources: Vec<PathBuf>, dest: Option<PathBuf>) -> Arc<Self> {
        Arc::new(Self { sources, dest, index: OnceLock::new() })
    }

    fn index(&self) -> &Index {
        self.index.get_or_init(|| {
            let mut items: HashSet<String> = self.sources.iter().map(|s| key(s)).collect();
            let mut above = HashSet::new();
            let mut climb = |mut k: Option<&str>| {
                while let Some(dir) = k {
                    // (the folders above one that is in already are in as well)
                    if !above.insert(dir.to_string()) {
                        break;
                    }
                    k = parent_key(dir);
                }
            };
            if let Some(dest) = &self.dest {
                climb(Some(&key(dest)));
                items.extend(self.sources.iter().filter_map(|s| s.file_name()).map(|n| key(&dest.join(n))));
            }
            for i in &items {
                climb(parent_key(i));
            }
            Index { items, above }
        })
    }

    /// Whether the item with this key can't be renamed, moved or deleted while an operation works on these.
    fn use_item(&self, item: &str) -> bool {
        let ix = self.index();
        ix.above.contains(item) || std::iter::successors(Some(item), |k| parent_key(k)).any(|k| ix.items.contains(k))
    }
}

struct Job {
    id: u64,
    kind: Kind,
    paths: Arc<Paths>,
    /// It no longer waits: it is being done.
    begun: bool,
}

#[derive(Default)]
struct Book {
    next: u64,
    /// Oldest first.
    jobs: Vec<Job>,
    /// Goes up with every change, so that a waiting operation compares the paths again only then.
    version: u64,
}

/// The operations going on. A type of its own for the tests; the program has one ([`queue`]).
#[derive(Default)]
struct Queue {
    book: Mutex<Book>,
    changed: Condvar,
}

fn queue() -> &'static Queue {
    static Q: OnceLock<Queue> = OnceLock::new();
    Q.get_or_init(Queue::default)
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, Book> {
        self.book.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn change<R>(&self, f: impl FnOnce(&mut Book) -> R) -> R {
        let mut b = self.lock();
        b.version += 1;
        let r = f(&mut b);
        drop(b);
        self.changed.notify_all();
        r
    }

    fn add(&self, kind: Kind, sources: Vec<PathBuf>, dest: Option<PathBuf>) -> u64 {
        self.change(|b| {
            b.next += 1;
            let id = b.next;
            b.jobs.push(Job { id, kind, paths: Paths::new(sources, dest), begun: false });
            id
        })
    }

    fn remove(&self, id: u64) {
        self.change(|b| b.jobs.retain(|j| j.id != id));
    }

    fn busy(&self, items: &[PathBuf]) -> bool {
        let jobs: Vec<Arc<Paths>> = self.lock().jobs.iter().map(|j| j.paths.clone()).collect();
        !jobs.is_empty() && items.iter().map(|i| key(i)).any(|k| jobs.iter().any(|j| j.use_item(&k)))
    }

    /// Waits until nothing uses the items of job `id` (see the top of the file), and marks it as begun. Gives its paths as they are by
    /// then: a rename that went before may have changed them. `None` when `cancel` was set. `also` is one more thing to wait for;
    /// `waits` is called once, when it does have to wait.
    fn turn(&self, id: u64, cancel: &AtomicBool, paused: &AtomicBool, also: &dyn Fn(&[PathBuf]) -> bool, waits: impl FnOnce()) -> Option<Arc<Paths>> {
        let mut waits = Some(waits);
        let mut seen: Option<(u64, bool)> = None;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let (version, mine, others) = {
                let b = self.lock();
                let me = b.jobs.iter().find(|j| j.id == id)?;
                let others: Vec<(Arc<Paths>, bool)> = b
                    .jobs
                    .iter()
                    .filter(|j| match me.kind {
                        // a copy waits only for the moment a rename takes, to go on with the new name
                        Kind::Copy => j.id != id && j.begun && j.kind == Kind::Rename,
                        _ => j.id < id || (j.id > id && j.begun),
                    })
                    .map(|j| (j.paths.clone(), j.begun && j.kind == Kind::Rename))
                    .collect();
                (b.version, me.paths.clone(), others)
            };
            // (compared without the lock, which the interface thread takes)
            let held = match seen {
                Some((v, held)) if v == version => held,
                _ => {
                    let held = !others.is_empty()
                        && (mine.sources.iter().map(|s| key(s)).any(|k| others.iter().any(|(o, _)| o.use_item(&k)))
                            // (into a folder that is being renamed right now: with its new name, in a moment)
                            || mine.dest.as_deref().map(key).is_some_and(|k| others.iter().any(|(o, renaming)| *renaming && o.use_item(&k))));
                    seen = Some((version, held));
                    held
                }
            };
            if !held && !paused.load(Ordering::Relaxed) && !also(&mine.sources) {
                let mut b = self.lock();
                if b.version != version {
                    continue;
                }
                b.version += 1;
                b.jobs.iter_mut().filter(|j| j.id == id).for_each(|j| j.begun = true);
                return Some(mine);
            }
            if let Some(waits) = waits.take() {
                waits();
            }
            let b = self.lock();
            if b.version == version {
                let _ = self.changed.wait_timeout(b, LOOK);
            }
        }
    }

    /// Job `id` waits again (another program holds its item): nothing has to wait for it meanwhile that was asked for before it.
    fn stop(&self, id: u64) {
        self.change(|b| b.jobs.iter_mut().filter(|j| j.id == id).for_each(|j| j.begun = false));
    }

    /// `from` is called `to` now: what waits for the same item, or for one inside it, goes on with the new path.
    fn renamed(&self, id: u64, from: &Path, to: &Path) {
        let old = key(from);
        let depth = from.components().count();
        let inside = |p: &Path| key(p).strip_prefix(old.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'));
        let follow = |p: &PathBuf| {
            if !inside(p) {
                return p.clone();
            }
            let rest: PathBuf = p.components().skip(depth).collect();
            // (joining an empty rest would leave a separator at the end)
            if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) }
        };
        self.change(|b| {
            for j in b.jobs.iter_mut().filter(|j| j.id != id && !j.begun) {
                if j.paths.sources.iter().any(|p| inside(p)) || j.paths.dest.as_deref().is_some_and(inside) {
                    j.paths = Paths::new(j.paths.sources.iter().map(follow).collect(), j.paths.dest.as_ref().map(follow));
                }
            }
        });
    }
}

const GOING: u8 = 0;
const QUEUED: u8 = 1;
const HELD: u8 = 2;

/// Whether an operation waits, and for what: its worker sets it, its card shows it.
#[derive(Default)]
pub(crate) struct Wait {
    stage: AtomicU8,
    /// It has waited for another operation. Only then another program holding the item is asked about on the card; one done at once
    /// opens the "in use" window as before.
    queued: AtomicBool,
    /// The card was closed. The operation stays as it is, in the Status Center.
    closed: AtomicBool,
    /// What the card says while another program holds the item.
    held: Mutex<String>,
    /// Makes the windows let go of the folders under these items (see `workspace::release_paths`), and comes back when they have.
    pub(crate) release: OnceLock<Box<dyn Fn(Vec<PathBuf>) + Send + Sync>>,
}

/// What the card of a waiting operation says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Waiting {
    /// For another operation of ours.
    Queued,
    /// For the user: another program holds the item.
    Held(String),
}

impl Wait {
    fn enter(&self, stage: u8) {
        self.closed.store(false, Ordering::Relaxed);
        self.stage.store(stage, Ordering::Relaxed);
    }

    pub(crate) fn now(&self) -> Option<Waiting> {
        match self.stage.load(Ordering::Relaxed) {
            QUEUED => Some(Waiting::Queued),
            HELD => Some(Waiting::Held(self.held.lock().unwrap_or_else(|p| p.into_inner()).clone())),
            _ => None,
        }
    }

    pub(crate) fn was_queued(&self) -> bool {
        self.queued.load(Ordering::Relaxed)
    }

    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    /// Another program holds `items`: pauses the operation until the user retries (`true`) or aborts it. Blocks its worker. Retry is
    /// the operation's Resume and Abort its Cancel, so the Status Center's buttons answer as well when the card was closed.
    pub(crate) fn hold(&self, items: &[PathBuf], cancel: &AtomicBool, paused: &AtomicBool, redraw: &dyn Fn(String)) -> bool {
        let found = rf_win::lockers::holdings_within(items, Duration::from_secs(4));
        let mut names: Vec<String> = Vec::new();
        for l in found.files.iter().flat_map(|f| f.lockers.iter()).chain(found.folder_lockers.iter()) {
            if !l.name.is_empty() && !names.contains(&l.name) {
                names.push(l.name.clone());
            }
        }
        let text = held_text(&names);
        *self.held.lock().unwrap_or_else(|p| p.into_inner()) = text;
        paused.store(true, Ordering::Relaxed);
        self.enter(HELD);
        redraw(t!("Kullanımda").to_string());
        while paused.load(Ordering::Relaxed) && !cancel.load(Ordering::Relaxed) {
            std::thread::sleep(LOOK);
        }
        paused.store(false, Ordering::Relaxed);
        self.enter(GOING);
        redraw(String::new());
        !cancel.load(Ordering::Relaxed)
    }
}

fn held_text(programs: &[String]) -> String {
    if programs.is_empty() {
        return t!("Sıradaki işlem başlayamadı: öğeyi başka bir program kullanıyor. Yanıt verene kadar Durum Merkezi'nde duraklatılmış kalır.").to_string();
    }
    t!("Sıradaki işlem başlayamadı: öğeyi şu program kullanıyor: {programs}. Yanıt verene kadar Durum Merkezi'nde duraklatılmış kalır.").replace("{programs}", &programs.join(", "))
}

/// What the card of an operation that waits for another one says.
pub(crate) fn queued_text() -> &'static str {
    t!("Bir kopyalama ya da taşıma sürüyor. Bu işlem sıraya alındı ve o tamamlanınca yapılacak.")
}

/// Whether a rename, a move or a delete of one of `items` would wait now.
pub(crate) fn busy(items: &[PathBuf]) -> bool {
    queue().busy(items)
}

/// Whether a rename of `item` has to wait: [`busy`], or it is an item a copy made under a name of its own ("x - Copy"), known only by
/// when it was made (issue 297).
pub(crate) fn rename_waits(item: &Path) -> bool {
    busy(&[item.to_path_buf()]) || crate::status_center::still_arriving(item)
}

/// An operation's place in the queue, from when it is asked for until its worker is over.
pub(crate) struct Ticket {
    id: u64,
    kind: Kind,
    pub(crate) wait: Arc<Wait>,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        queue().remove(self.id);
    }
}

impl Ticket {
    pub(crate) fn new(kind: Kind, sources: &[PathBuf], dest: Option<&Path>) -> Self {
        Ticket { id: queue().add(kind, sources.to_vec(), dest.map(Path::to_path_buf)), kind, wait: Arc::default() }
    }

    /// Blocks the operation's worker until it can begin. Gives its items and its destination (empty when it has none) by the names
    /// they have by then; `None` = it was cancelled.
    pub(crate) fn turn(&self, tracker: &Tracker) -> Option<(Vec<PathBuf>, PathBuf)> {
        // (see `rename_waits`)
        let arriving = |items: &[PathBuf]| self.kind == Kind::Rename && items.iter().any(|i| crate::status_center::still_arriving(i));
        let paths = queue().turn(self.id, &tracker.cancel, &tracker.paused, &arriving, || {
            self.wait.queued.store(true, Ordering::Relaxed);
            self.wait.enter(QUEUED);
            (tracker.on_progress)(0, 0, Some(t!("Sırada bekliyor…").to_string()));
        });
        if self.wait.now().is_some() {
            self.wait.enter(GOING);
            (tracker.on_progress)(0, 0, Some(String::new()));
        }
        let paths = paths?;
        // the folders may have been opened again since: nothing of ours may hold one now (issue 1236)
        if self.kind != Kind::Copy
            && self.wait.was_queued()
            && let Some(release) = self.wait.release.get()
        {
            release(paths.sources.clone());
        }
        Some((paths.sources.clone(), paths.dest.clone().unwrap_or_default()))
    }
}

/// Renames `item` once nothing of ours uses it, as an operation of the Status Center. `after` gets the old and the new path when it was
/// done.
pub(crate) fn rename_later(cx: &mut App, item: &Path, new_name: &str, after: impl FnOnce(&Path, &Path, &mut App) + 'static) {
    let ticket = Ticket::new(Kind::Rename, &[item.to_path_buf()], None);
    let wait = ticket.wait.clone();
    let old = item.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let title = format!("{}: {old} → {new_name}", t!("Yeniden adlandır"));
    let new_name = new_name.to_string();
    let done = Arc::new(Mutex::new(None::<(PathBuf, PathBuf)>));
    let made = done.clone();
    crate::status_center::start_waiting(
        cx,
        title,
        move |t| {
            let mut quiet_tries = 0;
            loop {
                let Some((from, _)) = ticket.turn(&t) else { return Ok(false) };
                let from = from.into_iter().next().unwrap_or_default();
                let to = from.with_file_name(&new_name);
                // (looked at now, not when it was asked for: the copy may have brought an item of that name)
                if std::fs::symlink_metadata(&from).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
                    anyhow::bail!("{}", t!("Öğe bulunamadı"));
                }
                if norm(&from) != norm(&to) && std::fs::symlink_metadata(&to).is_ok() {
                    anyhow::bail!("{}", t!("Bu adda bir öğe zaten var. Başka bir ad deneyin."));
                }
                match fileops::rename(&from, &new_name) {
                    Ok(true) => {
                        queue().renamed(ticket.id, &from, &to);
                        crate::undo::push(crate::undo::UndoOp::Renamed { from: from.clone(), to: to.clone() });
                        *made.lock().unwrap() = Some((from, to));
                        return Ok(true);
                    }
                    Err(e) if e.is::<fileops::InUse>() => {
                        // (a scanner or a preview may hold what has just arrived for a moment: not worth a question)
                        if quiet_tries < 3 {
                            quiet_tries += 1;
                            std::thread::sleep(Duration::from_millis(250 * quiet_tries));
                            continue;
                        }
                        queue().stop(ticket.id);
                        let redraw = |text| (t.on_progress)(0, 0, Some(text));
                        // (it had to wait, or it would not be here: the card asks, not the "in use" window)
                        if !ticket.wait.hold(std::slice::from_ref(&from), &t.cancel, &t.paused, &redraw) {
                            return Ok(false);
                        }
                    }
                    other => return other,
                }
            }
        },
        Some(Box::new(move |_, cx| {
            let Some((from, to)) = done.lock().unwrap().take() else { return };
            crate::tags::update(cx, |t| t.moved(&from, &to));
            after(&from, &to, cx);
        })),
        wait,
    );
}

#[cfg(test)]
mod tests {
    use super::{Kind, Queue, Wait, Waiting};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    static OFF: AtomicBool = AtomicBool::new(false);

    fn add(q: &Queue, kind: Kind, sources: &[&str], dest: Option<&str>) -> u64 {
        q.add(kind, sources.iter().map(PathBuf::from).collect(), dest.map(PathBuf::from))
    }

    /// The first item's path when job `id` has its turn.
    fn turn(q: &Queue, id: u64) -> Option<PathBuf> {
        q.turn(id, &OFF, &OFF, &|_| false, || {}).map(|p| p.sources[0].clone())
    }

    /// Whether job `id` would have to wait.
    fn waits(q: &Queue, id: u64) -> bool {
        let cancel = AtomicBool::new(false);
        q.turn(id, &cancel, &OFF, &|_| false, || cancel.store(true, Ordering::Relaxed)).is_none()
    }

    #[test]
    fn a_transfer_uses_its_folder_its_items_and_the_folders_above_them() {
        let q = Queue::default();
        let id = add(&q, Kind::Copy, &[r"C:\from\photos"], Some(r"C:\work\X"));
        let busy = |p: &str| q.busy(&[PathBuf::from(p)]);
        for held in [r"C:\work\X", r"c:\WORK\x\", r"C:\work", r"C:\work\X\photos", r"C:\work\X\photos\a.jpg", r"C:\from\photos", r"C:\from\photos\a.jpg", r"C:\from", r"C:\"] {
            assert!(busy(held), "{held}");
        }
        for free in [r"C:\work\X2", r"C:\work\X\other", r"C:\work\Y", r"C:\from\photos 2", r"D:\work\X"] {
            assert!(!busy(free), "{free}");
        }
        q.remove(id);
        assert!(!busy(r"C:\work\X"), "the copy is over");
    }

    #[test]
    fn renames_moves_and_deletes_wait_for_a_copy_and_copies_do_not() {
        let q = Queue::default();
        let copy = add(&q, Kind::Copy, &[r"C:\a"], Some(r"C:\X"));
        assert!(turn(&q, copy).is_some());
        assert!(waits(&q, add(&q, Kind::Rename, &[r"C:\X"], None)));
        assert!(waits(&q, add(&q, Kind::Delete, &[r"C:\other", r"C:\X"], None)));
        assert!(waits(&q, add(&q, Kind::Move, &[r"C:\X"], Some(r"D:\"))));
        assert!(!waits(&q, add(&q, Kind::Copy, &[r"C:\X"], Some(r"D:\"))));
        assert!(!waits(&q, add(&q, Kind::Delete, &[r"C:\Y"], None)), "nothing to do with the copy");
    }

    #[test]
    fn a_rename_waits_for_every_copy_into_its_folder_that_has_begun() {
        let q = Queue::default();
        let first = add(&q, Kind::Copy, &[r"C:\a"], Some(r"C:\X"));
        let id = add(&q, Kind::Rename, &[r"C:\X"], None);
        let later = add(&q, Kind::Copy, &[r"C:\b"], Some(r"C:\X"));
        assert!(turn(&q, first).is_some() && turn(&q, later).is_some());
        std::thread::scope(|s| {
            let h = s.spawn(|| turn(&q, id));
            q.remove(first);
            std::thread::sleep(Duration::from_millis(60));
            assert!(!h.is_finished(), "the later copy still runs");
            q.remove(later);
            assert_eq!(h.join().unwrap(), Some(PathBuf::from(r"C:\X")));
        });
    }

    /// An interrupted copy is noted when it is offered to be resumed, and begins only with the answer.
    #[test]
    fn a_rename_waits_for_a_copy_that_may_be_resumed_and_then_for_the_resumed_copy() {
        let q = Queue::default();
        let resumed = add(&q, Kind::Copy, &[r"C:\a"], Some(r"C:\X"));
        assert!(waits(&q, add(&q, Kind::Rename, &[r"C:\X"], None)), "the question is open");
        assert_eq!(turn(&q, resumed), Some(PathBuf::from(r"C:\a")), "the copy does not wait for the rename");
        let id = add(&q, Kind::Rename, &[r"C:\X"], None);
        assert!(waits(&q, id), "the copy goes on into the old name");
        q.remove(resumed);
        // (the first rename above was asked for before this one)
        q.remove(id - 1);
        assert_eq!(turn(&q, id), Some(PathBuf::from(r"C:\X")));
    }

    #[test]
    fn two_moves_of_one_item_do_not_wait_for_each_other() {
        let q = Queue::default();
        let first = add(&q, Kind::Move, &[r"C:\a"], Some(r"C:\X"));
        let second = add(&q, Kind::Move, &[r"C:\a"], Some(r"C:\Y"));
        assert!(waits(&q, second));
        assert!(!waits(&q, first));
    }

    #[test]
    fn pausing_keeps_an_operation_from_its_turn() {
        let q = Queue::default();
        let id = add(&q, Kind::Rename, &[r"C:\Y"], None);
        let paused = AtomicBool::new(true);
        std::thread::scope(|s| {
            let h = s.spawn(|| q.turn(id, &OFF, &paused, &|_| false, || {}).is_some());
            std::thread::sleep(Duration::from_millis(40));
            assert!(!h.is_finished());
            paused.store(false, Ordering::Relaxed);
            assert!(h.join().unwrap());
        });
    }

    #[test]
    #[cfg(windows)]
    fn what_waits_goes_on_with_the_name_a_rename_gave() {
        let q = Queue::default();
        let first = add(&q, Kind::Rename, &[r"C:\X"], None);
        let again = add(&q, Kind::Rename, &[r"c:\x"], None);
        let inside = add(&q, Kind::Delete, &[r"C:\X\sub\a.txt", r"C:\X2"], None);
        let copy = add(&q, Kind::Copy, &[r"C:\b"], Some(r"C:\X"));
        assert_eq!(turn(&q, first), Some(PathBuf::from(r"C:\X")));
        assert!(waits(&q, copy), "not into a folder that is being renamed");
        q.renamed(first, Path::new(r"C:\X"), Path::new(r"C:\X1"));
        q.remove(first);
        let into = q.turn(copy, &OFF, &OFF, &|_| false, || {}).unwrap();
        assert_eq!(into.dest.as_deref(), Some(Path::new(r"C:\X1")));
        q.remove(copy);
        assert_eq!(turn(&q, again), Some(PathBuf::from(r"C:\X1")));
        q.remove(again);
        let left = q.turn(inside, &OFF, &OFF, &|_| false, || {}).unwrap();
        assert_eq!(left.sources, [PathBuf::from(r"C:\X1\sub\a.txt"), PathBuf::from(r"C:\X2")]);
    }

    #[test]
    fn a_closed_card_leaves_the_operation_waiting_and_the_next_question_shows_again() {
        let w = Wait::default();
        assert_eq!(w.now(), None);
        w.enter(super::QUEUED);
        w.close();
        assert!(w.is_closed());
        assert_eq!(w.now(), Some(Waiting::Queued));
        w.enter(super::HELD);
        assert!(!w.is_closed(), "the question has a card of its own");
    }

    #[test]
    fn an_item_in_use_pauses_the_operation_until_it_is_retried_or_aborted() {
        let (w, cancel, paused) = (Wait::default(), AtomicBool::new(false), AtomicBool::new(false));
        for abort in [false, true] {
            std::thread::scope(|s| {
                let h = s.spawn(|| w.hold(&[], &cancel, &paused, &|_| {}));
                while w.now().is_none() {
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert!(paused.load(Ordering::Relaxed) && !h.is_finished());
                if abort { cancel.store(true, Ordering::Relaxed) } else { paused.store(false, Ordering::Relaxed) }
                assert_eq!(h.join().unwrap(), !abort);
            });
        }
    }
}
