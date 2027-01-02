//! Folder listing, sorting, filtering, navigation history, and directory watching.
//!
//! A folder's entries stay in Rust (`RfFolder`). A Qt `QAbstractListModel` queries
//! `rf_folder_len` and `rf_folder_item_json` / `rf_folder_item` one row at a time so
//! large folders (100k+ items) never cross FFI as one big array, and re-sorting or
//! filtering only updates an index vector.

use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};
use std::time::Duration;

use parking_lot::RwLock;
use rf_core::entry::{Entry, attrs};
use rf_core::namefilter::{self, NameFilter};
use rf_core::sort::{SortDir, SortKey, SortSpec};
use serde::Serialize;

use crate::{
    RfStatus, SendPtr, cstr_to_str, ffi_ptr, ffi_try, into_cstring, opt_cstr_to_str,
    path_to_string, set_last_error, write_json_out,
};

#[derive(Debug, Clone, Serialize)]
pub(crate) struct FileItemJson {
    pub name: String,
    pub ext: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_ms: i64,
    pub created_ms: i64,
    pub hidden: bool,
    pub link: bool,
    pub readonly: bool,
}

impl From<&Entry> for FileItemJson {
    fn from(e: &Entry) -> Self {
        Self {
            name: e.name.to_string(),
            ext: e.ext.to_string(),
            is_dir: e.is_dir(),
            size: e.size,
            modified_ms: e.modified_ms,
            created_ms: e.created_ms,
            hidden: e.attrs & attrs::HIDDEN != 0,
            link: e.link,
            readonly: e.attrs & attrs::READONLY != 0,
        }
    }
}

/// C-compatible flat item metadata struct for zero-JSON hot-path model access.
#[repr(C)]
pub struct RfFileItem {
    /// Owned UTF-8 string; free with `rf_string_free`.
    pub name: *mut c_char,
    /// Owned UTF-8 string; free with `rf_string_free`.
    pub ext: *mut c_char,
    pub is_dir: bool,
    pub hidden: bool,
    pub link: bool,
    pub readonly: bool,
    pub size: u64,
    pub modified_ms: i64,
    pub created_ms: i64,
}

struct FolderState {
    path: PathBuf,
    entries: Vec<Entry>,
    order: Vec<usize>,
    spec: SortSpec,
    show_hidden: bool,
    filter_text: String,
    filter: NameFilter,
}

impl FolderState {
    fn rebuild_order(&mut self) {
        let name_matcher = (!self.filter.name.is_empty())
            .then(|| rf_linux::search::name_matcher(&self.filter.name));
        let mut idx: Vec<usize> = (0..self.entries.len())
            .filter(|&i| {
                let e = &self.entries[i];
                if !self.show_hidden && (e.attrs & attrs::HIDDEN != 0) {
                    return false;
                }
                if !self.filter_text.is_empty() {
                    if !self.filter.ext_ok(&e.name) {
                        return false;
                    }
                    if let Some(ref m) = name_matcher {
                        if !m(&e.name) {
                            return false;
                        }
                    }
                }
                true
            })
            .collect();
        let entries = &self.entries;
        let spec = self.spec;
        idx.sort_by(|&a, &b| spec.compare(&entries[a], &entries[b]));
        self.order = idx;
    }
}

/// Opaque folder listing handle. Thread-safe via internal `RwLock`.
pub struct RfFolder {
    state: RwLock<FolderState>,
}

fn sort_key_from_i32(col: i32) -> SortKey {
    match col {
        0 => SortKey::Name,
        1 => SortKey::Modified,
        2 => SortKey::Created,
        3 => SortKey::Size,
        4 => SortKey::Type,
        _ => SortKey::Name,
    }
}

fn load_entries(path: &Path) -> Result<Vec<Entry>, RfStatus> {
    let mut all = Vec::new();
    match rf_linux::list_dir(path, 2048, &|| false, &mut |batch| all.extend(batch)) {
        Ok(_) => Ok(all),
        Err(rf_linux::ListError::NotFound) => {
            set_last_error(format!("folder not found: {}", path.display()));
            Err(RfStatus::NotFound)
        }
        Err(rf_linux::ListError::AccessDenied) => {
            set_last_error(format!("permission denied: {}", path.display()));
            Err(RfStatus::PermissionDenied)
        }
        Err(rf_linux::ListError::Cancelled) => {
            set_last_error("listing cancelled");
            Err(RfStatus::Cancelled)
        }
        Err(e) => {
            set_last_error(format!("failed to list {}: {e:?}", path.display()));
            Err(RfStatus::Other)
        }
    }
}

/// Opens and lists a directory. Returns `NULL` on error (check `rf_last_error()`).
/// Free with `rf_folder_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_folder_open(path: *const c_char, show_hidden: bool) -> *mut RfFolder {
    ffi_ptr(|| {
        let p = PathBuf::from(unsafe { cstr_to_str(path)? });
        let entries = load_entries(&p)?;
        let mut state = FolderState {
            path: p,
            entries,
            order: Vec::new(),
            spec: SortSpec::default(),
            show_hidden,
            filter_text: String::new(),
            filter: namefilter::parse(""),
        };
        state.rebuild_order();
        Ok(Box::into_raw(Box::new(RfFolder { state: RwLock::new(state) })))
    })
}

/// Frees an `RfFolder` handle. Safe to call with `NULL`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_folder_free(folder: *mut RfFolder) {
    if !folder.is_null() {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            drop(Box::from_raw(folder));
        }));
    }
}

/// Reloads the folder's entries from disk, preserving sort, hidden flag, and filter.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_folder_reload(folder: *mut RfFolder) -> i32 {
    ffi_try(|| {
        let f = unsafe { folder.as_ref() }.ok_or(RfStatus::NullArg)?;
        let path = f.state.read().path.clone();
        let entries = load_entries(&path)?;
        let mut st = f.state.write();
        st.entries = entries;
        st.rebuild_order();
        Ok(())
    })
}

/// Returns the folder's path as a newly allocated UTF-8 string (free with `rf_string_free`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_folder_path(folder: *const RfFolder) -> *mut c_char {
    ffi_ptr(|| {
        let f = unsafe { folder.as_ref() }.ok_or(RfStatus::NullArg)?;
        Ok(into_cstring(path_to_string(&f.state.read().path)))
    })
}

/// Returns the number of visible (filtered) items in the folder.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_folder_len(folder: *const RfFolder) -> usize {
    let Some(f) = (unsafe { folder.as_ref() }) else { return 0 };
    f.state.read().order.len()
}

/// Returns the total number of entries in the folder before hidden/name filtering.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_folder_total_len(folder: *const RfFolder) -> usize {
    let Some(f) = (unsafe { folder.as_ref() }) else { return 0 };
    f.state.read().entries.len()
}

/// Updates sorting. `sort_column`: 0=Name, 1=Modified, 2=Created, 3=Size, 4=Type.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_folder_sort(
    folder: *mut RfFolder,
    sort_column: i32,
    ascending: bool,
    dirs_first: bool,
) -> i32 {
    ffi_try(|| {
        let f = unsafe { folder.as_ref() }.ok_or(RfStatus::NullArg)?;
        let mut st = f.state.write();
        st.spec = SortSpec {
            key: sort_key_from_i32(sort_column),
            dir: if ascending { SortDir::Asc } else { SortDir::Desc },
            dirs_first,
            files_first: false,
        };
        st.rebuild_order();
        Ok(())
    })
}

/// Shows or hides dotfiles / hidden entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_folder_set_show_hidden(
    folder: *mut RfFolder,
    show_hidden: bool,
) -> i32 {
    ffi_try(|| {
        let f = unsafe { folder.as_ref() }.ok_or(RfStatus::NullArg)?;
        let mut st = f.state.write();
        st.show_hidden = show_hidden;
        st.rebuild_order();
        Ok(())
    })
}

/// Sets the live name filter (supports RustyFiles namefilter syntax: substrings, globs, `.ext`).
/// Pass `NULL` or `""` to clear the filter.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_folder_set_filter(
    folder: *mut RfFolder,
    query: *const c_char,
) -> i32 {
    ffi_try(|| {
        let f = unsafe { folder.as_ref() }.ok_or(RfStatus::NullArg)?;
        let q = unsafe { opt_cstr_to_str(query)? }.unwrap_or("");
        let mut st = f.state.write();
        st.filter_text = q.to_string();
        st.filter = namefilter::parse(q);
        st.rebuild_order();
        Ok(())
    })
}

/// Reads item metadata at `index` into `out` (fast struct path for `QAbstractListModel::data`).
/// Caller must free `out->name` and `out->ext` via `rf_file_item_free_fields`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_folder_get_item(
    folder: *const RfFolder,
    index: usize,
    out: *mut RfFileItem,
) -> i32 {
    ffi_try(|| {
        let f = unsafe { folder.as_ref() }.ok_or(RfStatus::NullArg)?;
        let out_ref = unsafe { out.as_mut() }.ok_or(RfStatus::NullArg)?;
        let st = f.state.read();
        let Some(&entry_idx) = st.order.get(index) else {
            set_last_error(format!("index {index} out of bounds (len={})", st.order.len()));
            return Err(RfStatus::NotFound);
        };
        let e = &st.entries[entry_idx];
        *out_ref = RfFileItem {
            name: into_cstring(e.name.as_ref()),
            ext: into_cstring(e.ext.as_ref()),
            is_dir: e.is_dir(),
            hidden: e.attrs & attrs::HIDDEN != 0,
            link: e.link,
            readonly: e.attrs & attrs::READONLY != 0,
            size: e.size,
            modified_ms: e.modified_ms,
            created_ms: e.created_ms,
        };
        Ok(())
    })
}

/// Frees the owned string fields inside an `RfFileItem`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_file_item_free_fields(item: *mut RfFileItem) {
    if let Some(it) = unsafe { item.as_mut() } {
        unsafe {
            crate::rf_string_free(it.name);
            crate::rf_string_free(it.ext);
        }
        it.name = std::ptr::null_mut();
        it.ext = std::ptr::null_mut();
    }
}

/// Reads item at `index` as a JSON object string (free with `rf_string_free`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_folder_get_item_json(
    folder: *const RfFolder,
    index: usize,
    out_json: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let f = unsafe { folder.as_ref() }.ok_or(RfStatus::NullArg)?;
        let st = f.state.read();
        let Some(&entry_idx) = st.order.get(index) else {
            set_last_error(format!("index {index} out of bounds (len={})", st.order.len()));
            return Err(RfStatus::NotFound);
        };
        let item = FileItemJson::from(&st.entries[entry_idx]);
        unsafe { write_json_out(out_json, &item) }
    })
}

/// Finds the visible index of an item by exact name, or returns `-1` if not found.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_folder_index_of(folder: *const RfFolder, name: *const c_char) -> isize {
    let Ok(Ok(idx)) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<isize, RfStatus> {
        let f = unsafe { folder.as_ref() }.ok_or(RfStatus::NullArg)?;
        let want = unsafe { cstr_to_str(name)? };
        let st = f.state.read();
        for (pos, &entry_idx) in st.order.iter().enumerate() {
            if st.entries[entry_idx].name.as_ref() == want {
                return Ok(pos as isize);
            }
        }
        Ok(-1)
    })) else {
        return -1;
    };
    idx
}

/// Opaque directory watcher handle wrapping `rf_linux::watch::DirWatch`.
pub struct RfDirWatch {
    _watch: rf_linux::watch::DirWatch,
}

/// Callback invoked on a background thread when a watched directory changes.
pub type RfWatchCallback = extern "C" fn(user_data: *mut c_void);

/// Starts watching `dir` for changes with `debounce_ms` debounce interval.
/// `callback` is invoked from a background thread; Qt callers should marshal to the GUI thread
/// with `QMetaObject::invokeMethod`. Free with `rf_watch_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_watch_dir(
    dir: *const c_char,
    debounce_ms: u64,
    callback: RfWatchCallback,
    user_data: *mut c_void,
) -> *mut RfDirWatch {
    ffi_ptr(|| {
        let path = PathBuf::from(unsafe { cstr_to_str(dir)? });
        let ud = SendPtr(user_data);
        let w = rf_linux::watch::watch_dir(
            &path,
            Duration::from_millis(debounce_ms.max(20)),
            move || {
                let ud = ud;
                callback(ud.0);
            },
        )
        .map_err(|e| crate::status_from_anyhow(&e))?;
        Ok(Box::into_raw(Box::new(RfDirWatch { _watch: w })))
    })
}

/// Stops and frees a directory watcher. Safe to call with `NULL`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_watch_free(watch: *mut RfDirWatch) {
    if !watch.is_null() {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            drop(Box::from_raw(watch));
        }));
    }
}
