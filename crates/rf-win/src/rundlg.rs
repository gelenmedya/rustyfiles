//! Windows backend for the custom Run dialog (Win+R):
//!
//! * reads and updates Windows Explorer's `RunMRU` history (`HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\RunMRU`)
//!   so history stays shared with Windows' own Run dialog;
//! * discovers installed PATH / System32 / `.msc` / `.cpl` / `App Paths` commands and completes filesystem paths
//!   (including `%VAR%\...` and `~\...` prefixes);
//! * opens a modal Browse file picker on its own STA thread;
//! * launches commands, files, folders, URIs, and `shell:` targets via `ShellExecuteExW` with optional `"runas"` elevation.
//!
//! Every function here may touch the registry, disk, or shell: call off the UI thread.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rf_core::addrcmd;
use rf_core::rundlg::{self, MAX_MRU};
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};

use crate::wide::wide;

/// Registry path of Windows' own Run dialog history.
const RUN_MRU_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\RunMRU";

/// How long [`execute`] waits for `ShellExecuteExW` before returning [`RunOutcome::Pending`].
const EXEC_WAIT: Duration = Duration::from_secs(15);

/// `ERROR_CANCELLED` as an HRESULT (user declined the UAC elevation prompt).
const DECLINED: u32 = 0x8007_04C7;

/// How long the discovered PATH/System32/App Paths command cache stays fresh.
const CMD_CACHE_TTL: Duration = Duration::from_secs(300);

/// Result of launching a typed Run dialog command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunOutcome {
    /// Target started successfully.
    Launched,
    /// Target resolved to a local directory without elevation; caller may open it in rustyfiles or the shell.
    OpenFolder(PathBuf),
    /// User cancelled the UAC elevation prompt (not an error).
    Declined,
    /// Shell did not return within [`EXEC_WAIT`] (e.g. waiting on a UAC prompt).
    Pending,
    /// Windows could not open or start the target.
    Failed(String),
}

// ---------------------------------------------------------------- RunMRU registry I/O

fn read_mru_raw(key: &Key) -> (String, Vec<(char, String)>) {
    let mru_list = key.get_string("MRUList").unwrap_or_default();
    let mut values = Vec::with_capacity(MAX_MRU);
    let mut name_buf = [0u8; 1];
    for ch in 'a'..='z' {
        name_buf[0] = ch as u8;
        let name = std::str::from_utf8(&name_buf).unwrap_or("");
        if let Ok(val) = key.get_string(name) {
            values.push((ch, val));
        }
    }
    (mru_list, values)
}

fn read_mru_from(key: &Key) -> Vec<String> {
    let (mru_list, values) = read_mru_raw(key);
    rundlg::parse_mru(&mru_list, &values)
}

fn record_mru_in(key: &Key, command: &str) -> Vec<String> {
    let (mru_list, mut values) = read_mru_raw(key);
    if let Some(update) = rundlg::record_mru(&mru_list, &values, command) {
        let slot_name = update.slot.to_string();
        if let Err(e) = key.set_string(&slot_name, &update.value) {
            log::warn!("rundlg: could not write RunMRU slot {slot_name}: {e}");
        }
        if let Err(e) = key.set_string("MRUList", &update.mru_list) {
            log::warn!("rundlg: could not write RunMRU MRUList: {e}");
        }
        if let Some(existing) = values.iter_mut().find(|(c, _)| *c == update.slot) {
            existing.1 = update.value;
        } else {
            values.push((update.slot, update.value));
        }
        return rundlg::parse_mru(&update.mru_list, &values);
    }
    rundlg::parse_mru(&mru_list, &values)
}

fn remove_mru_in(key: &Key, command: &str) -> Vec<String> {
    let (mru_list, mut values) = read_mru_raw(key);
    if let Some(removal) = rundlg::remove_mru(&mru_list, &values, command) {
        for slot in &removal.removed_slots {
            let _ = key.remove_value(&slot.to_string());
        }
        if let Err(e) = key.set_string("MRUList", &removal.mru_list) {
            log::warn!("rundlg: could not update RunMRU MRUList: {e}");
        }
        values.retain(|(c, _)| !removal.removed_slots.contains(c));
        return rundlg::parse_mru(&removal.mru_list, &values);
    }
    rundlg::parse_mru(&mru_list, &values)
}

/// Reads Windows' `RunMRU` history in most-recent-first order.
pub fn read_mru() -> Vec<String> {
    match CURRENT_USER.open(RUN_MRU_KEY) {
        Ok(key) => read_mru_from(&key),
        Err(_) => Vec::new(),
    }
}

/// Records `command` at the front of Windows' `RunMRU` history and returns the updated list.
pub fn record_mru(command: &str) -> Vec<String> {
    match CURRENT_USER.create(RUN_MRU_KEY) {
        Ok(key) => record_mru_in(&key, command),
        Err(e) => {
            log::warn!("rundlg: could not open RunMRU for writing: {e}");
            read_mru()
        }
    }
}

/// Removes `command` from Windows' `RunMRU` history and returns the updated list.
pub fn remove_mru(command: &str) -> Vec<String> {
    match CURRENT_USER.options().read().write().open(RUN_MRU_KEY) {
        Ok(key) => remove_mru_in(&key, command),
        Err(_) => read_mru(),
    }
}

// ---------------------------------------------------------------- Autocomplete sources

/// Discovered commands on `PATH`, `System32`, `%SystemRoot%`, `WindowsApps`, and `App Paths`,
/// cached for [`CMD_CACHE_TTL`].
pub fn installed_commands() -> Arc<Vec<String>> {
    static CACHE: Mutex<Option<(Instant, Arc<Vec<String>>)>> = Mutex::new(None);
    if let Some((at, list)) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && at.elapsed() < CMD_CACHE_TTL
    {
        return list.clone();
    }
    let list = Arc::new(scan_installed_commands());
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), list.clone()));
    list
}

fn scan_installed_commands() -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    let mut add = |name: String| {
        if name.is_empty() {
            return;
        }
        let low = name.to_ascii_lowercase();
        if seen.insert(low) {
            out.push(name);
        }
    };

    let dirs = crate::runcmd::search_dirs();
    for (idx, dir) in dirs.iter().enumerate() {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        // System32 & %SystemRoot% are the first two entries from `runcmd::search_dirs()`.
        let is_system_dir = idx < 2;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let low = name.to_ascii_lowercase();
            if let Some(stem) = low.strip_suffix(".exe") {
                if !stem.is_empty() {
                    add(name[..name.len() - 4].to_string());
                }
            } else if is_system_dir && (low.ends_with(".msc") || low.ends_with(".cpl")) {
                add(name.to_string());
            } else if low.ends_with(".cmd") || low.ends_with(".bat") || low.ends_with(".com") {
                add(name.to_string());
            }
        }
    }

    // Registered App Paths (e.g., `winword.exe`, `excel.exe`, `chrome.exe`, `firefox.exe`)
    for root in [CURRENT_USER, LOCAL_MACHINE] {
        let Ok(app_paths) = root.open(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths") else { continue };
        let Ok(keys) = app_paths.keys() else { continue };
        for sub in keys {
            if let Some(stem) = sub.to_ascii_lowercase().strip_suffix(".exe") {
                if !stem.is_empty() {
                    add(sub[..sub.len() - 4].to_string());
                }
            } else {
                add(sub);
            }
        }
    }

    // Bare system folder names commonly typed in Run (`temp`, `prefetch`).
    if let Some(root) = std::env::var_os("SystemRoot").map(PathBuf::from) {
        for folder in ["temp", "prefetch"] {
            if root.join(folder).is_dir() {
                add(folder.to_string());
            }
        }
    }

    out.sort_by(|a, b| a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()));
    out
}

/// User profile directory (`%USERPROFILE%`), used as default working directory and `~` expansion.
fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(PathBuf::from).filter(|p| !p.as_os_str().is_empty())
}

/// Completes both folders and files for `input` (supporting `C:\...`, `\\server\...`, `%VAR%\...`,
/// and `~\...`), returning `(display_path, is_dir)` pairs sorted folders-first naturally.
pub fn complete_paths(input: &str, limit: usize) -> Vec<(String, bool)> {
    if limit == 0 || !rundlg::looks_like_completable_path(input) {
        return Vec::new();
    }
    let raw = input.trim();
    let quoted = raw.starts_with('"');
    let unquoted = raw.trim_matches('"');

    // Remember any user-typed symbolic prefix (`%VAR%` or `~`) so suggestions keep it readable.
    let home = user_home_dir().map(|p| p.to_string_lossy().into_owned());
    let (display_prefix, expanded): (Option<(String, String)>, String) = if let Some(ref h) = home
        && let Some(exp) = addrcmd::expand_home(unquoted, h)
    {
        (Some(("~".to_string(), h.trim_end_matches(['\\', '/']).to_string())), exp)
    } else if unquoted.starts_with('%')
        && let Some(end) = unquoted[1..].find('%')
    {
        let token = &unquoted[..end + 2];
        let var_name = &unquoted[1..end + 1];
        if let Ok(val) = std::env::var(var_name)
            && !val.is_empty()
        {
            let rest = &unquoted[end + 2..];
            let exp = format!("{}{rest}", val.trim_end_matches(['\\', '/']));
            (Some((token.to_string(), val.trim_end_matches(['\\', '/']).to_string())), exp)
        } else {
            return Vec::new();
        }
    } else {
        (None, addrcmd::expand_vars(unquoted, &|n| std::env::var(n).ok()))
    };

    // Bare drive like `C:` -> `C:\`
    let normalized = if expanded.len() == 2 && expanded.ends_with(':') {
        format!("{expanded}\\")
    } else {
        expanded
    };

    let Some(cut) = normalized.rfind(['\\', '/']) else {
        // `%temp%` with no trailing slash yet: suggest `%temp%\` if it resolves to a directory.
        if let Some((sym, _)) = display_prefix
            && Path::new(&normalized).is_dir()
        {
            let shown = format!("{sym}\\");
            return vec![(if quoted { rundlg::quote_if_needed(&shown) } else { shown }, true)];
        }
        return Vec::new();
    };
    let (dir_str, leaf_prefix) = normalized.split_at(cut + 1);
    let dir = PathBuf::from(dir_str);
    if !dir.is_absolute() && !dir_str.starts_with(r"\\") {
        return Vec::new();
    }

    let prefix_low = leaf_prefix.to_lowercase();
    let mut hits: Vec<(String, PathBuf, bool)> = Vec::new();
    let seen = std::cell::Cell::new(0usize);
    let _ = crate::list_dir(&dir, 256, &|| seen.get() >= limit * 6, &mut |batch| {
        for e in batch {
            if e.name.to_lowercase().starts_with(&prefix_low) {
                hits.push((e.name.to_string(), dir.join(&*e.name), e.is_dir()));
                seen.set(seen.get() + 1);
            }
        }
    });

    hits.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| rf_core::sort::natural_cmp(&a.0, &b.0)));
    hits.truncate(limit);

    hits.into_iter()
        .map(|(_, full, is_dir)| {
            let mut text = full.to_string_lossy().into_owned();
            if let Some((ref sym, ref real)) = display_prefix
                && text.len() >= real.len()
                && text[..real.len()].eq_ignore_ascii_case(real)
            {
                text = format!("{sym}{}", &text[real.len()..]);
            }
            if is_dir && !text.ends_with('\\') {
                text.push('\\');
            }
            if quoted || text.contains(char::is_whitespace) {
                text = rundlg::quote_if_needed(&text);
            }
            (text, is_dir)
        })
        .collect()
}

// ---------------------------------------------------------------- Browse file picker

/// Shows the modal file picker for the Run dialog's "Browse..." button on its own STA thread.
/// Returns `None` if cancelled.
pub fn browse_file(owner_hwnd: isize, title: &str, programs_label: &str, all_files_label: &str) -> Option<PathBuf> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};

    let title = title.to_string();
    let programs_label = programs_label.to_string();
    let all_files_label = all_files_label.to_string();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new().name("rf-rundlg-browse".into()).spawn(move || {
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let filters = [
            (programs_label.as_str(), "*.exe;*.pif;*.com;*.bat;*.cmd;*.msc;*.cpl"),
            (all_files_label.as_str(), "*.*"),
        ];
        let picked = crate::dialogs::pick(HWND(owner_hwnd as *mut _), &title, crate::dialogs::Pick::File { filters: &filters });
        if com.is_ok() {
            unsafe { CoUninitialize() };
        }
        let _ = tx.send(picked);
    });
    if spawned.is_err() {
        return None;
    }
    rx.recv().ok().flatten()
}

// ---------------------------------------------------------------- Execution

/// Opens a folder through Windows' shell (`ShellExecuteExW`), used when rustyfiles is not the
/// default file manager and Explorer is running.
pub fn open_folder_via_shell(dir: &Path) -> RunOutcome {
    run_shell_exec(dir.to_string_lossy().into_owned(), String::new(), dir.parent().map(Path::to_path_buf), false)
}

/// Resolves and launches `raw` the way Windows' Run dialog does, with optional `"runas"` elevation.
/// Call off the UI thread.
pub fn execute(raw: &str, as_admin: bool) -> RunOutcome {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return RunOutcome::Failed(String::new());
    }
    let work_dir = user_home_dir().unwrap_or_else(|| PathBuf::from(r"C:\"));
    let home_str = work_dir.to_string_lossy().into_owned();

    // Expand `~` (if leading) and `%VAR%` across the target.
    let unquoted_whole = trimmed.trim_matches('"');
    let expanded_whole = expand_path_or_text(unquoted_whole, &home_str);

    // 1. URIs and shell namespace locations (`https://...`, `shell:startup`, `ms-settings:...`, `::{...}`)
    if rundlg::is_shell_or_protocol_uri(&expanded_whole) {
        return run_shell_exec(expanded_whole, String::new(), None, as_admin);
    }

    // 2. Existing directory (absolute, relative to %USERPROFILE%, or bare folder in %SystemRoot% like `temp`/`prefetch`)
    if let Some(dir) = resolve_existing_dir(&expanded_whole, &work_dir) {
        if !as_admin {
            return RunOutcome::OpenFolder(dir);
        }
        return run_shell_exec(dir.to_string_lossy().into_owned(), String::new(), Some(work_dir), true);
    }

    // 3. Exact existing file (quoted or unquoted, including paths with spaces)
    if let Some(file) = resolve_existing_file(&expanded_whole, &work_dir) {
        let cwd = file.parent().map(Path::to_path_buf).unwrap_or(work_dir);
        return run_shell_exec(file.to_string_lossy().into_owned(), String::new(), Some(cwd), as_admin);
    }

    // 4. Command line (program + optional arguments)
    let readings = addrcmd::split_command(trimmed);
    if readings.is_empty() {
        return RunOutcome::Failed(String::new());
    }
    let expanded_readings: Vec<addrcmd::CommandLine> = readings
        .iter()
        .map(|r| addrcmd::CommandLine {
            program: expand_path_or_text(r.program.trim(), &home_str),
            args: r.args.clone(),
        })
        .collect();

    // Try `runcmd::find` (System32, %SystemRoot%, PATH, WindowsApps, App Paths)
    if let Some(found) = crate::runcmd::find(&expanded_readings, &work_dir) {
        return run_shell_exec(found.exe.to_string_lossy().into_owned(), found.args, Some(work_dir), as_admin);
    }

    // Try `.msc` / `.cpl` in System32 / %SystemRoot%
    if let Some(first) = expanded_readings.first() {
        let low = first.program.to_ascii_lowercase();
        if (low.ends_with(".msc") || low.ends_with(".cpl")) && !addrcmd::has_dir_part(&first.program) {
            if let Some(hit) = crate::runcmd::search_dirs()
                .into_iter()
                .take(2)
                .map(|d| d.join(&first.program))
                .find(|p| crate::runcmd::is_program_file(p))
            {
                return run_shell_exec(hit.to_string_lossy().into_owned(), first.args.clone(), Some(work_dir), as_admin);
            }
        }
        // Final fallback: let ShellExecuteExW handle App Paths aliases, associations, protocols, etc.
        return run_shell_exec(first.program.clone(), first.args.clone(), Some(work_dir), as_admin);
    }

    RunOutcome::Failed(String::new())
}

fn expand_path_or_text(s: &str, home: &str) -> String {
    let with_home = addrcmd::expand_home(s, home).unwrap_or_else(|| s.to_string());
    addrcmd::expand_vars(&with_home, &|n| std::env::var(n).ok())
}

fn resolve_existing_dir(text: &str, work_dir: &Path) -> Option<PathBuf> {
    if text.is_empty() {
        return None;
    }
    // Drive root like `C:`
    let normalized = if text.len() == 2 && text.as_bytes()[0].is_ascii_alphabetic() && text.ends_with(':') {
        format!("{text}\\")
    } else {
        text.to_string()
    };
    let p = PathBuf::from(&normalized);
    if (addrcmd::is_absolute(&normalized) || normalized.starts_with(r"\\")) && p.is_dir() {
        return Some(p);
    }
    if normalized == "." || normalized == ".." {
        let rel = addrcmd::normalize_lexical(&work_dir.join(&normalized));
        if rel.is_dir() {
            return Some(rel);
        }
    }
    // Relative path under %USERPROFILE%
    let under_home = work_dir.join(&normalized);
    if under_home.is_dir() {
        return Some(under_home);
    }
    // Bare folder in %SystemRoot% (`temp` -> C:\Windows\Temp, `prefetch` -> C:\Windows\Prefetch)
    if !addrcmd::has_dir_part(&normalized) && !normalized.contains(char::is_whitespace) {
        if let Some(root) = std::env::var_os("SystemRoot").map(PathBuf::from) {
            let under_win = root.join(&normalized);
            if under_win.is_dir() {
                return Some(under_win);
            }
        }
    }
    None
}

fn resolve_existing_file(text: &str, work_dir: &Path) -> Option<PathBuf> {
    if text.is_empty() {
        return None;
    }
    let p = PathBuf::from(text);
    if (addrcmd::is_absolute(text) || text.starts_with(r"\\")) && crate::runcmd::is_program_file(&p) {
        return Some(p);
    }
    if addrcmd::has_dir_part(text) {
        let rel = work_dir.join(text);
        if crate::runcmd::is_program_file(&rel) {
            return Some(rel);
        }
    }
    None
}

type ExecError = (u32, String);

fn run_shell_exec(file: String, args: String, cwd: Option<PathBuf>, as_admin: bool) -> RunOutcome {
    crate::look::win::allow_any_foreground();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new().name("rf-rundlg-exec".into()).spawn(move || {
        let _ = tx.send(exec_now(&file, &args, cwd.as_deref(), as_admin));
    });
    if let Err(e) = spawned {
        return RunOutcome::Failed(e.to_string());
    }
    match rx.recv_timeout(EXEC_WAIT) {
        Ok(Ok(())) => RunOutcome::Launched,
        Ok(Err((DECLINED, _))) => RunOutcome::Declined,
        Ok(Err((_, msg))) => RunOutcome::Failed(msg),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => RunOutcome::Pending,
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => RunOutcome::Failed("launch thread ended unexpectedly".into()),
    }
}

fn exec_now(file: &str, args: &str, cwd: Option<&Path>, as_admin: bool) -> Result<(), ExecError> {
    use windows::Win32::UI::Shell::{SEE_MASK_DOENVSUBST, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{PCWSTR, w};

    crate::shell::ensure_com();
    let file_w = wide(file);
    let args_w = wide(args);
    let cwd_w = cwd.map(wide);
    let (mon_mask, monitor) = crate::shell::launch_monitor();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: mon_mask | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI | SEE_MASK_DOENVSUBST,
        lpVerb: if as_admin { w!("runas") } else { PCWSTR::null() },
        lpFile: PCWSTR(file_w.as_ptr()),
        lpParameters: if args.is_empty() { PCWSTR::null() } else { PCWSTR(args_w.as_ptr()) },
        lpDirectory: cwd_w.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        Anonymous: monitor,
        ..Default::default()
    };
    // SAFETY: all wide buffers live until ShellExecuteExW returns (SEE_MASK_NOASYNC).
    unsafe { ShellExecuteExW(&mut info) }.map_err(|e| (e.code().0 as u32, e.message()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolated_registry_key_roundtrips_run_mru_format() {
        let subkey = format!(r"Software\rustyfiles-test-runmru-{}", std::process::id());
        let _ = CURRENT_USER.remove_tree(&subkey);
        let key = CURRENT_USER.create(&subkey).unwrap();
        assert_eq!(record_mru_in(&key, "notepad"), vec!["notepad"]);
        assert_eq!(record_mru_in(&key, "regedit"), vec!["regedit", "notepad"]);
        assert_eq!(key.get_string("a").unwrap(), r"notepad\1");
        assert_eq!(key.get_string("b").unwrap(), r"regedit\1");
        assert_eq!(key.get_string("MRUList").unwrap(), "ba");
        // Re-running an existing command moves its slot to the front without duplicating.
        assert_eq!(record_mru_in(&key, "NOTEPAD"), vec!["NOTEPAD", "regedit"]);
        assert_eq!(key.get_string("MRUList").unwrap(), "ab");
        // Removing an entry clears its slot and updates MRUList.
        assert_eq!(remove_mru_in(&key, "regedit"), vec!["NOTEPAD"]);
        assert_eq!(key.get_string("MRUList").unwrap(), "a");
        assert!(key.get_string("b").is_err());
        let _ = CURRENT_USER.remove_tree(&subkey);
    }

    #[test]
    fn completes_real_windows_paths_and_env_prefixes() {
        let hits = complete_paths(r"C:\Windows\Sys", 10);
        assert!(hits.iter().any(|(p, is_dir)| *is_dir && p.to_ascii_lowercase().contains("system32")), "{hits:?}");
        let env_hits = complete_paths(r"%SystemRoot%\Sys", 10);
        assert!(env_hits.iter().any(|(p, is_dir)| *is_dir && p.to_ascii_lowercase().starts_with(r"%systemroot%\sys")), "{env_hits:?}");
    }

    #[test]
    fn resolves_windows_system_folders_and_bare_commands() {
        let home = user_home_dir().unwrap_or_else(|| PathBuf::from(r"C:\"));
        assert!(resolve_existing_dir("temp", &home).is_some());
        let cmds = installed_commands();
        assert!(cmds.iter().any(|c| c.eq_ignore_ascii_case("cmd")));
        assert!(cmds.iter().any(|c| c.eq_ignore_ascii_case("services.msc")));
    }
}
