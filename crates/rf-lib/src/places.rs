//! Places, drives, known folders, recent files, GVFS mounts, FreeDesktop Trash, and Git status.

use std::ffi::c_char;
use std::path::PathBuf;
use std::time::Duration;

use serde::Serialize;

use crate::{
    RfStatus, cstr_json_strings, cstr_to_str, ffi_try, path_to_string, status_from_anyhow,
    write_json_out, write_string_out,
};

#[derive(Serialize)]
struct DriveJson {
    root: String,
    label: String,
    display_name: String,
    kind: &'static str,
    total: u64,
    free: u64,
    fs: String,
    external: bool,
    no_media: bool,
}

/// Lists mounted and available drives as a JSON array.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_drives_list_json(out_json: *mut *mut c_char) -> i32 {
    ffi_try(|| {
        let drives: Vec<DriveJson> = rf_linux::list_drives()
            .into_iter()
            .map(|d| {
                let kind = match d.kind {
                    rf_linux::DriveKind::Fixed => "fixed",
                    rf_linux::DriveKind::Removable => "removable",
                    rf_linux::DriveKind::Network => "network",
                    rf_linux::DriveKind::Optical => "optical",
                    rf_linux::DriveKind::RamDisk => "ramdisk",
                    rf_linux::DriveKind::Unknown => "unknown",
                };
                DriveJson {
                    display_name: d.display_name(),
                    root: path_to_string(&d.root),
                    label: d.label,
                    kind,
                    total: d.total,
                    free: d.free,
                    fs: d.fs,
                    external: d.external,
                    no_media: d.no_media,
                }
            })
            .collect();
        unsafe { write_json_out(out_json, &drives) }
    })
}

/// Queries total and free space (in bytes) for the filesystem containing `path`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_drives_space(
    path: *const c_char,
    out_total: *mut u64,
    out_free: *mut u64,
) -> i32 {
    ffi_try(|| {
        let p = PathBuf::from(unsafe { cstr_to_str(path)? });
        let tot = unsafe { out_total.as_mut() }.ok_or(RfStatus::NullArg)?;
        let fr = unsafe { out_free.as_mut() }.ok_or(RfStatus::NullArg)?;
        match rf_linux::drives::space_of(&p) {
            Some((f, t)) => {
                *tot = t;
                *fr = f;
                Ok(())
            }
            None => {
                crate::set_last_error(format!("could not read disk space for {}", p.display()));
                Err(RfStatus::NotFound)
            }
        }
    })
}

#[derive(Serialize)]
struct KnownFolderJson {
    id: &'static str,
    title: &'static str,
    path: String,
}

/// Lists standard XDG user folders (Home, Desktop, Downloads, Documents, Pictures, Music, Videos).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_known_folders_json(out_json: *mut *mut c_char) -> i32 {
    ffi_try(|| {
        let items: Vec<KnownFolderJson> = rf_linux::known_folders()
            .into_iter()
            .map(|(k, p)| {
                let id = match k {
                    rf_linux::KnownFolder::Profile => "home",
                    rf_linux::KnownFolder::Desktop => "desktop",
                    rf_linux::KnownFolder::Downloads => "downloads",
                    rf_linux::KnownFolder::Documents => "documents",
                    rf_linux::KnownFolder::Pictures => "pictures",
                    rf_linux::KnownFolder::Music => "music",
                    rf_linux::KnownFolder::Videos => "videos",
                };
                KnownFolderJson {
                    id,
                    title: k.title(),
                    path: path_to_string(&p),
                }
            })
            .collect();
        unsafe { write_json_out(out_json, &items) }
    })
}

#[derive(Serialize)]
struct RecentItemJson {
    path: String,
    timestamp_ms: i64,
}

/// Lists recently used files from FreeDesktop `recently-used.xbel`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_recent_list_json(limit: usize, out_json: *mut *mut c_char) -> i32 {
    ffi_try(|| {
        let items: Vec<RecentItemJson> = rf_linux::recent::items(limit)
            .into_iter()
            .map(|(p, ts)| RecentItemJson {
                path: path_to_string(&p),
                timestamp_ms: ts,
            })
            .collect();
        unsafe { write_json_out(out_json, &items) }
    })
}

#[derive(Serialize)]
struct GvfsMountJson {
    label: String,
    path: String,
}

/// Lists active GVFS mounts as JSON.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_gvfs_mounts_json(out_json: *mut *mut c_char) -> i32 {
    ffi_try(|| {
        let list: Vec<GvfsMountJson> = rf_linux::gvfs::mounts()
            .into_iter()
            .map(|(label, p)| GvfsMountJson { label, path: path_to_string(&p) })
            .collect();
        unsafe { write_json_out(out_json, &list) }
    })
}

/// Mounts a GVFS URI (e.g. `smb://server/share`) and writes the local mount point to `out_path`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_gvfs_mount(
    uri: *const c_char,
    timeout_ms: u64,
    out_path: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let u = unsafe { cstr_to_str(uri)? };
        let path = rf_linux::gvfs::mount(u, Duration::from_millis(timeout_ms.max(1000)))
            .map_err(|e| status_from_anyhow(&e))?;
        unsafe { write_string_out(out_path, path_to_string(&path)) }
    })
}

/// Unmounts a GVFS mount directory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_gvfs_unmount(dir: *const c_char, timeout_ms: u64) -> i32 {
    ffi_try(|| {
        let p = PathBuf::from(unsafe { cstr_to_str(dir)? });
        rf_linux::gvfs::unmount(&p, Duration::from_millis(timeout_ms.max(1000)))
            .map_err(|e| status_from_anyhow(&e))
    })
}

#[derive(Serialize)]
struct TrashItemJson {
    key: String,
    name: String,
    original_dir: String,
    is_dir: bool,
    size: u64,
    deleted_ms: i64,
}

/// Lists items in the FreeDesktop Trash as a JSON array.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_trash_list_json(out_json: *mut *mut c_char) -> i32 {
    ffi_try(|| {
        let items: Vec<TrashItemJson> = rf_linux::recycle::list()
            .map_err(|e| status_from_anyhow(&e))?
            .into_iter()
            .map(|it| TrashItemJson {
                key: it.parsing_path,
                name: it.name,
                original_dir: it.original_location,
                is_dir: it.is_dir,
                size: it.size,
                deleted_ms: it.deleted_ms,
            })
            .collect();
        unsafe { write_json_out(out_json, &items) }
    })
}

/// Restores trash items identified by `keys_json` (JSON array of `key` strings from `rf_trash_list_json`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_trash_restore(keys_json: *const c_char) -> i32 {
    ffi_try(|| {
        let keys = unsafe { cstr_json_strings(keys_json)? };
        let items = rf_linux::recycle::items_by_keys(&keys).map_err(|e| status_from_anyhow(&e))?;
        rf_linux::recycle::restore(&items).map_err(|e| status_from_anyhow(&e))
    })
}

/// Permanently deletes specific trash items by `keys_json`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_trash_delete(keys_json: *const c_char) -> i32 {
    ffi_try(|| {
        let keys = unsafe { cstr_json_strings(keys_json)? };
        rf_linux::recycle::delete_by_keys(&keys).map_err(|e| status_from_anyhow(&e))
    })
}

/// Empties the FreeDesktop Trash.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_trash_empty() -> i32 {
    ffi_try(|| rf_linux::recycle::empty(false).map_err(|e| status_from_anyhow(&e)))
}

/// Returns total item count and byte size of the Trash.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_trash_info(out_count: *mut u64, out_bytes: *mut u64) -> i32 {
    ffi_try(|| {
        let cnt = unsafe { out_count.as_mut() }.ok_or(RfStatus::NullArg)?;
        let bytes = unsafe { out_bytes.as_mut() }.ok_or(RfStatus::NullArg)?;
        let (c, b) = rf_linux::recycle::info().map_err(|e| status_from_anyhow(&e))?;
        *bytes = b;
        *cnt = c;
        Ok(())
    })
}

/// Finds the enclosing Git repository root for `dir`, writing `""` if not inside a repo.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_git_repo_root(
    dir: *const c_char,
    out_root: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let p = PathBuf::from(unsafe { cstr_to_str(dir)? });
        let root = rf_linux::git::repo_root(&p)
            .map(|r| path_to_string(&r))
            .unwrap_or_default();
        unsafe { write_string_out(out_root, root) }
    })
}

#[derive(Serialize)]
struct GitBranchJson {
    name: String,
    current: bool,
    remote: bool,
}

/// Lists local and remote branches for the Git repository at `repo_root` as JSON.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_git_branches_json(
    repo_root: *const c_char,
    out_json: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let p = PathBuf::from(unsafe { cstr_to_str(repo_root)? });
        let branches: Vec<GitBranchJson> = rf_linux::git::branches(&p)
            .map_err(|e| status_from_anyhow(&e))?
            .into_iter()
            .map(|b| GitBranchJson {
                name: b.name,
                current: b.is_head,
                remote: b.is_remote,
            })
            .collect();
        unsafe { write_json_out(out_json, &branches) }
    })
}

#[derive(Serialize)]
struct GitStatusSummaryJson {
    branch: String,
    ahead: u32,
    behind: u32,
    detached: bool,
}

/// Reads the Git status summary (branch, ahead/behind, detached) for `repo_root`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_git_status_json(
    repo_root: *const c_char,
    out_json: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let p = PathBuf::from(unsafe { cstr_to_str(repo_root)? });
        let st = rf_linux::git::status(&p).map_err(|e| status_from_anyhow(&e))?;
        let out = GitStatusSummaryJson {
            detached: st.branch.is_empty(),
            branch: st.branch,
            ahead: st.ahead,
            behind: st.behind,
        };
        unsafe { write_json_out(out_json, &out) }
    })
}
