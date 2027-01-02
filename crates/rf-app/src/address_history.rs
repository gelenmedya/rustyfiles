//! History of confirmed address-bar commands and paths (issue 5788).
//!
//! Stores up to [`MAX_ENTRIES`] trimmed entries, most recent first, deduplicated
//! case-insensitively, in `%LOCALAPPDATA%\rustyfiles\address_history.json`.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use parking_lot::Mutex;

pub const MAX_ENTRIES: usize = 40;
const SAVE_DEBOUNCE: Duration = Duration::from_millis(600);

#[derive(Default)]
struct Store {
    entries: Vec<String>,
}

impl Store {
    fn record(&mut self, raw: &str) -> bool {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.entries.retain(|e| !e.eq_ignore_ascii_case(trimmed));
        self.entries.insert(0, trimmed.to_string());
        if self.entries.len() > MAX_ENTRIES {
            self.entries.truncate(MAX_ENTRIES);
        }
        true
    }

    fn matching(&self, prefix: &str, limit: usize) -> Vec<String> {
        let trimmed = prefix.trim();
        if trimmed.is_empty() || limit == 0 {
            return Vec::new();
        }
        let needle = trimmed.to_lowercase();
        self.entries
            .iter()
            .filter(|e| e.to_lowercase().starts_with(&needle))
            .take(limit)
            .cloned()
            .collect()
    }
}

struct HistoryState {
    store: Store,
    generation: u64,
}

fn history_path() -> Option<PathBuf> {
    crate::settings::local_data_dir().map(|d| d.join("address_history.json"))
}

fn load_store() -> Store {
    let Some(path) = history_path() else {
        return Store::default();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return Store::default();
    };
    let entries: Vec<String> = serde_json::from_str(&text).unwrap_or_default();
    let mut store = Store::default();
    for entry in entries.into_iter().rev() {
        store.record(&entry);
    }
    store
}

fn state() -> &'static Mutex<HistoryState> {
    static STATE: OnceLock<Mutex<HistoryState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(HistoryState { store: load_store(), generation: 0 }))
}

fn write_atomic(path: &PathBuf, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        if std::fs::rename(&tmp, path).is_ok() {
            return;
        }
        let _ = std::fs::remove_file(&tmp);
    }
    let _ = std::fs::write(path, bytes);
}

/// Records a confirmed address-bar entry and schedules a debounced atomic save.
pub fn record(text: &str) {
    let (generation, snapshot) = {
        let mut guard = state().lock();
        if !guard.store.record(text) {
            return;
        }
        guard.generation = guard.generation.wrapping_add(1);
        (guard.generation, guard.store.entries.clone())
    };
    std::thread::spawn(move || {
        std::thread::sleep(SAVE_DEBOUNCE);
        if state().lock().generation != generation {
            return;
        }
        let Some(path) = history_path() else {
            return;
        };
        if let Ok(json) = serde_json::to_vec(&snapshot) {
            write_atomic(&path, &json);
        }
    });
}

/// Returns up to `limit` history entries starting with `prefix` (case-insensitive), most recent first.
pub fn matching(prefix: &str, limit: usize) -> Vec<String> {
    state().lock().store.matching(prefix, limit)
}

#[cfg(test)]
mod tests {
    use super::{MAX_ENTRIES, Store};

    #[test]
    fn records_most_recent_first_and_deduplicates_case_insensitively() {
        let mut s = Store::default();
        assert!(s.record("shell:startup"));
        assert!(s.record("cmd"));
        assert!(s.record("  SHELL:STARTUP  "));
        assert_eq!(s.entries, vec!["SHELL:STARTUP", "cmd"]);
    }

    #[test]
    fn ignores_empty_and_whitespace() {
        let mut s = Store::default();
        assert!(!s.record(""));
        assert!(!s.record("   \t\n  "));
        assert!(s.entries.is_empty());
    }

    #[test]
    fn caps_at_max_entries() {
        let mut s = Store::default();
        for i in 0..(MAX_ENTRIES + 10) {
            assert!(s.record(&format!("cmd-{i}")));
        }
        assert_eq!(s.entries.len(), MAX_ENTRIES);
        assert_eq!(s.entries[0], format!("cmd-{}", MAX_ENTRIES + 9));
    }

    #[test]
    fn matching_returns_case_insensitive_prefix_matches_in_recency_order() {
        let mut s = Store::default();
        s.record("shell:downloads");
        s.record("cmd");
        s.record("shell:startup");
        s.record("powershell");
        assert_eq!(s.matching("S", 8), vec!["shell:startup", "shell:downloads"]);
        assert_eq!(s.matching("sh", 1), vec!["shell:startup"]);
        assert!(s.matching("", 8).is_empty());
        assert!(s.matching("s", 0).is_empty());
    }
}
