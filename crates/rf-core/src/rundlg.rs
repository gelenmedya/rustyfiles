//! Pure rules for the custom Run dialog (Win+R): Windows `RunMRU` registry list parsing and updating,
//! command/URI classification, autocomplete ranking, inline suffix computation, and dialog placement.
//!
//! Nothing here touches the registry, disk, or Win32 APIs; the Windows side (`rf_win::rundlg`) reads
//! and writes the registry and launches targets off the UI thread.

use crate::addrcmd;

/// Suffix Windows Explorer appends to every value under `Explorer\RunMRU`.
pub const MRU_SUFFIX: &str = "\\1";

/// Maximum number of slots in Windows' `RunMRU` (`'a'..='z'`).
pub const MAX_MRU: usize = 26;

/// Result of recording a command into `RunMRU`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MruUpdate {
    /// New `MRUList` string, most-recent-first.
    pub mru_list: String,
    /// Slot letter to write (`'a'..='z'`).
    pub slot: char,
    /// Value to store under `slot` (with trailing `\1`).
    pub value: String,
}

/// Result of removing a command from `RunMRU`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MruRemove {
    /// Updated `MRUList` string.
    pub mru_list: String,
    /// Slot letters whose registry values should be deleted.
    pub removed_slots: Vec<char>,
}

/// Strips Windows' trailing `\1` marker from a `RunMRU` registry value.
pub fn strip_mru_suffix(raw: &str) -> &str {
    raw.strip_suffix(MRU_SUFFIX).unwrap_or(raw).trim()
}

/// Parses `RunMRU` entries in most-recent-first order from `MRUList` and `(letter, value)` pairs.
/// Duplicate commands (case-insensitive) and empty or missing entries are omitted.
pub fn parse_mru(mru_list: &str, values: &[(char, String)]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen_slots = [false; MAX_MRU];
    for ch in mru_list.chars() {
        let lower = ch.to_ascii_lowercase();
        if !lower.is_ascii_lowercase() {
            continue;
        }
        let idx = (lower as u8 - b'a') as usize;
        if seen_slots[idx] {
            continue;
        }
        seen_slots[idx] = true;
        let Some((_, raw)) = values.iter().find(|(k, _)| k.to_ascii_lowercase() == lower) else {
            continue;
        };
        let cmd = strip_mru_suffix(raw);
        if cmd.is_empty() || out.iter().any(|existing: &String| existing.eq_ignore_ascii_case(cmd)) {
            continue;
        }
        out.push(cmd.to_string());
    }
    out
}

/// Computes the `RunMRU` update when `command` is launched, preserving compatibility with Windows'
/// own `RunFileDlg` (`'a'..='z'` slots, `\1` suffix, most-recent-first `MRUList`).
pub fn record_mru(mru_list: &str, values: &[(char, String)], command: &str) -> Option<MruUpdate> {
    let cmd = command.trim();
    if cmd.is_empty() {
        return None;
    }
    // Keep only unique valid lowercase letters from the current MRUList.
    let mut order: Vec<char> = Vec::with_capacity(MAX_MRU);
    for ch in mru_list.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() && !order.contains(&lower) {
            order.push(lower);
        }
    }
    // Reuse an existing slot if this command (case-insensitive) is already recorded.
    let existing = order
        .iter()
        .copied()
        .find(|&slot| {
            values
                .iter()
                .find(|(k, _)| k.to_ascii_lowercase() == slot)
                .is_some_and(|(_, v)| strip_mru_suffix(v).eq_ignore_ascii_case(cmd))
        })
        .or_else(|| {
            values.iter().find_map(|(k, v)| {
                let lower = k.to_ascii_lowercase();
                (lower.is_ascii_lowercase() && strip_mru_suffix(v).eq_ignore_ascii_case(cmd)).then_some(lower)
            })
        });

    let slot = if let Some(slot) = existing {
        order.retain(|&c| c != slot);
        slot
    } else if let Some(free) = ('a'..='z').find(|c| !order.contains(c)) {
        free
    } else {
        order.pop().unwrap_or('a')
    };
    order.insert(0, slot);
    order.truncate(MAX_MRU);
    Some(MruUpdate {
        mru_list: order.into_iter().collect(),
        slot,
        value: format!("{cmd}{MRU_SUFFIX}"),
    })
}

/// Computes the `RunMRU` removal of `command` (case-insensitive). Returns `None` if not found.
pub fn remove_mru(mru_list: &str, values: &[(char, String)], command: &str) -> Option<MruRemove> {
    let cmd = command.trim();
    if cmd.is_empty() {
        return None;
    }
    let mut removed_slots = Vec::new();
    for (k, v) in values {
        let lower = k.to_ascii_lowercase();
        if lower.is_ascii_lowercase() && strip_mru_suffix(v).eq_ignore_ascii_case(cmd) && !removed_slots.contains(&lower) {
            removed_slots.push(lower);
        }
    }
    if removed_slots.is_empty() {
        return None;
    }
    let mut new_list = String::new();
    for ch in mru_list.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() && !removed_slots.contains(&lower) && !new_list.contains(lower) {
            new_list.push(lower);
        }
    }
    Some(MruRemove { mru_list: new_list, removed_slots })
}

/// Kind of autocomplete suggestion shown in the Run dialog dropdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestionKind {
    History,
    Path { is_dir: bool },
    Command,
    ShellUri,
}

/// One row in the Run dialog's dropdown list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub text: String,
    pub kind: SuggestionKind,
}

/// Well-known `shell:` folders and `ms-settings:` URIs offered for autocomplete when the user
/// begins typing a shell or settings URI.
pub const KNOWN_SHELL_URIS: &[&str] = &[
    "shell:startup",
    "shell:common startup",
    "shell:appsfolder",
    "shell:appdata",
    "shell:local appdata",
    "shell:desktop",
    "shell:downloads",
    "shell:documents",
    "shell:recent",
    "shell:sendto",
    "shell:recyclebinfolder",
    "shell:controlpanelfolder",
    "shell:programfiles",
    "shell:programs",
    "shell:profile",
    "ms-settings:",
    "ms-settings:about",
    "ms-settings:appsfeatures",
    "ms-settings:bluetooth",
    "ms-settings:defaultapps",
    "ms-settings:display",
    "ms-settings:network",
    "ms-settings:personalization",
    "ms-settings:powersleep",
    "ms-settings:privacy",
    "ms-settings:sound",
    "ms-settings:startupapps",
    "ms-settings:storagesense",
    "ms-settings:windowsupdate",
];

/// Ranks suggestions for `query` from `RunMRU` history, filesystem paths, shell/settings URIs,
/// and discovered PATH/system commands, deduplicated case-insensitively.
pub fn rank_suggestions(
    query: &str,
    mru: &[String],
    paths: &[(String, bool)],
    commands: &[String],
    limit: usize,
) -> Vec<Suggestion> {
    if limit == 0 {
        return Vec::new();
    }
    let q = query.trim();
    let mut out: Vec<Suggestion> = Vec::with_capacity(limit.min(32));
    let mut push = |text: String, kind: SuggestionKind| {
        if out.len() >= limit {
            return;
        }
        if !out.iter().any(|s| s.text.eq_ignore_ascii_case(&text)) {
            out.push(Suggestion { text, kind });
        }
    };

    if q.is_empty() {
        for item in mru {
            push(item.clone(), SuggestionKind::History);
        }
        return out;
    }

    let q_low = q.to_lowercase();
    let q_unquoted = q_low.trim_start_matches('"');

    // 1. RunMRU prefix matches (most recent first)
    for item in mru {
        let low = item.to_lowercase();
        if low.starts_with(&q_low) || low.trim_start_matches('"').starts_with(q_unquoted) {
            push(item.clone(), SuggestionKind::History);
        }
    }

    // 2. Filesystem path completions (folders and files)
    for (path, is_dir) in paths {
        push(path.clone(), SuggestionKind::Path { is_dir: *is_dir });
    }

    // 3. Well-known shell: / ms-settings: URIs when typing those prefixes
    if q_low.starts_with("shell:") || q_low.starts_with("ms-settings") {
        for &uri in KNOWN_SHELL_URIS {
            if uri.starts_with(&q_low) {
                push(uri.to_string(), SuggestionKind::ShellUri);
            }
        }
    }

    // 4. Installed command prefix matches (single token only, no path separators)
    if !q.contains(['\\', '/', '"', ' ']) {
        let mut cmd_matches: Vec<&String> = commands
            .iter()
            .filter(|c| c.to_lowercase().starts_with(&q_low))
            .collect();
        cmd_matches.sort_by(|a, b| {
            let a_exact = a.eq_ignore_ascii_case(q) || a.strip_suffix(".exe").is_some_and(|s| s.eq_ignore_ascii_case(q));
            let b_exact = b.eq_ignore_ascii_case(q) || b.strip_suffix(".exe").is_some_and(|s| s.eq_ignore_ascii_case(q));
            b_exact
                .cmp(&a_exact)
                .then_with(|| a.len().cmp(&b.len()))
                .then_with(|| a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()))
        });
        for cmd in cmd_matches {
            push(cmd.clone(), SuggestionKind::Command);
        }
    }

    // 5. RunMRU substring matches
    for item in mru {
        if item.to_lowercase().contains(&q_low) {
            push(item.clone(), SuggestionKind::History);
        }
    }

    // 6. Command substring matches (only for 2+ chars without spaces/separators)
    if q.chars().count() >= 2 && !q.contains(['\\', '/', '"', ' ']) {
        let mut sub: Vec<&String> = commands
            .iter()
            .filter(|c| {
                let l = c.to_lowercase();
                !l.starts_with(&q_low) && l.contains(&q_low)
            })
            .collect();
        sub.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase())));
        for cmd in sub {
            push(cmd.clone(), SuggestionKind::Command);
        }
    }

    out
}

/// Returns the ghost inline autocomplete suffix when the best suggestion starts with `query`
/// (case-insensitive) and extends past it.
pub fn inline_completion(query: &str, suggestions: &[Suggestion]) -> Option<String> {
    if query.is_empty() {
        return None;
    }
    let q_chars: Vec<char> = query.chars().collect();
    for s in suggestions {
        let s_chars: Vec<char> = s.text.chars().collect();
        if s_chars.len() <= q_chars.len() {
            continue;
        }
        let matches = q_chars
            .iter()
            .zip(s_chars.iter())
            .all(|(a, b)| a.to_lowercase().eq(b.to_lowercase()));
        if matches {
            let suffix: String = s_chars[q_chars.len()..].iter().collect();
            if !suffix.is_empty() {
                return Some(suffix);
            }
        }
    }
    None
}

/// Quotes `path` if it contains whitespace and is not already wrapped in double quotes.
pub fn quote_if_needed(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.contains(char::is_whitespace) && !(trimmed.starts_with('"') && trimmed.ends_with('"')) {
        format!("\"{trimmed}\"")
    } else {
        trimmed.to_string()
    }
}

/// True for URIs and Windows shell namespace targets (`https://...`, `mailto:...`, `ms-settings:...`,
/// `shell:...`, `::{GUID}`, `shell:::{GUID}`), never for drive letters like `C:` or `C:\...`.
pub fn is_shell_or_protocol_uri(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return false;
    }
    if t.starts_with("::") {
        return true;
    }
    if addrcmd::looks_like_url(t) {
        return true;
    }
    let first = t.split_whitespace().next().unwrap_or("");
    let Some((scheme, rest)) = first.split_once(':') else {
        return false;
    };
    // Drive letters are 1 char (`C:`); protocol/shell schemes are 2+ ASCII chars starting with a letter
    // and never immediately followed by a path separator as a relative drive path.
    if scheme.len() < 2
        || !scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return false;
    }
    // `shell:startup`, `ms-settings:`, `mailto:user@host`, etc.
    let lower = scheme.to_ascii_lowercase();
    matches!(lower.as_str(), "shell" | "mailto" | "tel" | "calculator")
        || lower.starts_with("ms-")
        || (!rest.is_empty() && rest.starts_with("//"))
}

/// True when `query` looks like a filesystem path that can be completed (`C:\...`, `C:`, `\\...`,
/// `%VAR%\...`, `~\...`).
pub fn looks_like_completable_path(query: &str) -> bool {
    let t = query.trim().trim_start_matches('"');
    if t.is_empty() {
        return false;
    }
    let b = t.as_bytes();
    (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
        || t.starts_with(r"\\")
        || t.starts_with("//")
        || t.starts_with("~/")
        || t.starts_with("~\\")
        || (t.starts_with('%') && t[1..].contains('%'))
}

/// Minimum, maximum, default, and step percentages for the Run dialog scale setting.
pub const MIN_SIZE_PERCENT: u8 = 70;
pub const MAX_SIZE_PERCENT: u8 = 150;
pub const DEFAULT_SIZE_PERCENT: u8 = 100;
pub const STEP_SIZE_PERCENT: u8 = 5;

/// Number of slider positions covering `MIN_SIZE_PERCENT..=MAX_SIZE_PERCENT` in `STEP_SIZE_PERCENT` increments.
pub const SIZE_SLIDER_MAX: u8 = (MAX_SIZE_PERCENT - MIN_SIZE_PERCENT) / STEP_SIZE_PERCENT;

/// Clamps a stored Run dialog size percentage into `70..=150` (treating `0` as the default `100`).
pub fn clamp_size_percent(pct: u8) -> u8 {
    if pct == 0 {
        DEFAULT_SIZE_PERCENT
    } else {
        pct.clamp(MIN_SIZE_PERCENT, MAX_SIZE_PERCENT)
    }
}

/// Proportional scale factor (`0.70..=1.50`) for the Run dialog.
pub fn size_scale(pct: u8) -> f32 {
    f32::from(clamp_size_percent(pct)) / 100.0
}

/// Converts a stored percentage into a slider step `0..=SIZE_SLIDER_MAX`.
pub fn size_to_position(pct: u8) -> u8 {
    let clamped = clamp_size_percent(pct);
    ((clamped - MIN_SIZE_PERCENT) + STEP_SIZE_PERCENT / 2) / STEP_SIZE_PERCENT
}

/// Converts a slider step `0..=SIZE_SLIDER_MAX` into a percentage `70..=150`.
pub fn size_from_position(pos: u8) -> u8 {
    (MIN_SIZE_PERCENT + pos.min(SIZE_SLIDER_MAX) * STEP_SIZE_PERCENT).clamp(MIN_SIZE_PERCENT, MAX_SIZE_PERCENT)
}

/// Bottom-left (or bottom-right on RTL layouts) origin for the Run dialog inside a monitor's logical
/// work area `[x, y, width, height]`, matching Windows' Run dialog above the taskbar/dock.
pub fn dialog_position(work: [f32; 4], width: f32, height: f32, margin: f32, rtl: bool) -> (f32, f32) {
    let min_x = work[0];
    let min_y = work[1];
    let max_x = (work[0] + work[2] - width).max(min_x);
    let max_y = (work[1] + work[3] - height).max(min_y);
    let raw_x = if rtl { work[0] + work[2] - width - margin } else { work[0] + margin };
    let raw_y = work[1] + work[3] - height - margin;
    (raw_x.clamp(min_x, max_x), raw_y.clamp(min_y, max_y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_windows_run_mru_in_order_and_strips_suffix() {
        let values = vec![
            ('a', r"%USERPROFILE%\.ollama\1".into()),
            ('b', r"msinfo32\1".into()),
            ('c', r"regedit\1".into()),
            ('d', r"REGEDIT\1".into()),
            ('e', r"\1".into()),
        ];
        assert_eq!(parse_mru("cbeadz", &values), vec!["regedit", "msinfo32", r"%USERPROFILE%\.ollama"]);
    }

    #[test]
    fn records_new_existing_and_evicted_mru_slots() {
        let values = vec![('a', r"cmd\1".into()), ('b', r"notepad\1".into())];
        // New command allocates first free letter 'c'
        let u = record_mru("ba", &values, "wt").unwrap();
        assert_eq!(u, MruUpdate { mru_list: "cba".into(), slot: 'c', value: r"wt\1".into() });
        // Existing command (different case) reuses its slot and moves to front
        let u2 = record_mru("ba", &values, "CMD").unwrap();
        assert_eq!(u2, MruUpdate { mru_list: "ab".into(), slot: 'a', value: r"CMD\1".into() });
        // Full 26-letter MRU evicts the oldest (last) letter
        let full_list: String = ('a'..='z').collect();
        let full_vals: Vec<(char, String)> = ('a'..='z').map(|c| (c, format!("cmd_{c}\\1"))).collect();
        let u3 = record_mru(&full_list, &full_vals, "dxdiag").unwrap();
        assert_eq!(u3.slot, 'z');
        assert_eq!(u3.mru_list.len(), 26);
        assert!(u3.mru_list.starts_with('z'));
        assert!(!u3.mru_list[1..].contains('z'));
        assert_eq!(record_mru("ba", &values, "   "), None);
    }

    #[test]
    fn removes_mru_entry_case_insensitively() {
        let values = vec![('a', r"cmd\1".into()), ('b', r"regedit\1".into())];
        let r = remove_mru("ba", &values, "REGEDIT").unwrap();
        assert_eq!(r, MruRemove { mru_list: "a".into(), removed_slots: vec!['b'] });
        assert_eq!(remove_mru("ba", &values, "missing"), None);
    }

    #[test]
    fn ranks_history_before_paths_and_commands_without_duplicates() {
        let mru = vec!["regedit".into(), "cmd /k echo hi".into()];
        let cmds = vec!["reg.exe".into(), "regedit.exe".into(), "regedit".into(), "regsvr32.exe".into()];
        let ranked = rank_suggestions("reg", &mru, &[], &cmds, 10);
        assert_eq!(ranked[0], Suggestion { text: "regedit".into(), kind: SuggestionKind::History });
        assert!(ranked.iter().filter(|s| s.text.eq_ignore_ascii_case("regedit")).count() == 1);
        assert!(ranked.iter().any(|s| s.text == "reg.exe" && s.kind == SuggestionKind::Command));
        assert_eq!(inline_completion("REG", &ranked), Some("edit".into()));
    }

    #[test]
    fn empty_query_shows_history_and_shell_uris_complete() {
        let mru = vec!["notepad".into(), "calc".into()];
        assert_eq!(rank_suggestions("", &mru, &[], &["cmd".into()], 8).len(), 2);
        let shell = rank_suggestions("shell:st", &[], &[], &[], 8);
        assert_eq!(shell[0], Suggestion { text: "shell:startup".into(), kind: SuggestionKind::ShellUri });
    }

    #[test]
    fn classifies_uris_without_confusing_drive_letters() {
        for yes in ["https://example.com", "http://localhost:8080", "mailto:a@b.com", "shell:startup", "shell:::{2559a1f3-21d7-11d4-bdaf-00c04f60b9f0}", "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}", "ms-settings:display", "ms-settings:"] {
            assert!(is_shell_or_protocol_uri(yes), "{yes}");
        }
        for no in ["", "C:", r"C:\Windows", "cmd", "notepad foo.txt", r"\\server\share"] {
            assert!(!is_shell_or_protocol_uri(no), "{no}");
        }
    }

    #[test]
    fn quotes_paths_with_spaces_only() {
        assert_eq!(quote_if_needed(r"C:\Tools\app.exe"), r"C:\Tools\app.exe");
        assert_eq!(quote_if_needed(r"C:\Program Files\App\app.exe"), r#""C:\Program Files\App\app.exe""#);
        assert_eq!(quote_if_needed(r#""C:\Program Files\App\app.exe""#), r#""C:\Program Files\App\app.exe""#);
    }

    #[test]
    fn places_dialog_at_bottom_corner_clamped_to_work_area() {
        let (x, y) = dialog_position([0.0, 0.0, 1920.0, 1040.0], 440.0, 210.0, 16.0, false);
        assert_eq!((x, y), (16.0, 1040.0 - 210.0 - 16.0));
        let (rx, ry) = dialog_position([0.0, 0.0, 1920.0, 1040.0], 440.0, 210.0, 16.0, true);
        assert_eq!((rx, ry), (1920.0 - 440.0 - 16.0, 1040.0 - 210.0 - 16.0));
        // Secondary monitor with negative origin
        let (sx, sy) = dialog_position([-1920.0, 0.0, 1920.0, 1040.0], 440.0, 210.0, 16.0, false);
        assert_eq!((sx, sy), (-1904.0, 814.0));
    }

    #[test]
    fn size_percent_clamps_scales_and_roundtrips_slider_positions() {
        assert_eq!(clamp_size_percent(0), 100);
        assert_eq!(clamp_size_percent(40), 70);
        assert_eq!(clamp_size_percent(200), 150);
        assert!((size_scale(100) - 1.0).abs() < 1e-6);
        assert!((size_scale(75) - 0.75).abs() < 1e-6);
        assert!((size_scale(130) - 1.30).abs() < 1e-6);
        for pos in 0..=SIZE_SLIDER_MAX {
            let pct = size_from_position(pos);
            assert_eq!(size_to_position(pct), pos);
        }
    }
}
