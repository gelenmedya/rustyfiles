//! "Continue" on a local folder that answers "Access denied", as File Explorer offers it: the signed-in account is given the right
//! to read and list the folder (and what inherits from it), so it opens from then on without asking again.
//!
//! HOW. `icacls <folder> /grant *<the user's SID>:(OI)(CI)RX` is started with "runas", so Windows asks the user (UAC) every time;
//! nothing here keeps or reuses administrator rights. icacls is started from the System folder by its full path: an elevated
//! program found through the search path could be any file of that name. Read and list only (RX): the least that opens the
//! folder. Blocks: off the interface's thread.

use std::path::{Path, PathBuf};

/// What a request to open a folder up came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// The user said no to Windows' question (UAC).
    Declined,
    Failed,
}

/// Whether `dir` is a folder this can be offered for: a path on a local drive letter (`C:\...`). Shares, shell places and
/// archives are not. Pure.
pub fn offered_for(dir: &Path) -> bool {
    let s = dir.to_string_lossy();
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' && !s.contains('"')
}

/// The arguments icacls gets to let the account `sid` read and list `dir`. `None` for a folder [`offered_for`] refuses or a SID
/// that is not one. Pure.
pub fn icacls_args(dir: &Path, sid: &str) -> Option<String> {
    if !offered_for(dir) || !sid.starts_with("S-1-") || !sid[4..].chars().all(|c| c.is_ascii_digit() || c == '-') {
        return None;
    }
    let mut path = dir.to_string_lossy().into_owned();
    // (a backslash right before the closing quote would escape it: "C:\" becomes "C:\.")
    if path.ends_with('\\') {
        path.push('.');
    }
    Some(format!("\"{path}\" /grant *{sid}:(OI)(CI)RX"))
}

/// The folder a junction or a symbolic link leads to, also through several links. A plain folder comes back as it is.
fn behind_links(dir: &Path) -> PathBuf {
    let mut at = dir.to_path_buf();
    // (Windows follows at most 63 links. The limit also ends links that lead to each other.)
    for _ in 0..63 {
        let Some(next) = crate::listing::link_target(&at) else { break };
        at = next;
    }
    at
}

/// The arguments for opening up `dir`, or the folder it leads to when it is a link. icacls changes only the link itself, so the folder
/// still said "Access denied" after the user agreed to Windows' question (found while looking into issue 8418).
fn grant_args(dir: &Path, sid: &str) -> Option<String> {
    icacls_args(&behind_links(dir), sid)
}

/// Gives the signed-in account read and list rights on `dir`. Windows asks the user first (UAC); this waits for icacls to finish
/// (blocks, up to half a minute).
pub fn grant_read(dir: &Path) -> Outcome {
    use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, WAIT_OBJECT_0};
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    use windows::core::{PCWSTR, w};

    let Some(sid) = crate::dock::startuser::current_sid() else { return Outcome::Failed };
    let Some(args) = grant_args(dir, &sid) else { return Outcome::Failed };
    let mut sys = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(Some(&mut sys)) } as usize;
    if n == 0 || n >= sys.len() {
        return Outcome::Failed;
    }
    let exe = crate::wide::wide(Path::new(&String::from_utf16_lossy(&sys[..n])).join("icacls.exe"));
    let args = crate::wide::wide(&args);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    unsafe {
        if let Err(e) = ShellExecuteExW(&mut info) {
            return if e.code() == ERROR_CANCELLED.to_hresult() { Outcome::Declined } else { Outcome::Failed };
        }
        if info.hProcess.is_invalid() {
            return Outcome::Failed;
        }
        let waited = WaitForSingleObject(info.hProcess, 30_000);
        let mut code = 1u32;
        let ok = waited == WAIT_OBJECT_0 && GetExitCodeProcess(info.hProcess, &mut code).is_ok() && code == 0;
        let _ = CloseHandle(info.hProcess);
        if ok { Outcome::Done } else { Outcome::Failed }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_folders_on_a_local_drive_letter_are_offered() {
        assert!(offered_for(Path::new(r"C:\Windows\Temp")));
        assert!(offered_for(Path::new(r"d:\")));
        assert!(!offered_for(Path::new(r"\\server\share\x")));
        assert!(!offered_for(Path::new(r"\\?\C:\Windows")));
        assert!(!offered_for(Path::new("shell:RecycleBinFolder")));
        assert!(!offered_for(Path::new("C:")));
    }

    #[test]
    fn the_folder_is_quoted_and_the_account_named_by_its_sid() {
        let sid = "S-1-5-21-1-2-3-1001";
        assert_eq!(icacls_args(Path::new(r"C:\Windows\Temp"), sid).unwrap(), r#""C:\Windows\Temp" /grant *S-1-5-21-1-2-3-1001:(OI)(CI)RX"#);
        // a drive's root: the backslash must not escape the closing quote
        assert_eq!(icacls_args(Path::new(r"E:\"), sid).unwrap(), r#""E:\." /grant *S-1-5-21-1-2-3-1001:(OI)(CI)RX"#);
        assert_eq!(icacls_args(Path::new(r"C:\with space\x"), sid).unwrap(), r#""C:\with space\x" /grant *S-1-5-21-1-2-3-1001:(OI)(CI)RX"#);
    }

    /// Runs the command without Windows' question: a folder's owner may change its rights.
    #[test]
    fn access_given_through_a_junction_opens_the_folder_it_leads_to() {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        let dir = std::env::temp_dir().join(format!("rf-grant-link-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let real = dir.join("real");
        let sid = crate::dock::startuser::current_sid().unwrap();
        // The folder gets all its rights from the one above, so that "/inheritance:r" below takes them all away. Where a temporary
        // folder passes nothing on, as on the build server, Windows gives a new folder rights of its own, and they would stay.
        std::fs::create_dir_all(&dir).unwrap();
        let passed_on = Command::new("icacls").arg(&dir).args(["/grant", &format!("*{sid}:(OI)(CI)F")]).output().unwrap();
        std::fs::create_dir(&real).unwrap();
        std::fs::write(real.join("inside.txt"), b"x").unwrap();
        // (a link to a link, as a folder moved twice leaves behind)
        let (near, link) = (dir.join("near"), dir.join("link"));
        crate::junction::point(&near, &real).unwrap();
        crate::junction::point(&link, &near).unwrap();
        // only Windows itself may read it
        let locked = Command::new("icacls").arg(&real).args(["/inheritance:r", "/grant", "*S-1-5-18:(OI)(CI)F"]).output().unwrap();
        let names = || {
            let mut names = Vec::new();
            crate::list_dir(&link, 100, &|| false, &mut |b| names.extend(b.iter().map(|e| e.name.to_string()))).map(|_| names).map_err(|e| e.to_string())
        };
        // (icacls saves the folder's rights as text, one "(A;" for each account that is let in, the same in every language)
        let saved = dir.join("rights.txt");
        let let_in = || {
            Command::new("icacls").arg(&real).arg("/save").arg(&saved).output().unwrap();
            let bytes = std::fs::read(&saved).unwrap();
            let text: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            let text = String::from_utf16_lossy(&text);
            assert!(text.contains("D:"), "the rights were read: {text}");
            text.matches("(A;").count()
        };
        let before = let_in();
        let args = grant_args(&link, &sid).unwrap();
        let granted = Command::new("icacls").raw_arg(&args).output().unwrap();
        let (after, listed) = (let_in(), names());
        let _ = Command::new("icacls").arg(&real).args(["/reset", "/T"]).output();
        let _ = std::fs::remove_dir(&link);
        let _ = std::fs::remove_dir(&near);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(passed_on.status.success() && locked.status.success() && granted.status.success(), "{locked:?} {granted:?}");
        assert_eq!(before, 1, "only Windows itself is let in to begin with");
        assert_eq!(after, 2, "the folder itself lets the account in after {args}");
        assert_eq!(listed, Ok(vec!["inside.txt".to_string()]), "the junction lists its folder after {args}");
    }

    #[test]
    fn nothing_odd_reaches_the_command_line() {
        assert!(icacls_args(Path::new(r"C:\x"), "Everyone").is_none());
        assert!(icacls_args(Path::new(r"C:\x"), "S-1-5-21 /T").is_none());
        assert!(icacls_args(Path::new(r"\\nas\share"), "S-1-5-21-1").is_none());
    }
}
