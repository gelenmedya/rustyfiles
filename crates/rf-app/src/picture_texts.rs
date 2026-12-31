//! Finding pictures by the text in them, when the setting is on: a thread of its own goes over the folders where pictures are kept
//! (Pictures, Desktop, Downloads), a while after the start and then every quarter of an hour. `rf_win::pictext` has the rest.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use parking_lot::Mutex;

use crate::t;

/// How long after the program's start the first pass begins (a start of Windows has other work), and the time between two. Switched on
/// later, somebody waits for it: at once.
const FIRST: Duration = Duration::from_secs(45);
const AGAIN: Duration = Duration::from_secs(15 * 60);

/// The thread's stop, while there is one.
static RUNNING: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

/// Whether what an earlier run of the program left was looked for, with the setting off.
static CLEARED: AtomicBool = AtomicBool::new(false);

/// Whether the program has started: [`sync`] was called before.
static STARTED: AtomicBool = AtomicBool::new(false);

/// Whether the first pass since the setting is on has ended.
static READ_ONCE: AtomicBool = AtomicBool::new(false);

fn file() -> Option<PathBuf> {
    rf_settings::local_data_dir().map(|d| d.join("picture-texts.json"))
}

fn folders() -> Vec<PathBuf> {
    // (a test copy looks at a folder of its own, not at the user's pictures)
    if let Some(only) = std::env::var_os("RUSTYFILES_PICTURE_TEXTS_IN") {
        return vec![only.into()];
    }
    [dirs::picture_dir(), dirs::desktop_dir(), dirs::download_dir()].into_iter().flatten().collect()
}

/// The setting as it is now: starts the thread, or ends it and forgets what it read.
pub fn sync(on: bool) {
    // (DirectLook and the Dock have the same settings and leave this to the main program; a test must not touch the user's file)
    if cfg!(test) || crate::background::side_process() {
        return;
    }
    let first = if STARTED.swap(true, Ordering::Relaxed) { Duration::ZERO } else { FIRST };
    let mut running = RUNNING.lock();
    match (on, running.is_some()) {
        (true, false) => {
            let stop = Arc::new(AtomicBool::new(false));
            let mine = stop.clone();
            READ_ONCE.store(false, Ordering::Relaxed);
            if std::thread::Builder::new().name("rf-picture-texts".into()).spawn(move || run(&mine, first)).is_ok() {
                *running = Some(stop);
            }
        }
        (false, _) => {
            let ran = running.take().map(|stop| stop.store(true, Ordering::Relaxed)).is_some();
            // (every change of any setting comes by here)
            if (!CLEARED.swap(true, Ordering::Relaxed) || ran)
                && let Some(file) = file()
            {
                std::thread::spawn(move || rf_win::pictext::forget(&file));
            }
        }
        _ => {}
    }
}

fn run(stop: &AtomicBool, first: Duration) {
    rf_win::pictext::quiet_thread();
    let Some(file) = file() else { return };
    let first = std::env::var("RUSTYFILES_PICTURE_TEXTS_AFTER").ok().and_then(|s| s.parse().ok()).map_or(first, Duration::from_secs);
    let mut wait = first;
    loop {
        for _ in 0..wait.as_millis() / 500 {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        let done = rf_win::pictext::pass(&file, &folders(), stop, &rf_win::pictext::on_mains);
        if done.read + done.gone > 0 {
            log::info!("picture texts: {} pictures, {} read, {} gone", done.pictures, done.read, done.gone);
        }
        if !stop.load(Ordering::Relaxed) {
            READ_ONCE.store(true, Ordering::Relaxed);
        }
        wait = AGAIN;
    }
}

/// The pictures under `root` with the text, while the setting is on.
pub fn find(root: &Path, query: &str, most: usize) -> Vec<PathBuf> {
    if RUNNING.lock().is_none() {
        return Vec::new();
    }
    file().map(|f| rf_win::pictext::find(&f, root, query, most)).unwrap_or_default()
}

/// Whether the pictures that can be found lie under `root`, or it lies in one of their folders: elsewhere the setting changes nothing.
pub fn covers(root: &Path) -> bool {
    root.as_os_str().is_empty() || folders().iter().any(|f| within(f, root) || within(root, f))
}

fn within(p: &Path, folder: &Path) -> bool {
    let fold = |p: &Path| p.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect::<Vec<_>>();
    fold(p).starts_with(&fold(folder))
}

/// Whether the first pass is still to come or running: a search may find more in a moment.
pub fn still_reading() -> bool {
    RUNNING.lock().is_some() && !READ_ONCE.load(Ordering::Relaxed)
}

/// "Reading pictures: 120 of 412", for Settings and the search that found nothing. `None` while the setting is off or nothing is known.
pub fn status() -> Option<String> {
    RUNNING.lock().as_ref()?;
    status_text(rf_win::pictext::progress(), still_reading(), rf_win::pictext::on_mains())
}

fn status_text(at: rf_win::pictext::Progress, first: bool, mains: bool) -> Option<String> {
    let count = |n: usize| crate::bench_view::count(n as u64);
    if at.reading {
        let line = t!("Resimler okunuyor: {x} / {y}").replace("{x}", &count(at.known)).replace("{y}", &count(at.pictures));
        return Some(if mains { line } else { format!("{line} ({})", t!("fişe takılınca sürer")) });
    }
    match (first, at.pictures) {
        (true, _) => Some(t!("Resimler okunuyor…").to_string()),
        (false, 0) => None,
        (false, n) => Some(t!("{n} resim okundu").replace("{n}", &count(n))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rf_win::pictext::Progress;

    #[test]
    fn the_status_says_how_many_pictures_are_read() {
        let at = |reading, known, pictures| Progress { reading, known, pictures };
        assert_eq!(status_text(at(true, 5, 12), true, true).unwrap(), "Resimler okunuyor: 5 / 12");
        assert_eq!(status_text(at(true, 5, 12), false, false).unwrap(), "Resimler okunuyor: 5 / 12 (fişe takılınca sürer)");
        assert_eq!(status_text(at(false, 0, 0), true, true).unwrap(), "Resimler okunuyor…", "the folders are still listed");
        assert_eq!(status_text(at(false, 12, 12), false, true).unwrap(), "12 resim okundu");
        assert_eq!(status_text(at(false, 0, 0), false, true), None, "no pictures at all");
    }

    #[test]
    fn a_folder_counts_as_within_itself_and_its_parents_only() {
        let within = |a: &str, b: &str| within(Path::new(a), Path::new(b));
        assert!(within(r"C:\Users\A\Pictures\x", r"c:\users\a\pictures") && within(r"C:\A", r"C:\A"));
        assert!(!within(r"C:\A\Pictures2", r"C:\A\Pictures") && !within(r"C:\A", r"C:\A\B"));
    }
}
