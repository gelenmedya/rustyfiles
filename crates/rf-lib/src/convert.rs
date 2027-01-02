//! File format converter (wrapping `rf-convert`: pictures, documents, tables, and text).

use std::ffi::c_char;
use std::path::PathBuf;

use rf_convert::{
    DocFormat, Picture, PictureFormat, PictureOptions, TableFormat, TableOptions, TextFormat,
    convert_document_file, convert_table_file, convert_text_file, document_targets,
    encode_picture, ext_of, picture_targets, table_targets, target_name, text_targets, write_new,
};
use serde::{Deserialize, Serialize};

use crate::{
    RfStatus, cstr_json_strings, cstr_to_str, ffi_try, opt_cstr_to_str, path_to_string,
    set_last_error, status_from_anyhow, status_from_io, write_json_out, write_string_out,
};

#[derive(Serialize)]
struct TargetJson {
    ext: &'static str,
    label: &'static str,
    category: &'static str,
}

/// Returns available conversion targets for `paths_json` (JSON array of file paths) as JSON
/// `[{ext, label, category}]`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_convert_targets_json(
    paths_json: *const c_char,
    out_json: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let paths = unsafe { cstr_json_strings(paths_json)? };
        let exts: Vec<String> = paths.iter().map(|p| ext_of(std::path::Path::new(p))).collect();
        let ext_refs: Vec<&str> = exts.iter().map(String::as_str).collect();

        let mut targets = Vec::new();
        for f in picture_targets(ext_refs.iter().copied()) {
            targets.push(TargetJson { ext: f.ext(), label: f.label(), category: "picture" });
        }
        for f in document_targets(ext_refs.iter().copied()) {
            targets.push(TargetJson { ext: f.ext(), label: f.label(), category: "document" });
        }
        for f in table_targets(ext_refs.iter().copied()) {
            targets.push(TargetJson { ext: f.ext(), label: f.label(), category: "table" });
        }
        for f in text_targets(ext_refs.iter().copied()) {
            targets.push(TargetJson { ext: f.ext(), label: f.label(), category: "text" });
        }
        unsafe { write_json_out(out_json, &targets) }
    })
}

#[derive(Deserialize)]
struct PictureOptsJson {
    #[serde(default = "default_quality")]
    quality: u8,
    #[serde(default)]
    max_side: Option<u32>,
    #[serde(default = "default_bg")]
    background: [u8; 3],
}

fn default_quality() -> u8 {
    90
}
fn default_bg() -> [u8; 3] {
    [255, 255, 255]
}

/// Converts a picture file `source_path` to `target_ext` (e.g. `"png"`, `"jpg"`, `"webp"`,
/// `"avif"`, `"jxl"`, `"bmp"`, `"tif"`, `"gif"`, `"ico"`, `"qoi"`).
/// `options_json` may be `NULL` for defaults (`{quality: 90, max_side: null, background: [255,255,255]}`).
/// Writes the created output file path to `out_path` (never overwrites existing files).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_convert_picture(
    source_path: *const c_char,
    target_ext: *const c_char,
    options_json: *const c_char,
    out_path: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let src = PathBuf::from(unsafe { cstr_to_str(source_path)? });
        let ext = unsafe { cstr_to_str(target_ext)? }.to_ascii_lowercase();
        let Some(fmt) = PictureFormat::of_ext(&ext) else {
            set_last_error(format!("unsupported target picture format: {ext}"));
            return Err(RfStatus::Other);
        };
        let mut opts = PictureOptions::default();
        if let Some(raw) = unsafe { opt_cstr_to_str(options_json)? } {
            let parsed: PictureOptsJson = serde_json::from_str(raw).map_err(|e| {
                set_last_error(format!("invalid picture options JSON: {e}"));
                RfStatus::InvalidJson
            })?;
            opts.quality = parsed.quality;
            opts.max_side = parsed.max_side;
            opts.background = parsed.background;
        }
        let img = rf_linux::thumbnails::open_oriented(&src).map_err(|e| status_from_anyhow(&e))?;
        let pic = Picture { width: img.width(), height: img.height(), rgba: img.as_raw() };
        let bytes = encode_picture(pic, fmt, &opts).map_err(|e| status_from_anyhow(&e))?;
        let dir = src.parent().unwrap_or_else(|| std::path::Path::new("."));
        let name = target_name(&src, fmt.ext());
        let written = write_new(dir, &name, &bytes).map_err(|e| status_from_io(&e))?;
        unsafe { write_string_out(out_path, path_to_string(&written)) }
    })
}

/// Converts a document file (`docx`, `odt`, `rtf`, `md`, `html`, `txt`, `pdf`, etc.) to `target_ext`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_convert_document(
    source_path: *const c_char,
    target_ext: *const c_char,
    out_path: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let src = PathBuf::from(unsafe { cstr_to_str(source_path)? });
        let ext = unsafe { cstr_to_str(target_ext)? }.to_ascii_lowercase();
        let Some(fmt) = DocFormat::source_of_ext(&ext).or_else(|| (ext == "pdf").then_some(DocFormat::Pdf)) else {
            set_last_error(format!("unsupported target document format: {ext}"));
            return Err(RfStatus::Other);
        };
        let converted = convert_document_file(&src, fmt).map_err(|e| status_from_anyhow(&e))?;
        let first = converted
            .files
            .first()
            .map(|p| path_to_string(p))
            .unwrap_or_default();
        unsafe { write_string_out(out_path, first) }
    })
}

/// Converts a spreadsheet / table file (`csv`, `tsv`, `xlsx`, `ods`, `json`, `md`, `html`) to `target_ext`.
/// Writes a JSON array of created output paths to `out_paths_json`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_convert_table(
    source_path: *const c_char,
    target_ext: *const c_char,
    out_paths_json: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let src = PathBuf::from(unsafe { cstr_to_str(source_path)? });
        let ext = unsafe { cstr_to_str(target_ext)? }.to_ascii_lowercase();
        let Some(fmt) = TableFormat::of_ext(&ext) else {
            set_last_error(format!("unsupported target table format: {ext}"));
            return Err(RfStatus::Other);
        };
        let paths: Vec<String> = convert_table_file(&src, fmt, &TableOptions::default())
            .map_err(|e| status_from_anyhow(&e))?
            .into_iter()
            .map(|p| path_to_string(&p))
            .collect();
        unsafe { write_json_out(out_paths_json, &paths) }
    })
}

/// Converts a plain/structured text file (`txt`, `md`, `html`, `json`, `yaml`, `toml`, `xml`) to `target_ext`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_convert_text(
    source_path: *const c_char,
    target_ext: *const c_char,
    out_path: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let src = PathBuf::from(unsafe { cstr_to_str(source_path)? });
        let ext = unsafe { cstr_to_str(target_ext)? }.to_ascii_lowercase();
        let Some(fmt) = TextFormat::of_ext(&ext) else {
            set_last_error(format!("unsupported target text format: {ext}"));
            return Err(RfStatus::Other);
        };
        let written = convert_text_file(&src, fmt).map_err(|e| status_from_anyhow(&e))?;
        unsafe { write_string_out(out_path, path_to_string(&written)) }
    })
}
