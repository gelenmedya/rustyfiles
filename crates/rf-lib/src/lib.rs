//! `librf`: C11/C++17 ABI shared and static library exposing RustyFiles' core and Linux
//! platform engine for native frontends (KDE/Qt6, GNOME/GTK4, CLI/TUI, or any C FFI consumer).
//!
//! Compiled as an empty stub on non-Linux targets so workspace builds on Windows and macOS
//! pull zero Linux-only dependencies (same pattern as `rf-linux`).
//!
//! # ABI conventions
//! - All exported functions use `extern "C"` and catch Rust panics before crossing FFI.
//! - Fallible functions return `RfStatus` (`0` = OK, negative = error) and record a UTF-8
//!   diagnostic message in thread-local storage retrievable with [`rf_last_error`].
//! - Any `char*` returned by an `rf_*` function (except `const char*` from [`rf_version`]
//!   and [`rf_last_error`]) must be freed with [`rf_string_free`].
//! - Any pixel buffer returned via [`RfThumbnail`] must be freed with [`rf_thumbnail_free`].

#![cfg(target_os = "linux")]

use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

pub mod archive;
pub mod convert;
pub mod diskusage;
pub mod ferry;
pub mod fileops;
pub mod folder;
pub mod places;
pub mod rename;
pub mod search;
pub mod sftp;
pub mod thumbnails;

/// Status codes returned by fallible C ABI functions.
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RfStatus {
    Ok = 0,
    NullArg = -1,
    InvalidUtf8 = -2,
    NotFound = -3,
    PermissionDenied = -4,
    AlreadyExists = -5,
    PasswordRequired = -6,
    PasswordWrong = -7,
    Cancelled = -8,
    InvalidJson = -9,
    Panic = -98,
    Other = -99,
}

thread_local! {
    static LAST_ERROR: RefCell<CString> = RefCell::new(CString::new("").unwrap());
}

static VERSION_CSTR: std::sync::OnceLock<CString> = std::sync::OnceLock::new();

pub(crate) fn clear_last_error() {
    LAST_ERROR.with(|slot| {
        *slot.borrow_mut() = CString::new("").unwrap();
    });
}

pub(crate) fn set_last_error(msg: impl AsRef<str>) {
    let clean = msg.as_ref().replace('\0', " ");
    LAST_ERROR.with(|slot| {
        *slot.borrow_mut() = CString::new(clean).unwrap_or_else(|_| CString::new("error").unwrap());
    });
}

pub(crate) fn status_from_io(e: &std::io::Error) -> RfStatus {
    set_last_error(e.to_string());
    match e.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => RfStatus::NotFound,
        std::io::ErrorKind::PermissionDenied => RfStatus::PermissionDenied,
        std::io::ErrorKind::AlreadyExists => RfStatus::AlreadyExists,
        _ => RfStatus::Other,
    }
}

pub(crate) fn status_from_anyhow(e: &anyhow::Error) -> RfStatus {
    set_last_error(format!("{e:#}"));
    if let Some(pe) = e.downcast_ref::<rf_archive::PasswordError>() {
        return match pe {
            rf_archive::PasswordError::Required => RfStatus::PasswordRequired,
            rf_archive::PasswordError::Wrong => RfStatus::PasswordWrong,
        };
    }
    if e.downcast_ref::<rf_archive::Cancelled>().is_some()
        || e.downcast_ref::<rf_linux::hash::Cancelled>().is_some()
    {
        return RfStatus::Cancelled;
    }
    if let Some(ioe) = e.downcast_ref::<std::io::Error>() {
        return match ioe.kind() {
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => RfStatus::NotFound,
            std::io::ErrorKind::PermissionDenied => RfStatus::PermissionDenied,
            std::io::ErrorKind::AlreadyExists => RfStatus::AlreadyExists,
            _ => RfStatus::Other,
        };
    }
    RfStatus::Other
}

/// Runs a fallible FFI body inside `catch_unwind`, mapping panics to `RfStatus::Panic`.
pub(crate) fn ffi_try(f: impl FnOnce() -> Result<(), RfStatus>) -> i32 {
    clear_last_error();
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => RfStatus::Ok as i32,
        Ok(Err(code)) => code as i32,
        Err(payload) => {
            let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = payload.downcast_ref::<String>() {
                s.clone()
            } else {
                "rust panic".to_string()
            };
            set_last_error(format!("panic: {msg}"));
            RfStatus::Panic as i32
        }
    }
}

/// Runs an FFI body that returns a nullable pointer (e.g. opaque handle or `char*`).
pub(crate) fn ffi_ptr<T>(f: impl FnOnce() -> Result<*mut T, RfStatus>) -> *mut T {
    clear_last_error();
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(ptr)) => ptr,
        Ok(Err(_)) => std::ptr::null_mut(),
        Err(payload) => {
            let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = payload.downcast_ref::<String>() {
                s.clone()
            } else {
                "rust panic".to_string()
            };
            set_last_error(format!("panic: {msg}"));
            std::ptr::null_mut()
        }
    }
}

/// Borrows a required non-null UTF-8 C string.
pub(crate) unsafe fn cstr_to_str<'a>(ptr: *const c_char) -> Result<&'a str, RfStatus> {
    if ptr.is_null() {
        set_last_error("null string argument");
        return Err(RfStatus::NullArg);
    }
    unsafe { CStr::from_ptr(ptr) }.to_str().map_err(|_| {
        set_last_error("invalid UTF-8 string argument");
        RfStatus::InvalidUtf8
    })
}

/// Borrows an optional UTF-8 C string (`NULL` -> `Ok(None)`).
pub(crate) unsafe fn opt_cstr_to_str<'a>(ptr: *const c_char) -> Result<Option<&'a str>, RfStatus> {
    if ptr.is_null() {
        return Ok(None);
    }
    unsafe { cstr_to_str(ptr) }.map(Some)
}

/// Parses a JSON array of strings (e.g. file paths) into `Vec<String>`.
pub(crate) unsafe fn cstr_json_strings(ptr: *const c_char) -> Result<Vec<String>, RfStatus> {
    let s = unsafe { cstr_to_str(ptr)? };
    serde_json::from_str(s).map_err(|e| {
        set_last_error(format!("invalid JSON string array: {e}"));
        RfStatus::InvalidJson
    })
}

/// Parses a JSON array of file paths into `Vec<PathBuf>`.
pub(crate) unsafe fn cstr_json_paths(ptr: *const c_char) -> Result<Vec<PathBuf>, RfStatus> {
    unsafe { cstr_json_strings(ptr) }.map(|v| v.into_iter().map(PathBuf::from).collect())
}

/// Allocates a NUL-terminated UTF-8 C string owned by the caller (free with `rf_string_free`).
pub(crate) fn into_cstring(s: impl Into<String>) -> *mut c_char {
    let clean = s.into().replace('\0', "");
    CString::new(clean)
        .unwrap_or_else(|_| CString::new("").unwrap())
        .into_raw()
}

/// Serializes `value` to a newly allocated JSON C string (free with `rf_string_free`).
pub(crate) fn into_json_cstring<T: serde::Serialize>(value: &T) -> Result<*mut c_char, RfStatus> {
    let json = serde_json::to_string(value).map_err(|e| {
        set_last_error(format!("JSON serialization failed: {e}"));
        RfStatus::Other
    })?;
    Ok(into_cstring(json))
}

/// Writes `value` into a `char**` out-parameter as JSON.
pub(crate) unsafe fn write_json_out<T: serde::Serialize>(
    out: *mut *mut c_char,
    value: &T,
) -> Result<(), RfStatus> {
    if out.is_null() {
        set_last_error("null output pointer");
        return Err(RfStatus::NullArg);
    }
    let ptr = into_json_cstring(value)?;
    unsafe { *out = ptr };
    Ok(())
}

/// Writes a string into a `char**` out-parameter.
pub(crate) unsafe fn write_string_out(
    out: *mut *mut c_char,
    value: impl Into<String>,
) -> Result<(), RfStatus> {
    if out.is_null() {
        set_last_error("null output pointer");
        return Err(RfStatus::NullArg);
    }
    unsafe { *out = into_cstring(value) };
    Ok(())
}

pub(crate) fn path_to_string(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// C ABI version number (`MAJOR * 10000 + MINOR * 100 + PATCH`).
pub const RF_ABI_VERSION: u32 = 100; // 0.1.0

/// Returns the numeric C ABI version (`MAJOR * 10000 + MINOR * 100 + PATCH`).
#[unsafe(no_mangle)]
pub extern "C" fn rf_abi_version() -> u32 {
    RF_ABI_VERSION
}

/// Returns the RustyFiles library version string (static; do NOT free).
#[unsafe(no_mangle)]
pub extern "C" fn rf_version() -> *const c_char {
    VERSION_CSTR
        .get_or_init(|| CString::new(env!("CARGO_PKG_VERSION")).unwrap())
        .as_ptr()
}

/// Returns the last error message on the current thread (valid until the next `rf_*` call
/// on the same thread; do NOT free). Returns `""` when no error occurred.
#[unsafe(no_mangle)]
pub extern "C" fn rf_last_error() -> *const c_char {
    LAST_ERROR.with(|slot| slot.borrow().as_ptr())
}

/// Frees a `char*` string returned by any `rf_*` function. Safe to call with `NULL`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_string_free(ptr: *mut c_char) {
    if !ptr.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
            drop(CString::from_raw(ptr));
        }));
    }
}

/// Helper wrapper to pass raw C user_data pointers across threads when the C/Qt caller
/// guarantees thread-safety (e.g. `QObject*` with `QMetaObject::invokeMethod`).
#[derive(Clone, Copy)]
pub(crate) struct SendPtr(pub *mut c_void);
unsafe impl Send for SendPtr {}
unsafe impl Sync for SendPtr {}
