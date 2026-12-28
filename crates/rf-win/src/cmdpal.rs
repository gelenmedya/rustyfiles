//! Windows backend helpers for HyperSearch's Command Palette extensions:
//! Shell/Run command launcher with shared Windows `RunMRU` history, Window Walker
//! (list/focus/close open windows), Process Killer (list/terminate running processes),
//! and System Commands (power actions, Empty Recycle Bin, Dark/Light mode).
//!
//! All calls may touch the registry, disk, Win32, or shell: invoke off the UI thread.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rf_core::addrcmd;
use rf_core::cmdpal::SystemAction;
use windows_registry::{CURRENT_USER, Key};

use crate::wide::wide;

const RUN_MRU_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\RunMRU";
const MAX_MRU: usize = 26;
const EXEC_WAIT: Duration = Duration::from_secs(15);
const DECLINED: u32 = 0x8007_04C7;

/// Result of executing a Shell extension (`> `) command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellOutcome {
    Launched,
    OpenFolder(PathBuf),
    Declined,
    Pending,
    Failed(String),
}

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

fn parse_mru(mru_list: &str, values: &[(char, String)]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen_slots = [false; 26];
    let mut seen_cmds: Vec<String> = Vec::new();
    for ch in mru_list.chars() {
        let low = ch.to_ascii_lowercase();
        if !low.is_ascii_lowercase() {
            continue;
        }
        let idx = (low as u8 - b'a') as usize;
        if seen_slots[idx] {
            continue;
        }
        seen_slots[idx] = true;
        if let Some((_, raw)) = values.iter().find(|(k, _)| k.to_ascii_lowercase() == low) {
            let cleaned = raw.strip_suffix(r"\1").unwrap_or(raw).trim();
            if !cleaned.is_empty() && !seen_cmds.iter().any(|s| s.eq_ignore_ascii_case(cleaned)) {
                seen_cmds.push(cleaned.to_string());
                out.push(cleaned.to_string());
            }
        }
    }
    out
}

/// Reads Windows' `RunMRU` history in most-recent-first order.
pub fn read_run_mru() -> Vec<String> {
    match CURRENT_USER.open(RUN_MRU_KEY) {
        Ok(key) => {
            let (list, values) = read_mru_raw(&key);
            parse_mru(&list, &values)
        }
        Err(_) => Vec::new(),
    }
}

/// Records `command` at the front of Windows' `RunMRU` history.
pub fn record_run_mru(command: &str) {
    let cmd = command.trim();
    if cmd.is_empty() {
        return;
    }
    let Ok(key) = CURRENT_USER.create(RUN_MRU_KEY) else {
        return;
    };
    let (mru_list, values) = read_mru_raw(&key);
    let mut order: Vec<char> = Vec::new();
    for ch in mru_list.chars() {
        let low = ch.to_ascii_lowercase();
        if low.is_ascii_lowercase() && !order.contains(&low) {
            order.push(low);
        }
    }
    let existing = order.iter().copied().find(|&c| {
        values
            .iter()
            .find(|(k, _)| k.to_ascii_lowercase() == c)
            .is_some_and(|(_, raw)| raw.strip_suffix(r"\1").unwrap_or(raw).trim().eq_ignore_ascii_case(cmd))
    });
    let slot = if let Some(c) = existing {
        order.retain(|&x| x != c);
        c
    } else if let Some(free) = ('a'..='z').find(|c| !order.contains(c)) {
        free
    } else {
        order.pop().unwrap_or('a')
    };
    let mut new_list = String::with_capacity(order.len() + 1);
    new_list.push(slot);
    for c in order {
        new_list.push(c);
    }
    let _ = key.set_string(&slot.to_string(), &format!(r"{cmd}\1"));
    let _ = key.set_string("MRUList", &new_list);
}

fn expand_env_vars(input: &str) -> String {
    use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
    use windows::core::PCWSTR;

    if !input.contains('%') {
        return input.to_string();
    }
    let src = wide(input);
    let need = unsafe { ExpandEnvironmentStringsW(PCWSTR(src.as_ptr()), None) };
    if need == 0 {
        return input.to_string();
    }
    let mut buf = vec![0u16; need as usize];
    let wrote = unsafe { ExpandEnvironmentStringsW(PCWSTR(src.as_ptr()), Some(&mut buf)) };
    if wrote == 0 {
        return input.to_string();
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

fn expand_tilde_and_env(input: &str) -> String {
    let trimmed = input.trim();
    let tilde_expanded = if trimmed == "~" {
        std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).to_string_lossy().into_owned()).unwrap_or_else(|| trimmed.to_string())
    } else if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix(r"~\")) {
        std::env::var_os("USERPROFILE")
            .map(|h| PathBuf::from(h).join(rest.replace('/', r"\")).to_string_lossy().into_owned())
            .unwrap_or_else(|| trimmed.to_string())
    } else {
        trimmed.to_string()
    };
    expand_env_vars(&tilde_expanded)
}

fn is_shell_or_protocol_uri(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return false;
    }
    if t.starts_with("::") || addrcmd::looks_like_url(t) {
        return true;
    }
    let first = t.split_whitespace().next().unwrap_or("");
    let Some((scheme, rest)) = first.split_once(':') else {
        return false;
    };
    if scheme.len() < 2
        || !scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return false;
    }
    let lower = scheme.to_ascii_lowercase();
    matches!(lower.as_str(), "shell" | "mailto" | "tel" | "calculator")
        || lower.starts_with("ms-")
        || rest.starts_with("//")
}

fn shell_execute_sta(verb: Option<String>, file: String, params: Option<String>, dir: Option<String>) -> ShellOutcome {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::PCWSTR;

    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new().name("rf-cmdpal-exec".into()).spawn(move || {
        let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }.is_ok();
        let verb_w = verb.as_deref().map(wide);
        let file_w = wide(&file);
        let params_w = params.as_deref().filter(|s| !s.is_empty()).map(wide);
        let dir_w = dir.as_deref().filter(|s| !s.is_empty()).map(wide);

        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_FLAG_NO_UI,
            lpVerb: verb_w.as_ref().map_or(PCWSTR::null(), |w| PCWSTR(w.as_ptr())),
            lpFile: PCWSTR(file_w.as_ptr()),
            lpParameters: params_w.as_ref().map_or(PCWSTR::null(), |w| PCWSTR(w.as_ptr())),
            lpDirectory: dir_w.as_ref().map_or(PCWSTR::null(), |w| PCWSTR(w.as_ptr())),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };

        let outcome = match unsafe { ShellExecuteExW(&mut info) } {
            Ok(()) => ShellOutcome::Launched,
            Err(e) if e.code().0 as u32 == DECLINED => ShellOutcome::Declined,
            Err(e) => ShellOutcome::Failed(e.message()),
        };
        if com_ok {
            unsafe { CoUninitialize() };
        }
        let _ = tx.send(outcome);
    });
    if let Err(e) = spawned {
        return ShellOutcome::Failed(e.to_string());
    }
    rx.recv_timeout(EXEC_WAIT).unwrap_or(ShellOutcome::Pending)
}

/// Executes a command, path, or URI from HyperSearch's Shell extension (`> `).
pub fn execute_shell_command(raw: &str, as_admin: bool) -> ShellOutcome {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return ShellOutcome::Failed("Empty command".into());
    }
    let home = std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).to_string_lossy().into_owned());
    let verb = as_admin.then(|| "runas".to_string());

    if is_shell_or_protocol_uri(trimmed) {
        let target = if addrcmd::looks_like_url(trimmed) && !trimmed.contains("://") && !trimmed.starts_with("www.") {
            format!("https://{trimmed}")
        } else if trimmed.starts_with("www.") {
            format!("https://{trimmed}")
        } else {
            trimmed.to_string()
        };
        return shell_execute_sta(verb, target, None, home);
    }

    let expanded = expand_tilde_and_env(trimmed);
    let unquoted = expanded.trim().trim_matches('"');
    let whole_path = Path::new(unquoted);
    if !as_admin && whole_path.is_dir() {
        return ShellOutcome::OpenFolder(whole_path.to_path_buf());
    }
    if whole_path.exists() {
        let dir = whole_path.parent().filter(|p| !p.as_os_str().is_empty()).map(|p| p.to_string_lossy().into_owned()).or(home);
        return shell_execute_sta(verb, unquoted.to_string(), None, dir);
    }

    let candidates = addrcmd::split_command(&expanded);
    let chosen = candidates
        .iter()
        .find(|c| Path::new(c.program.trim()).exists())
        .or_else(|| candidates.first());
    let Some(cl) = chosen else {
        return ShellOutcome::Failed("Empty command".into());
    };
    let prog = cl.program.trim();
    if prog.is_empty() {
        return ShellOutcome::Failed("Empty command".into());
    }
    let prog_path = Path::new(prog);
    if !as_admin && cl.args.is_empty() && prog_path.is_dir() {
        return ShellOutcome::OpenFolder(prog_path.to_path_buf());
    }
    let dir = prog_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty() && p.is_dir())
        .map(|p| p.to_string_lossy().into_owned())
        .or(home);
    let params = (!cl.args.is_empty()).then(|| cl.args.clone());
    shell_execute_sta(verb, prog.to_string(), params, dir)
}

/// Opens a directory via Windows' default shell verb when rustyfiles is not the default file manager.
pub fn open_folder_via_shell(dir: &Path) -> ShellOutcome {
    shell_execute_sta(None, dir.to_string_lossy().into_owned(), None, None)
}

/// One open desktop window shown by the Window Walker extension (`< `).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenWindow {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    pub app: String,
    pub exe: Option<PathBuf>,
    pub minimized: bool,
}

/// Lists switchable desktop windows (excluding `exclude_hwnd` and untitled windows), in MRU order.
pub fn list_open_windows(exclude_hwnd: isize) -> Vec<OpenWindow> {
    let listing = crate::switcher::list(crate::switcher::ComRoute::OwnThread, crate::switcher::Options::default());
    listing
        .items
        .into_iter()
        .filter(|w| w.hwnd != exclude_hwnd && !w.title.trim().is_empty())
        .map(|w| {
            let app = w
                .exe
                .as_deref()
                .and_then(|p| p.file_stem())
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            OpenWindow {
                hwnd: w.hwnd,
                pid: w.pid,
                title: w.title,
                app,
                exe: w.exe,
                minimized: w.minimized,
            }
        })
        .collect()
}

/// Brings an open window to the front (restoring it if minimized).
pub fn focus_window(hwnd: isize) -> crate::switcher::activate::Outcome {
    crate::switcher::activate::activate(&mut crate::switcher::activate::Win32Ops, hwnd)
}

/// Gracefully asks `hwnd` to close via `WM_CLOSE` without blocking the caller.
pub fn close_window(hwnd: isize) -> bool {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
    if hwnd == 0 || !crate::window::exists(hwnd) {
        return false;
    }
    unsafe { PostMessageW(Some(HWND(hwnd as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0)) }.is_ok()
}

/// One running process shown by the Kill Process extension (`kill `).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningProcess {
    pub pid: u32,
    pub name: String,
    pub exe: Option<PathBuf>,
    pub memory_mb: u32,
}

/// Lists running user-space processes sorted by memory usage descending (excluding System PIDs 0/4
/// and our own process ID).
pub fn list_processes() -> Vec<RunningProcess> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows::core::PWSTR;

    let self_pid = std::process::id();
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return Vec::new();
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut out = Vec::new();
    if unsafe { Process32FirstW(snap, &mut entry) }.is_ok() {
        loop {
            let pid = entry.th32ProcessID;
            if pid > 4 && pid != self_pid {
                let end = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                let mut exe = None;
                let mut memory_mb = 0u32;
                if let Ok(h) = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
                    let mut buf = [0u16; 512];
                    let mut len = buf.len() as u32;
                    if unsafe { QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.is_ok() && len > 0 {
                        exe = Some(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])));
                    }
                    let mut pmc = PROCESS_MEMORY_COUNTERS {
                        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
                        ..Default::default()
                    };
                    if unsafe { K32GetProcessMemoryInfo(h, &mut pmc, pmc.cb) }.as_bool() {
                        memory_mb = (pmc.WorkingSetSize / (1024 * 1024)) as u32;
                    }
                    unsafe {
                        let _ = CloseHandle(h);
                    }
                }
                if !name.is_empty() {
                    out.push(RunningProcess { pid, name, exe, memory_mb });
                }
            }
            if unsafe { Process32NextW(snap, &mut entry) }.is_err() {
                break;
            }
        }
    }
    unsafe {
        let _ = CloseHandle(snap);
    }
    out.sort_by(|a, b| b.memory_mb.cmp(&a.memory_mb).then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase())));
    out
}

/// Terminates process `pid` via `TerminateProcess`. Returns a friendly error if access is denied.
pub fn kill_process(pid: u32) -> Result<(), String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    if pid <= 4 {
        return Err("cannot terminate system process".into());
    }
    let handle = unsafe { OpenProcess(PROCESS_TERMINATE, false, pid) }.map_err(|e| e.message())?;
    let res = unsafe { TerminateProcess(handle, 1) }.map_err(|e| e.message());
    unsafe {
        let _ = CloseHandle(handle);
    }
    res
}

/// Whether Hibernate is offered on this machine (delegates to `dock::power`).
pub fn hibernate_offered() -> bool {
    crate::dock::power::hibernate_offered()
}

/// Whether Windows apps currently use dark mode.
pub fn is_dark_mode() -> bool {
    crate::sysstatus::toggles::is_dark()
}

/// Executes a system command from HyperSearch (`sys `). `RunDialog` and `TaskManager` are handled
/// by `rf-app` directly.
pub fn execute_system_action(action: SystemAction) -> Result<(), String> {
    use crate::dock::power::{Action as PowerAction, perform};
    match action {
        SystemAction::Lock => perform(PowerAction::Lock).map_err(|e| e.to_string()),
        SystemAction::Sleep => perform(PowerAction::Sleep).map_err(|e| e.to_string()),
        SystemAction::Hibernate => perform(PowerAction::Hibernate).map_err(|e| e.to_string()),
        SystemAction::SignOut => perform(PowerAction::SignOut).map_err(|e| e.to_string()),
        SystemAction::Restart => perform(PowerAction::Restart).map_err(|e| e.to_string()),
        SystemAction::Shutdown => perform(PowerAction::Shutdown).map_err(|e| e.to_string()),
        SystemAction::EmptyRecycleBin => {
            crate::shell::ensure_com();
            crate::recycle::empty(true).map_err(|e| e.to_string())
        }
        SystemAction::ToggleDarkMode => {
            let dark = crate::sysstatus::toggles::is_dark();
            crate::sysstatus::toggles::set_dark(!dark);
            Ok(())
        }
        SystemAction::WindowsSettings => match execute_shell_command("ms-settings:", false) {
            ShellOutcome::Failed(msg) => Err(msg),
            _ => Ok(()),
        },
        SystemAction::RunDialog | SystemAction::TaskManager => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_running_processes_excluding_self_and_system_pids() {
        let procs = list_processes();
        assert!(!procs.is_empty(), "at least one user process should be visible");
        let me = std::process::id();
        assert!(procs.iter().all(|p| p.pid > 4 && p.pid != me));
    }

    #[test]
    fn refuses_to_kill_system_pids() {
        assert!(kill_process(0).is_err());
        assert!(kill_process(4).is_err());
    }
}
