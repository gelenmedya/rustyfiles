//! The person's favourite emoji, kaomoji and symbols, in `emoji-favorites.json` beside the recent ones.

use std::sync::Mutex;

static LIST: Mutex<Option<Vec<String>>> = Mutex::new(None);

fn path() -> Option<std::path::PathBuf> {
    crate::settings::local_data_dir().map(|d| d.join("emoji-favorites.json"))
}

pub(super) fn list() -> Vec<String> {
    let Ok(mut held) = LIST.lock() else { return Vec::new() };
    held.get_or_insert_with(|| path().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()).clone()
}

pub(super) fn contains(item: &str) -> bool {
    list().iter().any(|f| f == item)
}

/// Adds the item, or takes it out if it is there.
pub(super) fn toggle(item: &str) {
    let mut all = list();
    match all.iter().position(|f| f == item) {
        Some(i) => {
            all.remove(i);
        }
        None => all.push(item.to_string()),
    }
    if let (Some(p), Ok(bytes)) = (path(), serde_json::to_vec(&all)) {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(p, bytes);
    }
    if let Ok(mut held) = LIST.lock() {
        *held = Some(all);
    }
}
