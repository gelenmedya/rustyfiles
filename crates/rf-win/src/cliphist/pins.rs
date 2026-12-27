//! The file with the pinned entries (discussion 5037): what `rf_core::cliphist::pins` makes of them, encrypted for the Windows user
//! (DPAPI), since people pin addresses, ID numbers and the like. Another account or another PC cannot read it. Only while the user
//! wants it (Settings → `clip_keep_pins`, off by default): otherwise nothing is read or written.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};

use parking_lot::Mutex;
use rf_core::cliphist::{Store, pins};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData};
use windows::core::w;

/// A file larger than this is not ours: the whole history has room for 32 MB (`Limits::for_entries`).
const MAX_FILE: u64 = 48 << 20;

/// What the user wants on disk.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Keep {
    Nothing,
    /// Only the pinned entries (discussion 5037).
    Pins,
    /// The whole history.
    All,
}

impl Keep {
    fn of(value: u8) -> Keep {
        match value {
            1 => Keep::Pins,
            2 => Keep::All,
            _ => Keep::Nothing,
        }
    }

    /// The store's counter that says whether the file is behind.
    fn revision(self, store: &Store) -> u64 {
        if self == Keep::All { store.revision() } else { store.pins_revision() }
    }
}

struct State {
    /// What the file holds now; [`PinFile::want`] says what it should be.
    on: Keep,
    /// The store's revision that the file holds (see [`Keep::revision`]); `None` when it holds none of it yet.
    saved: Option<u64>,
    /// The file is there but could not be read: the next save puts it aside instead of writing over it.
    unread: bool,
    closed: bool,
}

pub struct PinFile {
    path: PathBuf,
    /// What the switch says. Apart from the state, so quick presses end as the last one whatever order their saves run in.
    wanted: AtomicU8,
    // (always locked before the store: the encryption and the disk are waited for under this lock only, never under the store's)
    state: Mutex<State>,
}

impl PinFile {
    /// Brings the saved entries back into a new store; without `keep` the file is left alone.
    pub fn open(path: PathBuf, keep: Keep, store: &mut Store) -> PinFile {
        let mut state = State { on: keep, saved: None, unread: false, closed: false };
        if keep != Keep::Nothing {
            let (mut list, unread) = load(&path);
            // (a whole history left by an earlier choice gives back only its pins)
            list.retain(|(_, _, pinned)| *pinned || keep == Keep::All);
            store.restore(list);
            state.unread = unread;
            state.saved = Some(keep.revision(store));
        }
        PinFile { path, wanted: AtomicU8::new(keep as u8), state: Mutex::new(state) }
    }

    /// The user's switch. `true` when that is a change: the next [`Self::save`] carries it out.
    pub fn want(&self, keep: Keep) -> bool {
        self.wanted.swap(keep as u8, Ordering::AcqRel) != keep as u8
    }

    /// Whether every copy is to be saved, not only a change of the pins.
    pub fn keeps_all(&self) -> bool {
        self.wanted.load(Ordering::Acquire) == Keep::All as u8
    }

    /// Writes the pinned entries if they changed since the last time; with none left the file goes. Does nothing while they are not
    /// kept, but for removing the file when that has just been switched off. Waits for the disk.
    pub fn save(&self, store: &Mutex<Store>) {
        self.save_in(&mut self.state.lock(), store);
    }

    /// The last save, or with `forget` (the user switched the history off, which clears it) the end of the file. The store is emptied
    /// after it, and a save still on its way must not take that for "nothing is pinned".
    pub fn close(&self, store: &Mutex<Store>, forget: bool) {
        let mut state = self.state.lock();
        if !forget {
            self.save_in(&mut state, store);
        } else {
            forget_file(&self.path);
        }
        state.closed = true;
    }

    fn save_in(&self, state: &mut State, store: &Mutex<Store>) {
        if state.closed {
            return;
        }
        let keep = Keep::of(self.wanted.load(Ordering::Acquire));
        if keep != state.on {
            state.saved = None;
            if state.on == Keep::Nothing {
                // (a file from before is not written over: its entries join the ones there now)
                let (mut list, unread) = load(&self.path);
                list.retain(|(_, _, pinned)| *pinned || keep == Keep::All);
                store.lock().restore(list);
                state.unread = unread;
            } else if keep == Keep::Nothing && !forget_file(&self.path) {
                // A locked file still holds the old pins (#6539). Retry on the next save. If the switch
                // goes back on first, write today's pins instead of restoring ones deleted in the meantime.
                return;
            }
            state.on = keep;
        }
        if state.on == Keep::Nothing {
            return;
        }
        let (revision, plain) = {
            let store = store.lock();
            let revision = state.on.revision(&store);
            if state.saved == Some(revision) {
                return;
            }
            let plain = if state.on == Keep::All { pins::encode_all(&store) } else { pins::encode(&store) };
            (revision, plain)
        };
        if state.unread && std::fs::rename(&self.path, self.path.with_extension("unreadable")).is_ok() {
            state.unread = false;
        }
        let done = if state.unread {
            Err(io::Error::other("the file that could not be read is still in the way"))
        } else {
            write(&self.path, plain)
        };
        match done {
            Ok(()) => state.saved = Some(revision),
            Err(e) => log::warn!("clipboard history: the pinned items could not be saved: {e}"),
        }
    }
}

/// Removes the file: the user switched it or the whole history off.
pub fn forget_file(path: &Path) -> bool {
    if let Err(e) = write(path, None) {
        log::warn!("clipboard history: the file of the pinned items could not be removed: {e}");
        return false;
    }
    true
}

/// The saved entries, and whether there is a file that could not be read.
fn load(path: &Path) -> (Vec<(rf_core::cliphist::Kept, u64, bool)>, bool) {
    match read(path) {
        Ok(list) => (list, false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (Vec::new(), false),
        Err(e) => {
            log::warn!("clipboard history: the pinned items could not be read back: {e}");
            (Vec::new(), true)
        }
    }
}

fn read(path: &Path) -> io::Result<Vec<(rf_core::cliphist::Kept, u64, bool)>> {
    if std::fs::metadata(path)?.len() > MAX_FILE {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut plain = crypt(&std::fs::read(path)?, false)?;
    let list = pins::decode(&plain);
    plain.fill(0);
    list.ok_or_else(|| io::ErrorKind::InvalidData.into())
}

fn write(path: &Path, plain: Option<Vec<u8>>) -> io::Result<()> {
    let Some(mut plain) = plain else {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    };
    let sealed = crypt(&plain, true);
    plain.fill(0);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let result = std::fs::write(&tmp, sealed?).and_then(|_| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}

/// Encrypts (`seal`) or decrypts for the signed-in user. Never asks the user anything.
fn crypt(data: &[u8], seal: bool) -> io::Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB { cbData: u32::try_from(data.len()).map_err(io::Error::other)?, pbData: data.as_ptr().cast_mut() };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        if seal {
            CryptProtectData(&input, w!("rustyfiles"), None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        } else {
            CryptUnprotectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        }
        .map_err(io::Error::other)?;
        let made = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let out = made.to_vec();
        made.fill(0);
        let _ = LocalFree(Some(HLOCAL(output.pbData.cast())));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rf_core::cliphist::{Kept, Limits};

    fn text(s: &str) -> Kept {
        Kept::Text(s.into())
    }

    fn opened(path: &Path) -> (PinFile, Mutex<Store>) {
        let mut store = Store::new(Limits::default());
        let file = PinFile::open(path.into(), Keep::Pins, &mut store);
        (file, Mutex::new(store))
    }

    fn pinned(store: &Mutex<Store>) -> Vec<Kept> {
        store.lock().entries().filter(|e| e.pinned).map(|e| e.kept.clone()).collect()
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rf-pins-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn pins_survive_a_restart_encrypted_and_leave_the_file_when_unpinned() {
        let dir = folder("restart");
        let path = dir.join("clipboard-pins.dat");
        let (file, store) = opened(&path);
        store.lock().add(text("ordinary copy"), 1);
        file.save(&store);
        assert!(!path.exists(), "an ordinary copy never reaches the disk");
        let a = store.lock().add(text("pinned address"), 2).unwrap();
        store.lock().toggle_pin(a);
        file.save(&store);
        let raw = std::fs::read(&path).unwrap();
        assert!(!raw.windows(6).any(|w| w == b"pinned"), "the file must not be readable");

        let (file, store) = opened(&path);
        assert_eq!(pinned(&store), [text("pinned address")]);
        assert_eq!(store.lock().len(), 1);
        let id = store.lock().entries().next().unwrap().id;
        store.lock().toggle_pin(id);
        file.save(&store);
        assert!(!path.exists(), "nothing is pinned any more");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn nothing_reaches_the_disk_until_the_switch_is_on_and_off_removes_it() {
        let dir = folder("switch");
        let path = dir.join("clipboard-pins.dat");
        let mut store = Store::new(Limits::default());
        let file = PinFile::open(path.clone(), Keep::Nothing, &mut store);
        let store = Mutex::new(store);
        let a = store.lock().add(text("pinned before"), 1).unwrap();
        store.lock().toggle_pin(a);
        file.save(&store);
        assert!(!dir.exists(), "off: not even the folder is made");

        assert!(file.want(Keep::Pins));
        assert!(!file.want(Keep::Pins), "no change");
        file.save(&store);
        assert_eq!(pinned(&opened(&path).1), [text("pinned before")], "what was pinned already is kept too");

        assert!(file.want(Keep::Nothing));
        file.save(&store);
        assert!(!path.exists());
        assert_eq!(pinned(&store), [text("pinned before")], "it stays pinned in memory");
        // on and off again before a save ran: the last press counts
        file.want(Keep::Pins);
        file.want(Keep::Nothing);
        file.save(&store);
        assert!(!path.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_locked_file_does_not_bring_a_deleted_pin_back_when_saving_is_enabled_again() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = folder("locked");
        let path = dir.join("clipboard-pins.dat");
        for retry_while_off in [false, true] {
            let (file, store) = opened(&path);
            let id = store.lock().add(text("old pin"), 1).unwrap();
            store.lock().toggle_pin(id);
            file.save(&store);
            let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
            file.want(Keep::Nothing);
            file.save(&store);
            assert!(store.lock().remove(id));
            file.save(&store);
            drop(lock);
            assert!(path.exists(), "Windows refused the removal");
            if retry_while_off {
                file.save(&store);
                assert!(!path.exists(), "the next save should retry the removal");
            }
            file.want(Keep::Pins);
            file.save(&store);
            assert!(pinned(&store).is_empty(), "the old pin came back");
            assert!(!path.exists());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn emptying_the_store_after_the_last_save_keeps_the_file() {
        let dir = folder("close");
        let path = dir.join("clipboard-pins.dat");
        let (file, store) = opened(&path);
        let a = store.lock().add(text("kept"), 1).unwrap();
        store.lock().toggle_pin(a);
        // the history stops: the last save, the store emptied, and a save that was still waiting
        file.close(&store, false);
        store.lock().clear(false);
        file.save(&store);
        let (file, store) = opened(&path);
        assert_eq!(pinned(&store), [text("kept")]);
        // the user switched it off: that clears the history, the saved part too
        file.close(&store, true);
        file.save(&store);
        assert!(!path.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_that_cannot_be_read_is_put_aside_not_written_over() {
        let dir = folder("unreadable");
        let path = dir.join("clipboard-pins.dat");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, b"from another PC").unwrap();
        let (file, store) = opened(&path);
        assert!(store.lock().is_empty());
        let a = store.lock().add(text("new"), 1).unwrap();
        store.lock().toggle_pin(a);
        file.save(&store);
        assert_eq!(std::fs::read(path.with_extension("unreadable")).unwrap(), b"from another PC");
        assert_eq!(pinned(&opened(&path).1), [text("new")]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_whole_history_survives_a_restart_and_going_back_to_pins_drops_the_rest() {
        let dir = folder("all");
        let path = dir.join("clipboard-pins.dat");
        let open = |keep| {
            let mut store = Store::new(Limits::default());
            let file = PinFile::open(path.clone(), keep, &mut store);
            (file, Mutex::new(store))
        };
        let all = |store: &Mutex<Store>| store.lock().entries().map(|e| e.kept.clone()).collect::<Vec<_>>();
        let (file, store) = open(Keep::All);
        store.lock().add(text("plain"), 1);
        let a = store.lock().add(text("pinned"), 2).unwrap();
        store.lock().toggle_pin(a);
        file.save(&store);
        assert!(!std::fs::read(&path).unwrap().windows(5).any(|w| w == b"plain"), "the file must not be readable");
        assert_eq!(all(&open(Keep::All).1), [text("pinned"), text("plain")]);
        assert_eq!(all(&open(Keep::Pins).1), [text("pinned")]);
        assert!(file.want(Keep::Pins));
        file.save(&store);
        assert_eq!(all(&open(Keep::All).1), [text("pinned")], "what is not pinned left the file");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
