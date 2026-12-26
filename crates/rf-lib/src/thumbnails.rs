//! Thumbnails returning raw 32-bit pixel buffers:
//! - [`rf_thumbnail_generate`] returns BGRA (matching Qt `QImage::Format_ARGB32` / Cairo ARGB32).
//! - [`rf_thumbnail_generate_rgba`] returns RGBA (matching GTK4 `GDK_MEMORY_R8G8B8A8` / OpenGL).

use std::ffi::c_char;
use std::path::PathBuf;

use crate::{RfStatus, cstr_to_str, ffi_try, set_last_error, write_string_out};

/// Raw 32-bit pixel buffer returned by `rf_thumbnail_generate` (BGRA) or
/// `rf_thumbnail_generate_rgba` (RGBA). Free with `rf_thumbnail_free`.
#[repr(C)]
pub struct RfThumbnail {
    pub width: u32,
    pub height: u32,
    /// Pointer to `len` bytes (`width * height * 4`).
    pub data: *mut u8,
    pub len: usize,
}

fn finish_thumbnail(width: u32, height: u32, pixels: Vec<u8>) -> RfThumbnail {
    let mut boxed = pixels.into_boxed_slice();
    let len = boxed.len();
    let ptr = boxed.as_mut_ptr();
    std::mem::forget(boxed);
    RfThumbnail { width, height, data: ptr, len }
}

/// Generates or loads from the FreeDesktop thumbnail cache a thumbnail for `path` fitted
/// within `max_side` pixels, in 32-bit BGRA byte order.
/// Returns `RF_OK` on success, `RF_ERR_NOT_FOUND` if no thumbnail can be produced.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_thumbnail_generate(
    path: *const c_char,
    max_side: u32,
    out: *mut RfThumbnail,
) -> i32 {
    ffi_try(|| {
        let p = PathBuf::from(unsafe { cstr_to_str(path)? });
        let out_ref = unsafe { out.as_mut() }.ok_or(RfStatus::NullArg)?;
        let Some(bgra) = rf_linux::thumbnails::thumbnail(&p, max_side.max(16)) else {
            set_last_error(format!("no thumbnail available for {}", p.display()));
            return Err(RfStatus::NotFound);
        };
        *out_ref = finish_thumbnail(bgra.width, bgra.height, bgra.data);
        Ok(())
    })
}

/// Generates or loads from the FreeDesktop thumbnail cache a thumbnail for `path` fitted
/// within `max_side` pixels, in 32-bit RGBA byte order (suitable for GTK4 `GdkMemoryTexture` / OpenGL).
/// Returns `RF_OK` on success, `RF_ERR_NOT_FOUND` if no thumbnail can be produced.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_thumbnail_generate_rgba(
    path: *const c_char,
    max_side: u32,
    out: *mut RfThumbnail,
) -> i32 {
    ffi_try(|| {
        let p = PathBuf::from(unsafe { cstr_to_str(path)? });
        let out_ref = unsafe { out.as_mut() }.ok_or(RfStatus::NullArg)?;
        let Some(mut bgra) = rf_linux::thumbnails::thumbnail(&p, max_side.max(16)) else {
            set_last_error(format!("no thumbnail available for {}", p.display()));
            return Err(RfStatus::NotFound);
        };
        for px in bgra.data.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        *out_ref = finish_thumbnail(bgra.width, bgra.height, bgra.data);
        Ok(())
    })
}

/// Frees the pixel buffer inside an `RfThumbnail`. Safe to call on zeroed/already-freed structs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_thumbnail_free(thumb: *mut RfThumbnail) {
    if let Some(t) = unsafe { thumb.as_mut() } {
        if !t.data.is_null() {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                let slice = std::ptr::slice_from_raw_parts_mut(t.data, t.len);
                drop(Box::from_raw(slice));
            }));
            t.data = std::ptr::null_mut();
            t.len = 0;
            t.width = 0;
            t.height = 0;
        }
    }
}

/// Returns `true` if `path` has an image extension decoded directly by RustyFiles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_thumbnail_decodable(path: *const c_char) -> bool {
    let Ok(p) = (unsafe { cstr_to_str(path) }) else { return false };
    rf_linux::thumbnails::decodable(std::path::Path::new(p))
}

/// Returns `true` if RustyFiles can produce a thumbnail for `path` (built-in image decoder,
/// embedded camera RAW preview, or installed FreeDesktop system thumbnailer).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_thumbnail_supported(path: *const c_char) -> bool {
    let Ok(s) = (unsafe { cstr_to_str(path) }) else { return false };
    let p = std::path::Path::new(s);
    rf_linux::thumbnails::decodable(p)
        || rf_linux::embedded_thumb::handles(p)
        || rf_linux::thumbnails::has_system_thumbnailer(p)
}

/// Detects MIME type from file extension (or `""` if unknown).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_thumbnail_mime(
    path: *const c_char,
    out_mime: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let p = PathBuf::from(unsafe { cstr_to_str(path)? });
        let mime = rf_linux::thumbnails::mime_of(&p).unwrap_or("");
        unsafe { write_string_out(out_mime, mime) }
    })
}
