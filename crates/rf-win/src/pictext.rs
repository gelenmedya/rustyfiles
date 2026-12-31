//! The text in the user's pictures, kept to be searched ("find the screenshot that says…"). One file in the program's data folder; it is
//! made by a slow pass in the background and never leaves the PC. Nothing here runs unless the setting is on.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rf_core::entry::attrs;
use serde::{Deserialize, Serialize};

/// The most pictures kept, the most letters of one, and the largest file that is looked at.
const MOST: usize = 50_000;
const LONGEST: usize = 4_000;
const LARGEST: u64 = 60 * 1024 * 1024;

/// The side a picture is read at: a photo of 50 megapixels has no more words than this shows.
const SIDE: u32 = 2400;

/// The pass writes what it has after this many pictures.
const SAVE_EVERY: usize = 100;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Seen {
    size: u64,
    modified: u64,
    /// Folded ([`fold`]).
    text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Store {
    /// The languages it was read with: with another one added, everything is read again.
    languages: Vec<String>,
    pictures: BTreeMap<PathBuf, Seen>,
}

static STORE: Mutex<Option<Store>> = Mutex::new(None);

/// How far a pass is, for the interface: it must not wait for the store, which is held while the file is read or written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    /// A pass has pictures to read.
    pub reading: bool,
    /// The pictures whose text is known, and how many there are.
    pub known: usize,
    pub pictures: usize,
}

static PROGRESS: Mutex<Progress> = Mutex::new(Progress { reading: false, known: 0, pictures: 0 });

pub fn progress() -> Progress {
    *PROGRESS.lock().unwrap_or_else(|e| e.into_inner())
}

fn set_progress(p: Progress) {
    *PROGRESS.lock().unwrap_or_else(|e| e.into_inner()) = p;
}

/// Says that nothing is read any more, however the pass ended.
struct EndOfPass;

impl Drop for EndOfPass {
    fn drop(&mut self) {
        set_progress(Progress { reading: false, ..progress() });
    }
}

/// Letters as they are compared: small, and Arabic without its vowel signs and with one form of the letters that are often written
/// (and read) for each other.
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars().flat_map(char::to_lowercase) {
        match c {
            '\u{064B}'..='\u{0652}' | '\u{0640}' | '\u{0670}' | '\u{0307}' | '\u{200E}' | '\u{200F}' => {}
            'أ' | 'إ' | 'آ' | 'ٱ' => out.push('ا'),
            'ة' => out.push('ه'),
            'ى' => out.push('ي'),
            'ı' => out.push('i'),
            c if c.is_whitespace() => {
                if !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            c => out.push(c),
        }
    }
    out.trim().to_string()
}

fn load(file: &Path) -> Store {
    std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save(file: &Path, store: &Store) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let new = file.with_extension("new");
    std::fs::write(&new, serde_json::to_vec(store)?)?;
    std::fs::rename(&new, file)
}

fn with_store<T>(file: &Path, f: impl FnOnce(&mut Store) -> T) -> T {
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    f(store.get_or_insert_with(|| load(file)))
}

/// Forgets everything, on the disk too: the setting was switched off.
pub fn forget(file: &Path) {
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    *store = None;
    set_progress(Progress::default());
    if let Err(e) = std::fs::remove_file(file)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("picture texts: {}: {e}", file.display());
    }
}

/// Whether the text of pictures is searched for this: a pattern, or a "kind:" word, is about names, and one letter is in every picture.
pub fn searches(query: &str) -> bool {
    !query.contains(['*', '?', ':']) && fold(query).split(' ').any(|w| w.chars().count() >= 2)
}

/// The pictures under `root` (every one when it is empty) whose text has all the words of `query`. Not those whose name has the query
/// already: the search by names gives them.
pub fn find(file: &Path, root: &Path, query: &str, most: usize) -> Vec<PathBuf> {
    if !searches(query) {
        return Vec::new();
    }
    let query_folded = fold(query);
    let words: Vec<&str> = query_folded.split(' ').filter(|w| !w.is_empty()).collect();
    let by_name = crate::search::Matcher::new(query);
    let hit = |p: &Path, s: &Seen| words.iter().all(|w| s.text.contains(w)) && (root.as_os_str().is_empty() || is_under(p, root)) && !p.file_name().is_some_and(|n| by_name.is_match(&n.to_string_lossy()));
    with_store(file, |s| s.pictures.iter().filter(|(p, s)| hit(p, s)).take(most).map(|(p, _)| p.clone()).collect())
}

/// Whether `p` lies in the folder `root`, by Windows' rules (large and small letters are the same).
fn is_under(p: &Path, root: &Path) -> bool {
    let mut p = p.components();
    root.components().all(|r| p.next().is_some_and(|c| c.as_os_str().to_string_lossy().to_lowercase() == r.as_os_str().to_string_lossy().to_lowercase()))
}

/// The pictures in the folders, without those that lie only in the cloud (reading would download them), hidden ones and links.
fn pictures_in(folders: &[PathBuf], stop: &AtomicBool) -> Vec<(PathBuf, u64, u64)> {
    use std::os::windows::fs::MetadataExt;
    let skipped = attrs::HIDDEN | attrs::SYSTEM | attrs::REPARSE_POINT | attrs::OFFLINE | attrs::RECALL_ON_OPEN | attrs::RECALL_ON_DATA_ACCESS;
    let (mut out, mut open, mut been) = (Vec::new(), folders.to_vec(), HashSet::new());
    while let Some(dir) = open.pop() {
        if stop.load(Ordering::Relaxed) || out.len() >= MOST {
            break;
        }
        if !been.insert(dir.to_string_lossy().to_lowercase()) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let Ok(m) = e.metadata() else { continue };
            // (a folder of a cloud drive is a reparse point as well: only what is no link by its type is entered)
            let a = m.file_attributes();
            if m.is_dir() {
                if a & (attrs::HIDDEN | attrs::SYSTEM) == 0 && !m.file_type().is_symlink() {
                    open.push(e.path());
                }
            } else if a & (skipped & !attrs::REPARSE_POINT) == 0 && !m.file_type().is_symlink() && m.len() <= LARGEST && m.len() > 0 && crate::fileactions::is_image(&e.path()) {
                out.push((e.path(), m.len(), m.last_write_time()));
            }
        }
    }
    out
}

/// The calling thread works only when nothing else wants the processor or the disk.
pub fn quiet_thread() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN};
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
}

/// Whether the PC runs on mains power (or cannot say: a desktop PC).
pub fn on_mains() -> bool {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s) }.is_err() || s.ACLineStatus != 0
}

/// What a pass did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pass {
    pub pictures: usize,
    pub read: usize,
    pub gone: usize,
}

/// One pass over the folders: new and changed pictures are read, those that are gone are forgotten. As much time is slept as was read,
/// and while `may_run` says no (on battery) nothing is read.
pub fn pass(file: &Path, folders: &[PathBuf], stop: &AtomicBool, may_run: &dyn Fn() -> bool) -> Pass {
    let reads = |p: &Path| {
        // (a giant one would take the PC's memory for a while, unasked)
        if crate::look::decode::dimensions(p).is_some_and(|(w, h)| u64::from(w) * u64::from(h) > crate::filetext::MOST_PIXELS) {
            return Ok(String::new());
        }
        crate::filetext::picture(p, SIDE).and_then(|img| Ok(crate::ocr::skim(&img)?))
    };
    let languages = crate::ocr::languages().into_iter().map(|(tag, _)| tag).collect();
    pass_with(file, folders, languages, stop, may_run, &reads)
}

fn pass_with(file: &Path, folders: &[PathBuf], languages: Vec<String>, stop: &AtomicBool, may_run: &dyn Fn() -> bool, reads: &dyn Fn(&Path) -> Result<String, crate::filetext::Unread>) -> Pass {
    let there = pictures_in(folders, stop);
    let mut done = Pass { pictures: there.len(), ..Pass::default() };
    let stopped = || stop.load(Ordering::Relaxed);
    // (no language, or a pass that was stopped while it listed: what is known stays)
    if languages.is_empty() || stopped() {
        return done;
    }
    let mut unread: Vec<&(PathBuf, u64, u64)> = with_store(file, |s| {
        if s.languages != languages {
            *s = Store { languages, ..Store::default() };
        }
        let names: HashSet<&Path> = there.iter().map(|(p, ..)| p.as_path()).collect();
        let before = s.pictures.len();
        s.pictures.retain(|p, _| names.contains(p.as_path()));
        done.gone = before - s.pictures.len();
        there.iter().filter(|(p, size, modified)| s.pictures.get(p).is_none_or(|k| (k.size, k.modified) != (*size, *modified))).collect()
    });
    let _end = EndOfPass;
    let read_before = there.len() - unread.len();
    set_progress(Progress { reading: !unread.is_empty(), known: read_before, pictures: there.len() });
    // the newest first: that is what is looked for
    unread.sort_by_key(|p| std::cmp::Reverse(p.2));
    let write = || {
        // (asked while the store is held: `forget` comes after the stop, and nothing is written after it)
        if let Err(e) = with_store(file, |s| if stopped() { Ok(()) } else { save(file, s) }) {
            log::warn!("picture texts: {}: {e}", file.display());
        }
    };
    for (path, size, modified) in unread {
        while !may_run() && !stopped() {
            std::thread::sleep(Duration::from_millis(500));
        }
        if stopped() {
            return done;
        }
        let start = Instant::now();
        let text = match reads(path) {
            Ok(t) => fold(&t).chars().take(LONGEST).collect(),
            Err(crate::filetext::Unread::NoLanguage) => break,
            // (kept as one without text, or it was tried again at every pass)
            Err(e) => {
                log::info!("picture texts: {}: {e:?}", path.display());
                String::new()
            }
        };
        // (switched off while it was read: nothing is kept any more)
        let kept = with_store(file, |s| {
            if !stopped() {
                s.pictures.insert(path.clone(), Seen { size: *size, modified: *modified, text });
            }
            !stopped()
        });
        if !kept {
            return done;
        }
        done.read += 1;
        set_progress(Progress { reading: true, known: read_before + done.read, pictures: there.len() });
        if done.read % SAVE_EVERY == 0 {
            write();
        }
        std::thread::sleep(start.elapsed().min(Duration::from_secs(2)));
    }
    if done.read + done.gone > 0 {
        write();
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_are_folded() {
        assert_eq!(fold("  Hello\r\n WORLD\t!"), "hello world !");
        assert_eq!(fold("الفَاتُورَة إلى أحمد"), "الفاتوره الي احمد");
        assert_eq!(fold("İstanbul IŞIK ılık"), "istanbul işik ilik");
        assert_eq!(fold(""), "");
    }

    /// (one test: the store is one for the process)
    #[test]
    fn a_pass_reads_what_is_new_and_forgets_what_is_gone() {
        let dir = std::env::temp_dir().join(format!("rf-pictext-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (pics, file) = (dir.join("Pics"), dir.join("data").join("picture-texts.json"));
        std::fs::create_dir_all(pics.join("sub")).unwrap();
        for (name, text) in [("a.png", "Invoice number 42"), ("sub/b.JPG", "فاتورة الكهرباء"), ("note.txt", "invoice"), ("bad.png", "!"), ("invoice.png", "Invoice 7")] {
            std::fs::write(pics.join(name), text).unwrap();
        }
        let count = std::cell::Cell::new(0);
        let reads = |p: &Path| {
            count.set(count.get() + 1);
            let t = std::fs::read_to_string(p).unwrap();
            if t == "!" { Err(crate::filetext::Unread::Failed("broken".into())) } else { Ok(t) }
        };
        let stop = AtomicBool::new(false);
        let en = || vec!["en-US".to_string()];
        let folders = [pics.clone(), pics.join("sub")];
        let run = |languages: Vec<String>| pass_with(&file, &folders, languages, &stop, &|| true, &reads);
        assert_eq!(run(en()), Pass { pictures: 4, read: 4, gone: 0 }, "a folder inside another one counts once");
        assert_eq!(progress(), Progress { reading: false, known: 4, pictures: 4 });
        assert_eq!(run(en()), Pass { pictures: 4, read: 0, gone: 0 }, "a broken one is not tried again");
        let find = |root: &Path, q: &str| find(&file, root, q, 100);
        assert_eq!(find(&pics, "INVOICE"), [pics.join("a.png")], "invoice.png is found by its name");
        assert_eq!(find(&pics, "42 invoice"), [pics.join("a.png")], "every word, in any order");
        assert_eq!(find(Path::new(""), "الفاتوره").len(), 0);
        assert_eq!(find(Path::new(""), "فاتوره"), [pics.join("sub").join("b.JPG")]);
        assert_eq!(find(&PathBuf::from(pics.join("SUB").to_string_lossy().to_uppercase()), "invoice").len(), 0, "another folder");
        for nothing in ["", " ", "4", "inv*", "kind:picture", "missing"] {
            assert!(find(&pics, nothing).is_empty(), "{nothing}");
        }
        // from the disk again, one changed, one gone
        *STORE.lock().unwrap() = None;
        std::fs::write(pics.join("a.png"), "Receipt from the shop").unwrap();
        std::fs::remove_file(pics.join("sub/b.JPG")).unwrap();
        assert_eq!(run(en()), Pass { pictures: 3, read: 1, gone: 1 });
        assert_eq!(find(&pics, "receipt"), [pics.join("a.png")]);
        // another language: all again; none: nothing is touched
        assert_eq!(run(vec!["en-US".into(), "ar-SA".into()]).read, 3);
        assert_eq!(run(vec![]).read, 0);
        assert_eq!(find(&pics, "receipt").len(), 1);
        // a damaged file is an empty one
        *STORE.lock().unwrap() = None;
        std::fs::write(&file, b"{\"languages\":[").unwrap();
        assert!(find(&pics, "receipt").is_empty());
        // stopped: nothing is read
        stop.store(true, Ordering::Relaxed);
        count.set(0);
        run(en());
        assert_eq!(count.get(), 0);
        forget(&file);
        assert_eq!(progress(), Progress::default());
        assert!(!file.exists() && find(&pics, "receipt").is_empty());
        forget(&file);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
