//! File operations: copy, move, delete (trash or permanent), rename, create, stat,
//! folder size, cryptographic hashing, open / open-with, terminal launch, and file lockers.

use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rf_linux::fileops::{Tracker, Transfer};
use serde::Serialize;

use crate::{
    RfStatus, SendPtr, cstr_json_paths, cstr_to_str, ffi_try, opt_cstr_to_str, path_to_string,
    set_last_error, status_from_anyhow, status_from_io, write_json_out, write_string_out,
};

/// Progress callback for copy/move/delete operations.
/// Return `true` to cancel the operation, `false` to continue.
pub type RfTransferCallback = extern "C" fn(done_bytes: u64, total_bytes: u64, current_item: *const c_char, user_data: *mut c_void) -> bool;

/// Progress callback for hashing operations.
/// Return `true` to cancel, `false` to continue.
pub type RfProgressCallback = extern "C" fn(done: u64, total: u64, user_data: *mut c_void) -> bool;

fn make_tracker(cb: Option<RfTransferCallback>, user_data: *mut c_void) -> Arc<Tracker> {
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_for_cb = cancel.clone();
    let ud = SendPtr(user_data);
    let on_progress: Box<dyn Fn(u32, u32, Option<String>) + Send + Sync> = match cb {
        Some(f) => Box::new(move |done, total, item| {
            let ud = ud;
            let text = item.unwrap_or_default();
            let c_item = std::ffi::CString::new(text.replace('\0', "")).unwrap_or_default();
            if f(done as u64, total as u64, c_item.as_ptr(), ud.0) {
                cancel_for_cb.store(true, Ordering::Relaxed);
            }
        }),
        None => Box::new(|_, _, _| {}),
    };
    Arc::new(Tracker::new(on_progress, cancel))
}

/// Copies or moves `sources_json` (JSON array of paths) into `dest_dir`.
/// `is_move`: `false` = copy, `true` = move.
/// `on_progress` may be `NULL`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_fileops_transfer(
    is_move: bool,
    sources_json: *const c_char,
    dest_dir: *const c_char,
    on_progress: Option<RfTransferCallback>,
    user_data: *mut c_void,
) -> i32 {
    ffi_try(|| {
        let sources = unsafe { cstr_json_paths(sources_json)? };
        let dest = PathBuf::from(unsafe { cstr_to_str(dest_dir)? });
        let kind = if is_move { Transfer::Move } else { Transfer::Copy };
        let tracker = make_tracker(on_progress, user_data);
        let ok = rf_linux::fileops::transfer_tracked(kind, &sources, &dest, tracker)
            .map_err(|e| status_from_anyhow(&e))?;
        if !ok {
            set_last_error("transfer cancelled");
            return Err(RfStatus::Cancelled);
        }
        Ok(())
    })
}

/// Deletes `paths_json` (JSON array of paths), either to the FreeDesktop Trash (`permanent=false`)
/// or permanently (`permanent=true`). `on_progress` may be `NULL`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_fileops_delete(
    paths_json: *const c_char,
    permanent: bool,
    on_progress: Option<RfTransferCallback>,
    user_data: *mut c_void,
) -> i32 {
    ffi_try(|| {
        let paths = unsafe { cstr_json_paths(paths_json)? };
        let tracker = make_tracker(on_progress, user_data);
        let ok = rf_linux::fileops::delete_tracked(&paths, permanent, tracker)
            .map_err(|e| status_from_anyhow(&e))?;
        if !ok {
            set_last_error("delete cancelled");
            return Err(RfStatus::Cancelled);
        }
        Ok(())
    })
}

/// Renames `path` to `new_name` in the same folder without overwriting an existing entry.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_fileops_rename(path: *const c_char, new_name: *const c_char) -> i32 {
    ffi_try(|| {
        let p = PathBuf::from(unsafe { cstr_to_str(path)? });
        let name = unsafe { cstr_to_str(new_name)? };
        rf_linux::fileops::rename(&p, name).map_err(|e| status_from_anyhow(&e))?;
        Ok(())
    })
}

/// Creates a new folder in `dir` and writes the created path to `out_path` (free with `rf_string_free`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_fileops_new_folder(
    dir: *const c_char,
    name: *const c_char,
    out_path: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let d = PathBuf::from(unsafe { cstr_to_str(dir)? });
        let n = unsafe { cstr_to_str(name)? };
        let created = rf_linux::fileops::new_folder(&d, n).map_err(|e| status_from_anyhow(&e))?;
        unsafe { write_string_out(out_path, path_to_string(&created)) }
    })
}

/// Creates a new empty text file in `dir` and writes the created path to `out_path`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_fileops_new_text_file(
    dir: *const c_char,
    name: *const c_char,
    out_path: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let d = PathBuf::from(unsafe { cstr_to_str(dir)? });
        let n = unsafe { cstr_to_str(name)? };
        let created = rf_linux::fileops::new_text_file(&d, n).map_err(|e| status_from_anyhow(&e))?;
        unsafe { write_string_out(out_path, path_to_string(&created)) }
    })
}

/// Returns a unique non-colliding path in `dir` for `stem` and `ext` (e.g. `".txt"` or `""`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_fileops_unique_name(
    dir: *const c_char,
    stem: *const c_char,
    ext: *const c_char,
    out_path: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let d = PathBuf::from(unsafe { cstr_to_str(dir)? });
        let s = unsafe { cstr_to_str(stem)? };
        let e = unsafe { opt_cstr_to_str(ext)? }.unwrap_or("");
        let unique = rf_linux::fileops::unique_name(&d, s, e);
        unsafe { write_string_out(out_path, path_to_string(&unique)) }
    })
}

/// Stats a single file or directory and returns its metadata as JSON.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_fileops_stat_json(
    path: *const c_char,
    out_json: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let p = PathBuf::from(unsafe { cstr_to_str(path)? });
        let parent = p.parent().unwrap_or_else(|| Path::new("/"));
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "/".into());
        match rf_linux::stat_entry(parent, &name) {
            Ok(Some(entry)) => {
                let item = crate::folder::FileItemJson::from(&entry);
                unsafe { write_json_out(out_json, &item) }
            }
            Ok(None) | Err(rf_linux::ListError::NotFound) => {
                set_last_error(format!("not found: {}", p.display()));
                Err(RfStatus::NotFound)
            }
            Err(rf_linux::ListError::AccessDenied) => {
                set_last_error(format!("permission denied: {}", p.display()));
                Err(RfStatus::PermissionDenied)
            }
            Err(e) => {
                set_last_error(format!("stat failed: {e:?}"));
                Err(RfStatus::Other)
            }
        }
    })
}

#[derive(Serialize)]
struct FolderSizeJson {
    bytes: u64,
    files: u64,
    dirs: u64,
}

/// Computes total recursive size of `dir` and returns `{bytes, files, dirs}` as JSON.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_fileops_folder_size_json(
    dir: *const c_char,
    out_json: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let p = PathBuf::from(unsafe { cstr_to_str(dir)? });
        let sz = rf_linux::foldersize::folder_size(&p, &|| false, &mut |_| {})
            .map_err(|e| status_from_anyhow(&e))?;
        let out = FolderSizeJson {
            bytes: sz.bytes,
            files: sz.files,
            dirs: sz.dirs,
        };
        unsafe { write_json_out(out_json, &out) }
    })
}

#[derive(Serialize)]
struct HashesJson {
    md5: String,
    sha1: String,
    sha256: String,
    sha384: String,
    sha512: String,
    crc32: String,
    size: u64,
}

/// Computes MD5, SHA-1, SHA-256, SHA-384, SHA-512, and CRC32 hashes of `path`.
/// Returns JSON `{md5, sha1, sha256, sha384, sha512, crc32, size}`. `on_progress` may be `NULL`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_fileops_hash_json(
    path: *const c_char,
    on_progress: Option<RfProgressCallback>,
    user_data: *mut c_void,
    out_json: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let p = PathBuf::from(unsafe { cstr_to_str(path)? });
        let cancelled = AtomicBool::new(false);
        let h = rf_linux::hash::compute(
            &p,
            &mut |done, total| {
                if let Some(cb) = on_progress {
                    if cb(done, total, user_data) {
                        cancelled.store(true, Ordering::Relaxed);
                    }
                }
            },
            &|| cancelled.load(Ordering::Relaxed),
        )
        .map_err(|e| status_from_anyhow(&e))?;
        let out = HashesJson {
            md5: h.md5,
            sha1: h.sha1,
            sha256: h.sha256,
            sha384: h.sha384,
            sha512: h.sha512,
            crc32: h.crc32,
            size: h.size,
        };
        unsafe { write_json_out(out_json, &out) }
    })
}

/// Opens a file or folder with the desktop default handler (`xdg-open`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_shell_open(path: *const c_char) -> i32 {
    ffi_try(|| {
        let p = PathBuf::from(unsafe { cstr_to_str(path)? });
        rf_linux::shell::open(&p).map_err(|e| status_from_anyhow(&e))
    })
}

/// Opens a terminal emulator in `dir`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_shell_open_terminal(dir: *const c_char) -> i32 {
    ffi_try(|| {
        let p = PathBuf::from(unsafe { cstr_to_str(dir)? });
        rf_linux::shell::open_terminal(&p).map_err(|e| status_from_anyhow(&e))
    })
}

#[derive(Serialize)]
struct OpenWithAppJson {
    id: String,
    name: String,
}

/// Lists desktop applications registered to open files with extension `ext` (e.g. `".png"` or `"png"`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_openwith_handlers_json(
    ext: *const c_char,
    out_json: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let e = unsafe { cstr_to_str(ext)? };
        let apps: Vec<OpenWithAppJson> = rf_linux::openwith::handlers(e)
            .into_iter()
            .map(|a| OpenWithAppJson { id: a.id, name: a.name })
            .collect();
        unsafe { write_json_out(out_json, &apps) }
    })
}

/// Launches `app_id` (from `rf_openwith_handlers_json`) with `paths_json` (JSON array of paths).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_openwith_invoke(
    ext: *const c_char,
    app_id: *const c_char,
    paths_json: *const c_char,
) -> i32 {
    ffi_try(|| {
        let e = unsafe { cstr_to_str(ext)? };
        let id = unsafe { cstr_to_str(app_id)? };
        let paths = unsafe { cstr_json_paths(paths_json)? };
        rf_linux::openwith::invoke(e, id, &paths).map_err(|err| status_from_anyhow(&err))
    })
}

#[derive(Serialize)]
struct LockerJson {
    pid: u32,
    name: String,
    can_close: bool,
}

/// Lists processes currently holding open file handles under `paths_json` (JSON array of paths).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_lockers_who_holds_json(
    paths_json: *const c_char,
    out_json: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let paths = unsafe { cstr_json_paths(paths_json)? };
        let list: Vec<LockerJson> = rf_linux::lockers::who_holds(&paths)
            .map_err(|e| status_from_anyhow(&e))?
            .into_iter()
            .map(|l| {
                let can_close = rf_linux::lockers::can_close(&l);
                LockerJson { pid: l.pid, name: l.name, can_close }
            })
            .collect();
        unsafe { write_json_out(out_json, &list) }
    })
}

/// Checks whether a directory has at least one subdirectory (`out_has` set to true/false).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_fileops_has_subfolder(
    dir: *const c_char,
    out_has: *mut bool,
) -> i32 {
    ffi_try(|| {
        let d = PathBuf::from(unsafe { cstr_to_str(dir)? });
        let out = unsafe { out_has.as_mut() }.ok_or(RfStatus::NullArg)?;
        if !d.exists() {
            return Err(status_from_io(&std::io::Error::from(std::io::ErrorKind::NotFound)));
        }
        *out = rf_linux::has_subfolder(&d).unwrap_or(false);
        Ok(())
    })
}
