//! The power action used last, remembered the way Explorer's Alt+F4 "Shut Down Windows" box remembers the option chosen
//! last and brings it up first next time.
//!
//! The dock process never writes the settings file, so this is a small file of its own in the app's folder
//! (`power-action.txt`, holding the action's key): read once on a worker when the dock starts, and written on a worker
//! before the action runs. Both Start's power button and the Start button's system menu use the same value.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use gpui::AppContext as _;
use rf_win::dock::power::Action;

const FILE: &str = "power-action.txt";

struct State {
    /// Whether the file has been read (or a newer action noted by this process).
    loaded: bool,
    last: Option<Action>,
}

static STATE: Mutex<State> = Mutex::new(State { loaded: false, last: None });

fn path() -> Option<PathBuf> {
    crate::settings::app_dir().map(|d| d.join(FILE))
}

/// The action in the file at `path`, if it can be read and names one.
fn read(path: &Path) -> Option<Action> {
    let text = std::fs::read_to_string(path).ok()?;
    Action::from_key(text.trim())
}

/// Writes `action` to `path`, making its folder when needed.
fn write(path: &Path, action: Action) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, action.key())
}

/// Reads the remembered action once, off the interface thread, when the dock starts.
pub fn preload(cx: &mut gpui::App) {
    cx.background_spawn(async {
        let loaded = path().as_deref().and_then(read);
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        // (an action chosen before the file came back is newer than the file)
        if !st.loaded && st.last.is_none() {
            st.last = loaded;
        }
        st.loaded = true;
    })
    .detach();
}

/// The action used last; `None` before the file has been read or when none was remembered yet.
pub fn remembered() -> Option<Action> {
    STATE.lock().unwrap_or_else(|p| p.into_inner()).last
}

/// Notes `action` as the one used last for this process, before its file write finishes.
pub fn mark(action: Action) {
    let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    st.last = Some(action);
    st.loaded = true;
}

/// Writes `action` into the file. Blocks (disk): a worker thread, before the power call runs.
pub fn save(action: Action) {
    if let Some(path) = path()
        && let Err(e) = write(&path, action)
    {
        log::warn!("dock: the last power action could not be saved: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new() -> Self {
            static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("rf-power-memory-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_action_used_last_survives_a_round_trip() {
        let dir = Folder::new();
        let path = dir.0.join("nested").join(FILE);
        for action in Action::ALL {
            write(&path, action).unwrap();
            assert_eq!(read(&path), Some(action), "{action:?}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), action.key());
        }
    }

    #[test]
    fn a_missing_or_unknown_file_remembers_nothing() {
        let dir = Folder::new();
        assert_eq!(read(&dir.0.join(FILE)), None);
        let path = dir.0.join(FILE);
        std::fs::write(&path, "not-an-action").unwrap();
        assert_eq!(read(&path), None);
        std::fs::write(&path, " shutdown \n").unwrap();
        assert_eq!(read(&path), Some(Action::Shutdown), "surrounding whitespace is ignored");
    }
}
