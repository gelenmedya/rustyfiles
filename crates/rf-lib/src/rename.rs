//! Batch rename preview and swap-safe rename planning (wrapping `rf_core::rename`).

use std::ffi::c_char;

use rf_core::rename::{self, CaseKind, Mode, RenameError, RenameItem, RenameSpec};
use serde::{Deserialize, Serialize};

use crate::{RfStatus, cstr_to_str, ffi_try, set_last_error, write_json_out};

#[derive(Deserialize)]
struct RenameInputJson {
    name: String,
    #[serde(default)]
    is_dir: bool,
    #[serde(default)]
    modified_ms: i64,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum RenameModeJson {
    FindReplace {
        find: String,
        replace: String,
        #[serde(default)]
        case_insensitive: bool,
        #[serde(default)]
        regex: bool,
    },
    Pattern {
        pattern: String,
        #[serde(default = "default_one")]
        start: i64,
        #[serde(default = "default_one")]
        step: i64,
    },
    Case {
        kind: String,
    },
    PrefixSuffix {
        #[serde(default)]
        prefix: String,
        #[serde(default)]
        suffix: String,
    },
}

fn default_one() -> i64 {
    1
}

#[derive(Deserialize)]
struct RenameRequestJson {
    items: Vec<RenameInputJson>,
    mode: RenameModeJson,
    #[serde(default)]
    include_ext: bool,
    #[serde(default)]
    existing: Vec<String>,
}

#[derive(Serialize)]
struct RenameOutcomeJson {
    name: String,
    error: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct RenameStepJson {
    from: String,
    to: String,
}

/// Machine-readable error code for frontends to localize in their own UI.
fn error_code(e: &RenameError) -> String {
    match e {
        RenameError::Empty => "empty".into(),
        RenameError::InvalidChars => "invalid_chars".into(),
        RenameError::TrailingDotSpace => "trailing_dot_space".into(),
        RenameError::Reserved => "reserved".into(),
        RenameError::TooLong => "too_long".into(),
        RenameError::Duplicate => "duplicate".into(),
        RenameError::Exists => "exists".into(),
        RenameError::BadRegex(m) => format!("bad_regex:{m}"),
    }
}

/// Computes batch rename preview from a JSON request:
/// `{ items: [{name, is_dir, modified_ms}], mode: {type: "find_replace"|"pattern"|"case"|"prefix_suffix", ...}, include_ext, existing: [...] }`
/// Returns JSON array `[{name, error}]`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_rename_preview_json(
    request_json: *const c_char,
    out_json: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let raw = unsafe { cstr_to_str(request_json)? };
        let req: RenameRequestJson = serde_json::from_str(raw).map_err(|e| {
            set_last_error(format!("invalid rename request JSON: {e}"));
            RfStatus::InvalidJson
        })?;
        let items: Vec<RenameItem> = req
            .items
            .into_iter()
            .map(|i| RenameItem::new(i.name, i.is_dir, i.modified_ms))
            .collect();
        let mode = match req.mode {
            RenameModeJson::FindReplace { find, replace, case_insensitive, regex } => {
                Mode::FindReplace { find, replace, case_insensitive, regex }
            }
            RenameModeJson::Pattern { pattern, start, step } => Mode::Pattern { pattern, start, step },
            RenameModeJson::Case { kind } => Mode::Case(match kind.to_ascii_lowercase().as_str() {
                "lower" => CaseKind::Lower,
                "upper" => CaseKind::Upper,
                _ => CaseKind::Title,
            }),
            RenameModeJson::PrefixSuffix { prefix, suffix } => Mode::PrefixSuffix { prefix, suffix },
        };
        let spec = RenameSpec { mode, include_ext: req.include_ext, existing: req.existing };
        let out: Vec<RenameOutcomeJson> = rename::compute(&items, &spec)
            .into_iter()
            .zip(&items)
            .map(|(res, item)| match res {
                Ok(name) => RenameOutcomeJson { name, error: None },
                Err(e) => RenameOutcomeJson { name: item.name.clone(), error: Some(error_code(&e)) },
            })
            .collect();
        unsafe { write_json_out(out_json, &out) }
    })
}

/// Computes a swap-safe sequence of rename steps for `pairs_json` (`[{from, to}]`).
/// Cycles (e.g. `a.jpg <-> b.jpg`) are broken via temporary names.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_rename_plan_json(
    pairs_json: *const c_char,
    out_json: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let raw = unsafe { cstr_to_str(pairs_json)? };
        let pairs: Vec<RenameStepJson> = serde_json::from_str(raw).map_err(|e| {
            set_last_error(format!("invalid rename pairs JSON: {e}"));
            RfStatus::InvalidJson
        })?;
        let tuples: Vec<(String, String)> = pairs.into_iter().map(|p| (p.from, p.to)).collect();
        let pid = std::process::id();
        let steps: Vec<RenameStepJson> = rename::plan(&tuples, |i| format!(".rf-rename-{pid}-{i}.tmp"))
            .into_iter()
            .map(|s| RenameStepJson { from: s.from, to: s.to })
            .collect();
        unsafe { write_json_out(out_json, &steps) }
    })
}
