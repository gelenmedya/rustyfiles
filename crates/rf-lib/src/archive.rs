//! Archive inspection, extraction, compression, and editing (wrapping `rf-archive`).

use std::ffi::{CString, c_char, c_void};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use rf_archive::{CompressOptions, Format, Options, Progress};
use serde::Serialize;

use crate::{
    RfStatus, cstr_json_paths, cstr_json_strings, cstr_to_str, ffi_try, opt_cstr_to_str,
    path_to_string, set_last_error, status_from_anyhow, write_json_out,
};

/// Progress callback for archive extract/compress/edit operations.
/// Return `true` to cancel, `false` to continue.
pub type RfArchiveProgressCallback = extern "C" fn(
    done_bytes: u64,
    total_bytes: u64,
    current_entry: *const c_char,
    user_data: *mut c_void,
) -> bool;

fn parse_format(fmt: &str) -> Result<Format, RfStatus> {
    match fmt.to_ascii_lowercase().as_str() {
        "zip" => Ok(Format::Zip),
        "7z" | "sevenz" => Ok(Format::SevenZ),
        "tar.zst" | "tzst" => Ok(Format::TarZst),
        "tar" => Ok(Format::Tar),
        "tar.gz" | "tgz" => Ok(Format::TarGz),
        _ => {
            set_last_error(format!("unsupported archive format: {fmt}"));
            Err(RfStatus::Other)
        }
    }
}

/// Returns `true` if `path` has a supported archive extension.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_archive_is_supported(path: *const c_char) -> bool {
    let Ok(p) = (unsafe { cstr_to_str(path) }) else { return false };
    rf_archive::is_supported(std::path::Path::new(p))
}

/// Checks whether `path` requires a password to read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_archive_needs_password(
    path: *const c_char,
    out_needs: *mut bool,
) -> i32 {
    ffi_try(|| {
        let p = PathBuf::from(unsafe { cstr_to_str(path)? });
        let out = unsafe { out_needs.as_mut() }.ok_or(RfStatus::NullArg)?;
        *out = rf_archive::needs_password(&p).map_err(|e| status_from_anyhow(&e))?;
        Ok(())
    })
}

#[derive(Serialize)]
struct ArchiveEntryJson {
    path: String,
    size: u64,
    packed: u64,
    is_dir: bool,
    modified_ms: i64,
    encrypted: bool,
    is_link: bool,
}

/// Lists all entries in `archive_path` as JSON. `password` may be `NULL`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_archive_list_json(
    archive_path: *const c_char,
    password: *const c_char,
    out_json: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let p = PathBuf::from(unsafe { cstr_to_str(archive_path)? });
        let pw = unsafe { opt_cstr_to_str(password)? }.map(str::to_string);
        let opts = Options { password: pw, ..Options::default() };
        let entries: Vec<ArchiveEntryJson> = rf_archive::list_with(&p, &opts)
            .map_err(|e| status_from_anyhow(&e))?
            .into_iter()
            .map(|e| ArchiveEntryJson {
                path: e.path,
                size: e.size,
                packed: e.packed,
                is_dir: e.is_dir,
                modified_ms: e.modified_ms,
                encrypted: e.encrypted,
                is_link: e.is_link,
            })
            .collect();
        unsafe { write_json_out(out_json, &entries) }
    })
}

#[derive(Serialize)]
struct ExtractStatsJson {
    files: u64,
    dirs: u64,
    bytes: u64,
    renamed: u64,
    skipped: u64,
    dest_dir: String,
}

/// Extracts `archive_path` into `dest_dir`.
/// - `smart`: if `true`, extracts into a single folder only when the archive has multiple roots.
/// - `password`: optional password (`NULL` if none).
/// - `only_json`: optional JSON array of archive-internal paths to extract (`NULL` = all).
/// - `on_progress`: optional progress/cancel callback (`NULL` if not needed).
/// - `out_stats_json`: optional JSON output `{files, dirs, bytes, renamed, skipped, dest_dir}`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_archive_extract(
    archive_path: *const c_char,
    dest_dir: *const c_char,
    smart: bool,
    password: *const c_char,
    only_json: *const c_char,
    on_progress: Option<RfArchiveProgressCallback>,
    user_data: *mut c_void,
    out_stats_json: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let arch = PathBuf::from(unsafe { cstr_to_str(archive_path)? });
        let dest = PathBuf::from(unsafe { cstr_to_str(dest_dir)? });
        let pw = unsafe { opt_cstr_to_str(password)? }.map(str::to_string);
        let only = if only_json.is_null() {
            Vec::new()
        } else {
            unsafe { cstr_json_strings(only_json)? }
        };
        let opts = Options { password: pw, only, ..Options::default() };
        let cancelled = AtomicBool::new(false);
        let mut cb_fn = |pr: Progress| {
            if let Some(cb) = on_progress {
                let c_cur = CString::new(pr.current.replace('\0', "")).unwrap_or_default();
                if cb(pr.done_bytes, pr.total_bytes, c_cur.as_ptr(), user_data) {
                    cancelled.store(true, Ordering::Relaxed);
                }
            }
        };
        let (stats, final_dir) = if smart {
            rf_archive::extract_smart_with(
                &arch,
                &dest,
                &opts,
                &mut cb_fn,
                &|| cancelled.load(Ordering::Relaxed),
            )
            .map_err(|e| status_from_anyhow(&e))?
        } else {
            let st = rf_archive::extract_with(
                &arch,
                &dest,
                &opts,
                &mut cb_fn,
                &|| cancelled.load(Ordering::Relaxed),
            )
            .map_err(|e| status_from_anyhow(&e))?;
            (st, dest)
        };
        if !out_stats_json.is_null() {
            let out = ExtractStatsJson {
                files: stats.files,
                dirs: stats.dirs,
                bytes: stats.bytes,
                renamed: stats.renamed,
                skipped: stats.skipped,
                dest_dir: path_to_string(&final_dir),
            };
            unsafe { write_json_out(out_stats_json, &out)? };
        }
        Ok(())
    })
}

#[derive(Serialize)]
struct CompressStatsJson {
    path: String,
    files: u64,
    dirs: u64,
    bytes: u64,
    archive_bytes: u64,
}

/// Compresses `sources_json` (JSON array of paths) into `dest_archive`.
/// - `format`: `"zip"`, `"7z"`, `"tar.zst"`, `"tar"`, or `"tar.gz"`.
/// - `level`: compression level 0..=9 (5 is a good default).
/// - `password`: optional AES-256 password for zip/7z (`NULL` if none).
/// - `volume_size`: optional split volume size in bytes (`0` = single archive).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_archive_compress(
    sources_json: *const c_char,
    dest_archive: *const c_char,
    format: *const c_char,
    level: u32,
    password: *const c_char,
    volume_size: u64,
    on_progress: Option<RfArchiveProgressCallback>,
    user_data: *mut c_void,
    out_stats_json: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let sources = unsafe { cstr_json_paths(sources_json)? };
        let dest = PathBuf::from(unsafe { cstr_to_str(dest_archive)? });
        let fmt = parse_format(unsafe { cstr_to_str(format)? })?;
        let pw = unsafe { opt_cstr_to_str(password)? }.map(str::to_string);
        let opts = CompressOptions {
            password: pw,
            dict_size: None,
            volume_size: if volume_size == 0 { None } else { Some(volume_size) },
        };
        let cancelled = AtomicBool::new(false);
        let stats = rf_archive::compress_with(
            &sources,
            &dest,
            fmt,
            level,
            &opts,
            &mut |pr| {
                if let Some(cb) = on_progress {
                    let c_cur = CString::new(pr.current.replace('\0', "")).unwrap_or_default();
                    if cb(pr.done_bytes, pr.total_bytes, c_cur.as_ptr(), user_data) {
                        cancelled.store(true, Ordering::Relaxed);
                    }
                }
            },
            &|| cancelled.load(Ordering::Relaxed),
        )
        .map_err(|e| status_from_anyhow(&e))?;

        if !out_stats_json.is_null() {
            let out = CompressStatsJson {
                path: path_to_string(&stats.path),
                files: stats.files,
                dirs: stats.dirs,
                bytes: stats.bytes,
                archive_bytes: stats.archive_bytes,
            };
            unsafe { write_json_out(out_stats_json, &out)? };
        }
        Ok(())
    })
}

/// Deletes entries listed in `entry_paths_json` (JSON array of archive-internal paths) from an editable archive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_archive_delete_entries(
    archive_path: *const c_char,
    entry_paths_json: *const c_char,
    password: *const c_char,
) -> i32 {
    ffi_try(|| {
        let arch = PathBuf::from(unsafe { cstr_to_str(archive_path)? });
        let names = unsafe { cstr_json_strings(entry_paths_json)? };
        let pw = unsafe { opt_cstr_to_str(password)? }.map(str::to_string);
        let opts = Options { password: pw, ..Options::default() };
        rf_archive::delete(&arch, &names, &opts, &mut |_| {}, &|| false)
            .map_err(|e| status_from_anyhow(&e))?;
        Ok(())
    })
}
