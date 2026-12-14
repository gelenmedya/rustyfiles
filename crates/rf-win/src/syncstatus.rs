//! The sync state Windows publishes for a folder's items (issue 2198: "Add syncing status icon/badge for files and folders"):
//! `System.SyncTransferStatus`, the `SYNC_TRANSFER_STATUS` flags of an upload or download that is waiting, running, paused or
//! failed (see `rf_core::syncstate` for the flags and how they become one badge).
//!
//! Only that one property is read, and only its integer value: no property handler runs and no display text is asked for, so a
//! cloud placeholder is not opened or downloaded. The store is opened on the shell thread with a time limit, as the property
//! columns do (`propcols`), and the answers come back by item name.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::UI::Shell::PropertiesSystem::{
    GPS_BESTEFFORT, GPS_NO_OPLOCK, IPropertyStore, PSGetPropertyKeyFromName, SHGetPropertyStoreFromParsingName,
};
use windows::core::PCWSTR;

use crate::wide::wide;

/// `System.SyncTransferStatus`: the sync engine's state for one item.
const NAME: &str = "System.SyncTransferStatus";

/// How long the whole folder's answers may take on the shell thread: a stuck provider must not hold the caller for ever.
const LIMIT: Duration = Duration::from_secs(30);

fn key() -> Option<PROPERTYKEY> {
    let w = wide(NAME);
    let mut key = PROPERTYKEY::default();
    // SAFETY: the name is NUL-terminated and `key` is a valid out pointer.
    unsafe { PSGetPropertyKeyFromName(PCWSTR(w.as_ptr()), &mut key) }.ok().map(|()| key)
}

/// The `SYNC_TRANSFER_STATUS` flags of the items `names` of `dir`, by name; items without a value are left out.
/// Blocking: call off the interface thread.
pub fn indexes(dir: &Path, names: Vec<String>, cancel: Arc<AtomicBool>) -> Vec<(String, u32)> {
    let dir = dir.to_path_buf();
    crate::sta::call(LIMIT, move || read(&dir, &names, &cancel)).unwrap_or_default()
}

fn read(dir: &Path, names: &[String], cancel: &AtomicBool) -> Vec<(String, u32)> {
    use std::os::windows::fs::MetadataExt;

    let Some(key) = key() else { return Vec::new() };
    let started = Instant::now();
    let mut out = Vec::new();
    for name in names {
        if cancel.load(Ordering::Relaxed) || started.elapsed() > LIMIT {
            break;
        }
        let path = dir.join(name);
        // (a metadata read does not recall a placeholder; one whose content is only in the cloud is left alone anyway:
        // opening its property store could make Windows download it, and its availability is already known)
        let Ok(md) = std::fs::symlink_metadata(&path) else { continue };
        let a = md.file_attributes();
        if a & (rf_core::attrs::OFFLINE | rf_core::attrs::RECALL_ON_OPEN | rf_core::attrs::RECALL_ON_DATA_ACCESS) != 0 {
            continue;
        }
        if let Some(flags) = flags_of(&path, &key) {
            out.push((name.clone(), flags));
        }
    }
    out
}

fn flags_of(path: &Path, key: &PROPERTYKEY) -> Option<u32> {
    // (the parsing name wants backslashes: a path built with a slash somewhere is not found)
    let mut w = wide(path);
    for c in w.iter_mut().filter(|c| **c == u16::from(b'/')) {
        *c = u16::from(b'\\');
    }
    // SAFETY: the path is NUL-terminated and the store is released at the end of the call.
    let store: IPropertyStore =
        unsafe { SHGetPropertyStoreFromParsingName(PCWSTR(w.as_ptr()), None, GPS_BESTEFFORT | GPS_NO_OPLOCK) }.ok()?;
    // SAFETY: the key came from the property system and the store is open.
    let value = unsafe { store.GetValue(key) }.ok()?;
    u32::try_from(&value).ok().filter(|flags| *flags != 0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_sync_transfer_property_is_known_to_the_property_system() {
        assert!(super::key().is_some(), "System.SyncTransferStatus has a property key");
    }
}
