//! `rfcopy`, the short name of `rustyfiles copy` (see `copy_cli`) in the user's terminal: Settings › Copy and move adds it to the
//! shell's own start file and removes it again. On Windows that is PowerShell's profile (Windows PowerShell's, and PowerShell 7's when
//! its folder is there); elsewhere the start file of the user's shell (bash, zsh, fish, csh or tcsh).
//!
//! Only the lines between our two marks are ever written or removed; the rest of the file stays as it is, byte for byte, in whatever
//! encoding it has. Blocking: call from a worker thread.

use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::t;

const BEGIN: &str = "# >>> rustyfiles rfcopy >>>";
const END: &str = "# <<< rustyfiles rfcopy <<<";

/// The shells whose start files are written, by how a command is defined in them.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(test), allow(dead_code))]
enum Kind {
    PowerShell,
    /// bash and zsh.
    Sh,
    Fish,
    /// csh and tcsh.
    Csh,
}

/// Whether `rfcopy` is in a start file now.
pub fn added() -> bool {
    all_files().iter().any(|f| std::fs::read(f).is_ok_and(|b| span(&decode(&b).1).is_some()))
}

/// Adds `rfcopy` to the start file of the user's shell, or removes it from every start file it is in.
pub fn set(on: bool) -> anyhow::Result<()> {
    if !on {
        for file in all_files() {
            let Ok(bytes) = std::fs::read(&file) else { continue };
            let (how, text) = decode(&bytes);
            if let Some(rest) = without(&text) {
                std::fs::write(&file, encode(how, &rest)).with_context(|| file.display().to_string())?;
            }
        }
        return Ok(());
    }
    let exe = rf_win::package::launch_path(&std::env::current_exe()?);
    let exe = exe.to_str().context("the path of rustyfiles cannot be written in a script")?;
    for (file, kind) in files_to_write()? {
        let bytes = match std::fs::read(&file) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e).with_context(|| file.display().to_string()),
        };
        let (how, text) = decode(&bytes);
        let new = with(&text, &line(kind, exe, std::env::var("LOCALAPPDATA").ok().as_deref()), how);
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).with_context(|| dir.display().to_string())?;
        }
        // (written in place, not swapped in: a start file is often a link into a dotfiles folder)
        std::fs::write(&file, encode(how, &new)).with_context(|| file.display().to_string())?;
    }
    Ok(())
}

#[cfg(windows)]
fn all_files() -> Vec<PathBuf> {
    let Some(documents) = rf_win::known::KnownFolder::Documents.path() else { return Vec::new() };
    ["WindowsPowerShell", "PowerShell"].iter().map(|d| documents.join(d).join("Microsoft.PowerShell_profile.ps1")).collect()
}

#[cfg(windows)]
fn files_to_write() -> anyhow::Result<Vec<(PathBuf, Kind)>> {
    use std::os::windows::process::CommandExt;
    // Where scripts may not run, PowerShell greets every start with an error about its profile: it is not given one then, and the
    // policy is the user's to change.
    let policy = std::process::Command::new("powershell.exe")
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", "Get-ExecutionPolicy"])
        // (a rustyfiles started from a PowerShell with a policy of its own would answer with that one)
        .env_remove("PSExecutionPolicyPreference")
        .stdin(std::process::Stdio::null())
        .creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0)
        .output()
        .context("powershell.exe")?;
    let old_runs = !matches!(String::from_utf8_lossy(&policy.stdout).trim(), "Restricted" | "AllSigned" | "");
    // (PowerShell 7 runs local scripts unless told otherwise; its folder is there once it has been used with a profile or a module)
    let files: Vec<_> = all_files()
        .into_iter()
        .enumerate()
        .filter(|(i, f)| if *i == 0 { old_runs } else { f.parent().is_some_and(Path::is_dir) })
        .map(|(_, f)| (f, Kind::PowerShell))
        .collect();
    anyhow::ensure!(!files.is_empty(), "{}", t!("Bu bilgisayarda PowerShell betik çalıştırmıyor (yürütme ilkesi), bu yüzden rfcopy eklenmedi."));
    Ok(files)
}

#[cfg(not(windows))]
fn start_files() -> Vec<(&'static str, PathBuf, Kind)> {
    let Some(home) = rf_win::known::KnownFolder::Profile.path() else { return Vec::new() };
    let dir = |var: &str, or: PathBuf| std::env::var_os(var).map(PathBuf::from).filter(|d| d.is_absolute()).unwrap_or(or);
    // (tcsh reads ~/.cshrc only when there is no ~/.tcshrc)
    let tcsh = Some(home.join(".tcshrc")).filter(|f| f.exists()).unwrap_or_else(|| home.join(".cshrc"));
    vec![
        ("bash", home.join(".bashrc"), Kind::Sh),
        ("zsh", dir("ZDOTDIR", home.clone()).join(".zshrc"), Kind::Sh),
        ("fish", dir("XDG_CONFIG_HOME", home.join(".config")).join("fish").join("config.fish"), Kind::Fish),
        ("csh", home.join(".cshrc"), Kind::Csh),
        ("tcsh", tcsh, Kind::Csh),
    ]
}

#[cfg(not(windows))]
fn all_files() -> Vec<PathBuf> {
    start_files().into_iter().map(|(_, f, _)| f).collect()
}

#[cfg(not(windows))]
fn files_to_write() -> anyhow::Result<Vec<(PathBuf, Kind)>> {
    let shell = std::env::var("SHELL").unwrap_or_default();
    let name = Path::new(&shell).file_name().unwrap_or_default().to_string_lossy().into_owned();
    let found = start_files().into_iter().find(|(n, _, _)| *n == name).map(|(_, f, k)| (f, k));
    Ok(vec![found.with_context(|| t!("Bu kabuk için rfcopy eklenemiyor: {shell}").replace("{shell}", &shell))?])
}

/// The line that defines `rfcopy` in a shell of this kind.
fn line(kind: Kind, exe: &str, local_app_data: Option<&str>) -> String {
    match kind {
        // (`Out-Host`: PowerShell does not wait for a windowed program unless its output goes somewhere)
        Kind::PowerShell => {
            let under = local_app_data.filter(|l| !l.is_empty()).and_then(|l| exe.strip_prefix(l)).filter(|r| r.starts_with('\\'));
            let path = match under {
                Some(rest) => format!("$env:LOCALAPPDATA{}", powershell_text(rest)),
                None => powershell_text(exe),
            };
            format!("function rfcopy {{ & \"{path}\" copy @args | Out-Host }}")
        }
        Kind::Sh => format!("rfcopy() {{ '{}' copy \"$@\"; }}", exe.replace('\'', r"'\''")),
        Kind::Fish => format!("function rfcopy; '{}' copy $argv; end", exe.replace('\\', r"\\").replace('\'', r"\'")),
        // (an alias in csh puts the words after it at its end by itself)
        Kind::Csh => format!("alias rfcopy '\"{}\" copy'", exe.replace('\'', r"'\''")),
    }
}

/// `s` inside a double-quoted PowerShell text, in ASCII only: Windows PowerShell reads a file without a mark as the PC's old code page,
/// so a letter such as "ç" in a user's name is written as its number.
fn powershell_text(s: &str) -> String {
    let mut out = String::new();
    for u in s.encode_utf16() {
        match u8::try_from(u).ok().filter(u8::is_ascii) {
            Some(b @ (b'`' | b'$' | b'"')) => out.extend(['`', b as char]),
            Some(b) => out.push(b as char),
            None => out.push_str(&format!("$([char]0x{u:04X})")),
        }
    }
    out
}

/// Where our lines are, the end of the last one included. None without both marks: a block that lost its end is left alone.
fn span(text: &str) -> Option<std::ops::Range<usize>> {
    let from = text.find(BEGIN)?;
    let mut to = from + text[from..].find(END)? + END.len();
    for end in ["\r\n", "\n"] {
        if text[to..].starts_with(end) {
            to += end.len();
            break;
        }
    }
    Some(from..to)
}

/// The text without our lines. None when they are not in it.
fn without(text: &str) -> Option<String> {
    let at = span(text)?;
    Some(format!("{}{}", &text[..at.start], &text[at.end..]))
}

/// The text with our lines at its end (moved there when they were in it already).
fn with(text: &str, line: &str, how: Encoding) -> String {
    let mut out = without(text).unwrap_or_else(|| text.to_string());
    let nl = if out.contains("\r\n") || (cfg!(windows) && !out.contains('\n')) { "\r\n" } else { "\n" };
    if !out.is_empty() && !out.ends_with('\n') && out != "\u{feff}" {
        out.push_str(nl);
    }
    // (in a file kept as bytes a letter is as many characters as it has bytes)
    let line = if how == Encoding::Bytes { line.bytes().map(char::from).collect() } else { line.to_string() };
    out + BEGIN + nl + &line + nl + END + nl
}

/// How a start file is written: UTF-16 (PowerShell ISE's), or anything else, kept as its bytes, a character each.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Encoding {
    Bytes,
    Utf16Le,
    Utf16Be,
}

fn decode(bytes: &[u8]) -> (Encoding, String) {
    let how = match bytes {
        [0xFF, 0xFE, ..] => Encoding::Utf16Le,
        [0xFE, 0xFF, ..] => Encoding::Utf16Be,
        _ => Encoding::Bytes,
    };
    if how != Encoding::Bytes && bytes.len() % 2 == 0 {
        let units: Vec<u16> = bytes.chunks_exact(2).map(|c| if how == Encoding::Utf16Le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) }).collect();
        // (a broken text would not come back as it was)
        if let Ok(text) = String::from_utf16(&units) {
            return (how, text);
        }
    }
    (Encoding::Bytes, bytes.iter().map(|b| *b as char).collect())
}

fn encode(how: Encoding, text: &str) -> Vec<u8> {
    match how {
        Encoding::Bytes => text.chars().map(|c| c as u8).collect(),
        Encoding::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        Encoding::Utf16Be => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rest_of_the_file_stays_byte_for_byte() {
        let ansi = b"# \xE7al\xFD\xFEma\r\nfunction prompt { 'x' }\r\n".to_vec();
        let utf16: Vec<u8> = "\u{feff}# çalışma\r\n".encode_utf16().flat_map(u16::to_be_bytes).collect();
        for old in [ansi, utf16, b"alias ll='ls -l'\n".to_vec(), Vec::new()] {
            let (how, text) = decode(&old);
            assert_eq!(encode(how, &text), old);
            let once = with(&text, "one", how);
            assert_eq!(encode(how, &without(&once).unwrap()), old, "adding and removing leaves no trace");
            let twice = with(&once, "two", how);
            assert_eq!(twice.matches(BEGIN).count(), 1, "adding again replaces our lines");
            assert!(twice.contains("two") && !twice.contains("one"));
        }
        assert_eq!(without("no lines of ours"), None);
        assert_eq!(without(&format!("a\n{BEGIN}\nb\n")), None, "without the end mark nothing is cut");
        assert!(with("last line", "x", Encoding::Bytes).starts_with(if cfg!(windows) { "last line\r\n#" } else { "last line\n#" }));
    }

    #[test]
    fn each_shell_gets_its_own_line() {
        let local = r"C:\Users\Çağ\AppData\Local";
        let exe = format!(r"{local}\rustyfiles\current\rustyfiles.exe");
        assert_eq!(line(Kind::PowerShell, &exe, Some(local)), r#"function rfcopy { & "$env:LOCALAPPDATA\rustyfiles\current\rustyfiles.exe" copy @args | Out-Host }"#);
        assert_eq!(line(Kind::PowerShell, r"D:\ç$a\r.exe", Some(local)), r#"function rfcopy { & "D:\$([char]0x00E7)`$a\r.exe" copy @args | Out-Host }"#);
        assert_eq!(line(Kind::Sh, "/opt/it's/rf", None), r#"rfcopy() { '/opt/it'\''s/rf' copy "$@"; }"#);
        assert_eq!(line(Kind::Fish, "/opt/it's/rf", None), r"function rfcopy; '/opt/it\'s/rf' copy $argv; end");
        assert_eq!(line(Kind::Csh, "/opt/rf", None), r#"alias rfcopy '"/opt/rf" copy'"#);
    }
}
