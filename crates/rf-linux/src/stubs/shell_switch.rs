    use std::path::{Path, PathBuf};

    const WINLOGON: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Winlogon";

    pub const GUARD_FILE: &str = "rustyfiles-shellguard.exe";

    pub fn shell_app_runtime_path_in(system_root: Option<&std::ffi::OsStr>) -> PathBuf {
        let root = system_root.filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        root.join("System32").join("ShellAppRuntime.exe")
    }

    pub fn has_shell_app_runtime() -> bool { false }

    pub fn guard_next_to(_exe: &Path) -> Option<PathBuf> { None }

    pub fn value_for(guard: &Path) -> String {
        format!("\"{}\"", guard.display())
    }

    pub fn names_guard(value: &str, guard: &Path) -> bool {
        let v = value.trim().trim_matches('"');
        v.eq_ignore_ascii_case(&guard.display().to_string())
    }

    pub fn current() -> Option<String> { None }

    pub fn is_on(guard: &Path) -> bool {
        current().is_some_and(|v| names_guard(&v, guard))
    }

    pub fn set(_guard: &Path, _on: bool) -> windows::core::Result<()> { Ok(()) }

    pub fn is_ours(value: &str) -> bool {
        value.to_ascii_lowercase().contains(&GUARD_FILE.to_ascii_lowercase())
    }

    pub fn explorer_is_shell() -> bool { false }

    pub const GUARD_EVENT: &str = "Local\\rustyfiles-shellguard-escape";

    pub fn guard_running() -> bool { false }

    pub fn start_guard(_guard: &Path) -> std::io::Result<()> { Ok(()) }

    pub fn undo_for_uninstall() -> bool { false }
