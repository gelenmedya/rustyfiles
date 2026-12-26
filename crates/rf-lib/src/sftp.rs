//! Pure-Rust SFTP client operations (wrapping `rf_linux::sftp`).

use std::ffi::c_char;
use std::path::PathBuf;

use crate::{
    cstr_json_strings, cstr_to_str, ffi_try, folder::FileItemJson, path_to_string, status_from_io,
    write_json_out, write_string_out,
};

/// Returns `true` if `path` is an `sftp://` URL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_sftp_is_url(path: *const c_char) -> bool {
    let Ok(s) = (unsafe { cstr_to_str(path) }) else { return false };
    rf_linux::sftp::is_sftp(std::path::Path::new(s))
}

/// Stores an in-memory password for an SFTP target (`user@host:port`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_sftp_set_password(
    target: *const c_char,
    password: *const c_char,
) -> i32 {
    ffi_try(|| {
        let t = unsafe { cstr_to_str(target)? };
        let pw = unsafe { cstr_to_str(password)? }.to_string();
        rf_linux::sftp::set_password(t, pw);
        Ok(())
    })
}

/// Trusts a server host key fingerprint for `target` (TOFU).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_sftp_trust_host(
    target: *const c_char,
    fingerprint: *const c_char,
) -> i32 {
    ffi_try(|| {
        let t = unsafe { cstr_to_str(target)? };
        let fp = unsafe { cstr_to_str(fingerprint)? };
        rf_linux::sftp::trust(t, fp).map_err(|e| status_from_io(&e))
    })
}

/// Lists a remote SFTP directory (`sftp://user@host/path`) as a JSON array of file items.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_sftp_list_json(
    url: *const c_char,
    out_json: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let u = unsafe { cstr_to_str(url)? };
        let entries: Vec<FileItemJson> = rf_linux::sftp::list(u)
            .map_err(|e| status_from_io(&e))?
            .iter()
            .map(FileItemJson::from)
            .collect();
        unsafe { write_json_out(out_json, &entries) }
    })
}

/// Deletes a remote SFTP file or directory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_sftp_delete(url: *const c_char, is_dir: bool) -> i32 {
    ffi_try(|| {
        let u = unsafe { cstr_to_str(url)? };
        rf_linux::sftp::delete(u, is_dir).map_err(|e| status_from_io(&e))
    })
}

/// Renames a remote SFTP item to `new_name`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_sftp_rename(url: *const c_char, new_name: *const c_char) -> i32 {
    ffi_try(|| {
        let u = unsafe { cstr_to_str(url)? };
        let n = unsafe { cstr_to_str(new_name)? };
        rf_linux::sftp::rename(u, n).map_err(|e| status_from_io(&e))
    })
}

/// Moves remote SFTP items (`urls_json` JSON array) into `dest_dir_url` on the same server.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_sftp_move_into(
    urls_json: *const c_char,
    dest_dir_url: *const c_char,
) -> i32 {
    ffi_try(|| {
        let urls = unsafe { cstr_json_strings(urls_json)? };
        let dir = unsafe { cstr_to_str(dest_dir_url)? };
        rf_linux::sftp::move_into(&urls, dir).map_err(|e| status_from_io(&e))
    })
}

/// Creates a new directory `name` inside `dir_url`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_sftp_make_dir(dir_url: *const c_char, name: *const c_char) -> i32 {
    ffi_try(|| {
        let dir = unsafe { cstr_to_str(dir_url)? };
        let n = unsafe { cstr_to_str(name)? };
        rf_linux::sftp::make_dir(dir, n).map_err(|e| status_from_io(&e))
    })
}

/// Downloads a remote SFTP file or directory into `dest_dir`, writing the local path to `out_path`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_sftp_download_into(
    url: *const c_char,
    is_dir: bool,
    dest_dir: *const c_char,
    out_path: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let u = unsafe { cstr_to_str(url)? };
        let d = PathBuf::from(unsafe { cstr_to_str(dest_dir)? });
        let local = rf_linux::sftp::download_into(u, is_dir, &d).map_err(|e| status_from_io(&e))?;
        unsafe { write_string_out(out_path, path_to_string(&local)) }
    })
}

/// Uploads a local file or directory tree to remote `dir_url`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_sftp_upload(local_path: *const c_char, dir_url: *const c_char) -> i32 {
    ffi_try(|| {
        let local = PathBuf::from(unsafe { cstr_to_str(local_path)? });
        let dir = unsafe { cstr_to_str(dir_url)? };
        if local.is_dir() {
            rf_linux::sftp::upload_tree(&local, dir).map_err(|e| status_from_io(&e))
        } else {
            rf_linux::sftp::upload(&local, dir).map_err(|e| status_from_io(&e))
        }
    })
}
