//! Recursive parallel file search (wrapping `rf_linux::search::search`).

use std::ffi::{CString, c_char, c_void};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use rf_core::entry::attrs;
use rf_linux::search::{SearchQuery, search};
use serde::Serialize;

use crate::{cstr_to_str, ffi_try, path_to_string, status_from_anyhow, write_json_out};

#[derive(Serialize)]
struct SearchHitJson {
    path: String,
    name: String,
    ext: String,
    is_dir: bool,
    size: u64,
    modified_ms: i64,
    hidden: bool,
    link: bool,
}

#[derive(Serialize)]
struct SearchStatsJson {
    dirs_scanned: usize,
    entries_scanned: usize,
    hits: usize,
    skipped_dirs: usize,
    truncated: bool,
    cancelled: bool,
}

/// Callback invoked with each batch of search hits as a JSON array string.
/// Return `true` to cancel the search, `false` to continue.
pub type RfSearchBatchCallback = extern "C" fn(hits_json: *const c_char, user_data: *mut c_void) -> bool;

/// Searches `root` recursively for `pattern` (case-insensitive substring or `*`/`?` glob).
/// Invokes `on_batch` on the calling thread with JSON arrays of hits.
/// Writes final search statistics JSON to `out_stats_json` (if non-NULL).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_search_run(
    root: *const c_char,
    pattern: *const c_char,
    include_hidden: bool,
    max_results: usize,
    on_batch: Option<RfSearchBatchCallback>,
    user_data: *mut c_void,
    out_stats_json: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let q = SearchQuery {
            root: PathBuf::from(unsafe { cstr_to_str(root)? }),
            pattern: unsafe { cstr_to_str(pattern)? }.to_string(),
            include_hidden,
            max_results: if max_results == 0 { 10_000 } else { max_results },
        };
        let cancelled = AtomicBool::new(false);
        let stats = search(
            &q,
            &|| cancelled.load(Ordering::Relaxed),
            &mut |batch| {
                if let Some(cb) = on_batch {
                    let hits: Vec<SearchHitJson> = batch
                        .into_iter()
                        .map(|h| SearchHitJson {
                            path: path_to_string(&h.path),
                            name: h.entry.name.to_string(),
                            ext: h.entry.ext.to_string(),
                            is_dir: h.entry.is_dir(),
                            size: h.entry.size,
                            modified_ms: h.entry.modified_ms,
                            hidden: h.entry.attrs & attrs::HIDDEN != 0,
                            link: h.entry.link,
                        })
                        .collect();
                    if let Ok(json) = serde_json::to_string(&hits) {
                        if let Ok(cstr) = CString::new(json) {
                            if cb(cstr.as_ptr(), user_data) {
                                cancelled.store(true, Ordering::Relaxed);
                            }
                        }
                    }
                }
            },
        )
        .map_err(|e| status_from_anyhow(&e))?;

        if !out_stats_json.is_null() {
            let out = SearchStatsJson {
                dirs_scanned: stats.dirs_scanned,
                entries_scanned: stats.entries_scanned,
                hits: stats.hits,
                skipped_dirs: stats.skipped_dirs,
                truncated: stats.truncated,
                cancelled: stats.cancelled,
            };
            unsafe { write_json_out(out_stats_json, &out)? };
        }
        Ok(())
    })
}
