//! Disk usage analyzer, treemap squarify layout, and duplicate file finder.

use std::ffi::c_char;
use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::Mutex;
use rf_core::treemap::{self, Rect};
use rf_linux::diskusage::{DiskScan, DiskTree, Metric};
use rf_linux::duplicates::{DupScan, Outcome};
use serde::Serialize;

use crate::{RfStatus, cstr_to_str, ffi_ptr, ffi_try, path_to_string, set_last_error, write_json_out};

/// Opaque background disk usage scanner handle.
pub struct RfDiskScan {
    scan: DiskScan,
    tree: Mutex<Option<Arc<DiskTree>>>,
}

impl RfDiskScan {
    fn ensure_tree(&self) -> Option<Arc<DiskTree>> {
        let mut guard = self.tree.lock();
        if guard.is_none() {
            if let Some(t) = self.scan.take() {
                *guard = Some(Arc::new(t));
            }
        }
        guard.clone()
    }
}

/// Starts a background disk usage scan of `root`. Free with `rf_diskscan_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_diskscan_start(root: *const c_char) -> *mut RfDiskScan {
    ffi_ptr(|| {
        let p = PathBuf::from(unsafe { cstr_to_str(root)? });
        if !p.exists() {
            set_last_error(format!("path not found: {}", p.display()));
            return Err(RfStatus::NotFound);
        }
        let scan = DiskScan::start(p);
        Ok(Box::into_raw(Box::new(RfDiskScan {
            scan,
            tree: Mutex::new(None),
        })))
    })
}

/// Cancels and frees a disk usage scanner. Safe to call with `NULL`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_diskscan_free(scan: *mut RfDiskScan) {
    if !scan.is_null() {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            drop(Box::from_raw(scan));
        }));
    }
}

/// Cancels an in-progress disk scan.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_diskscan_cancel(scan: *const RfDiskScan) {
    if let Some(s) = unsafe { scan.as_ref() } {
        s.scan.cancel();
    }
}

/// Polls scan progress. Returns `true` when finished and tree data is ready.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_diskscan_poll(
    scan: *const RfDiskScan,
    out_entries: *mut u64,
    out_bytes: *mut u64,
) -> bool {
    let Some(s) = (unsafe { scan.as_ref() }) else { return false };
    let (entries, bytes) = s.scan.progress();
    if let Some(e) = unsafe { out_entries.as_mut() } {
        *e = entries;
    }
    if let Some(b) = unsafe { out_bytes.as_mut() } {
        *b = bytes;
    }
    s.ensure_tree().is_some()
}

#[derive(Serialize)]
struct DiskNodeJson {
    id: u32,
    name: String,
    path: String,
    is_dir: bool,
    size: u64,
    allocated: u64,
    files: u32,
}

#[derive(Serialize)]
struct DiskChildrenJson {
    parent_id: u32,
    total_size: u64,
    total_allocated: u64,
    total_files: u32,
    skipped: u32,
    cancelled: bool,
    children: Vec<DiskNodeJson>,
}

/// Returns the sorted children of node `node_id` (0 = root) once the scan is finished.
/// `on_disk`: `false` = logical file size, `true` = allocated size on disk.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_diskscan_children_json(
    scan: *const RfDiskScan,
    node_id: u32,
    on_disk: bool,
    out_json: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let s = unsafe { scan.as_ref() }.ok_or(RfStatus::NullArg)?;
        let Some(tree) = s.ensure_tree() else {
            set_last_error("disk scan not finished yet");
            return Err(RfStatus::Other);
        };
        if (node_id as usize) >= tree.len() {
            set_last_error(format!("invalid node id {node_id}"));
            return Err(RfStatus::NotFound);
        }
        let metric = if on_disk { Metric::OnDisk } else { Metric::Logical };
        let children: Vec<DiskNodeJson> = tree
            .sorted_children(node_id, metric)
            .into_iter()
            .map(|id| DiskNodeJson {
                id,
                name: tree.name(id).to_string(),
                path: path_to_string(&tree.path(id)),
                is_dir: tree.is_dir(id),
                size: tree.size(id),
                allocated: tree.allocated(id),
                files: tree.files(id),
            })
            .collect();
        let out = DiskChildrenJson {
            parent_id: node_id,
            total_size: tree.size(node_id),
            total_allocated: tree.allocated(node_id),
            total_files: tree.files(node_id),
            skipped: tree.skipped(),
            cancelled: tree.cancelled(),
            children,
        };
        unsafe { write_json_out(out_json, &out) }
    })
}

#[derive(Serialize)]
struct TreemapRectJson {
    id: u32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

/// Computes a squarified treemap layout for the direct children of `node_id` inside `(width, height)`.
/// Returns JSON array `[{id, x, y, w, h}]`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_diskscan_treemap_json(
    scan: *const RfDiskScan,
    node_id: u32,
    on_disk: bool,
    width: f32,
    height: f32,
    out_json: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let s = unsafe { scan.as_ref() }.ok_or(RfStatus::NullArg)?;
        let Some(tree) = s.ensure_tree() else {
            set_last_error("disk scan not finished yet");
            return Err(RfStatus::Other);
        };
        let metric = if on_disk { Metric::OnDisk } else { Metric::Logical };
        let ids = tree.sorted_children(node_id, metric);
        let weights: Vec<u64> = ids.iter().map(|&id| tree.weight(id, metric)).collect();
        let rects = treemap::squarify(&weights, Rect { x: 0.0, y: 0.0, w: width, h: height });
        let out: Vec<TreemapRectJson> = ids
            .into_iter()
            .zip(rects)
            .map(|(id, r)| TreemapRectJson { id, x: r.x, y: r.y, w: r.w, h: r.h })
            .collect();
        unsafe { write_json_out(out_json, &out) }
    })
}

/// Opaque background duplicate file scanner handle.
pub struct RfDupScan {
    scan: DupScan,
    outcome: Mutex<Option<Outcome>>,
}

/// Starts a background duplicate scan from a finished `RfDiskScan` under `node_id` (0 = root),
/// ignoring files smaller than `min_bytes`. Free with `rf_dupscan_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_dupscan_start(
    disk_scan: *const RfDiskScan,
    node_id: u32,
    min_bytes: u64,
) -> *mut RfDupScan {
    ffi_ptr(|| {
        let ds = unsafe { disk_scan.as_ref() }.ok_or(RfStatus::NullArg)?;
        let Some(tree) = ds.ensure_tree() else {
            set_last_error("disk scan must finish before starting duplicate scan");
            return Err(RfStatus::Other);
        };
        let scan = DupScan::start(tree, node_id, min_bytes);
        Ok(Box::into_raw(Box::new(RfDupScan {
            scan,
            outcome: Mutex::new(None),
        })))
    })
}

/// Cancels and frees a duplicate scanner. Safe to call with `NULL`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_dupscan_free(scan: *mut RfDupScan) {
    if !scan.is_null() {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            drop(Box::from_raw(scan));
        }));
    }
}

/// Cancels an in-progress duplicate scan.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_dupscan_cancel(scan: *const RfDupScan) {
    if let Some(s) = unsafe { scan.as_ref() } {
        s.scan.cancel();
    }
}

/// Polls duplicate scan status. Returns `true` when finished and results can be fetched.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_dupscan_is_done(scan: *const RfDupScan) -> bool {
    let Some(s) = (unsafe { scan.as_ref() }) else { return false };
    let mut guard = s.outcome.lock();
    if guard.is_none() {
        if let Some(out) = s.scan.take() {
            *guard = Some(out);
        }
    }
    guard.is_some()
}

#[derive(Serialize)]
struct DupFileJson {
    path: String,
    modified_ms: u64,
    protected: bool,
}

#[derive(Serialize)]
struct DupGroupJson {
    size: u64,
    files: Vec<DupFileJson>,
}

#[derive(Serialize)]
struct DupOutcomeJson {
    groups: Vec<DupGroupJson>,
    reclaimable_bytes: u64,
    skipped: u64,
    cancelled: bool,
}

/// Returns the duplicate scan results as JSON once finished.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_dupscan_results_json(
    scan: *const RfDupScan,
    out_json: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let s = unsafe { scan.as_ref() }.ok_or(RfStatus::NullArg)?;
        let mut guard = s.outcome.lock();
        if guard.is_none() {
            if let Some(o) = s.scan.take() {
                *guard = Some(o);
            }
        }
        let Some(ref o) = *guard else {
            set_last_error("duplicate scan not finished yet");
            return Err(RfStatus::Other);
        };
        let reclaimable_bytes: u64 = o
            .groups
            .iter()
            .map(|g| g.size.saturating_mul(g.files.len().saturating_sub(1) as u64))
            .sum();
        let out = DupOutcomeJson {
            groups: o
                .groups
                .iter()
                .map(|g| DupGroupJson {
                    size: g.size,
                    files: g
                        .files
                        .iter()
                        .map(|f| DupFileJson {
                            path: path_to_string(&f.path),
                            modified_ms: f.modified,
                            protected: f.protected,
                        })
                        .collect(),
                })
                .collect(),
            reclaimable_bytes,
            skipped: o.skipped as u64,
            cancelled: o.cancelled,
        };
        unsafe { write_json_out(out_json, &out) }
    })
}
