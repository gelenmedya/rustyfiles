//! Symbolic links: a file or folder name that leads to another item. Creating one needs administrator rights or
//! Windows' Developer Mode; a link that Windows refuses for want of rights is made by a copy of rustyfiles started
//! with Windows' "runas" verb. Blocking, a few small calls.

use std::path::{Component, Path, PathBuf};

/// The first argument of the elevated copy.
pub const ARG: &str = "--create-symlink";

/// How an elevated creation ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Every link is there.
    Done,
    /// The user said no to Windows' question (UAC). Nothing was changed.
    Declined,
    /// The copy could not be started, did not answer in time, or left links.
    Failed,
}

/// Creates the symbolic link `link_path` pointing at `target`, as a folder link when the target is a folder.
pub fn create(link_path: &Path, target: &Path) -> std::io::Result<()> {
    let target_exact = crate::wide::exact(target);
    let link_exact = crate::wide::exact(link_path);
    let is_dir = std::fs::metadata(&*target_exact)
        .or_else(|_| std::fs::symlink_metadata(&*target_exact))
        .map(|m| m.is_dir())
        .unwrap_or(false);
    if is_dir {
        std::os::windows::fs::symlink_dir(&*target_exact, &*link_exact)
    } else {
        std::os::windows::fs::symlink_file(&*target_exact, &*link_exact)
    }
}

/// Creates the link under a temporary name first, so a refused creation never costs the item that was there. With `replace`,
/// the existing item is removed just before the link takes its place.
pub fn make(link: &Path, target: &Path, replace: bool) -> std::io::Result<()> {
    if same_path(link, target) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "a link cannot take the place of its own target"));
    }
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temp = link.with_file_name(format!(
        ".{}.rf-symlink-{}-{serial}",
        link.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        std::process::id()
    ));
    create(&temp, target)?;
    if !replace && std::fs::symlink_metadata(crate::wide::exact(link)).is_ok() {
        let _ = std::fs::remove_file(&temp);
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "the name is taken"));
    }
    if replace {
        if let Err(e) = remove_existing(link) {
            let _ = std::fs::remove_file(&temp);
            return Err(e);
        }
    }
    if let Err(e) = std::fs::rename(&temp, link) {
        let _ = std::fs::remove_file(&temp);
        return Err(e);
    }
    Ok(())
}

/// Whether `a` and `b` name the same path, compared component-wise without regard to case. Pure.
fn same_path(a: &Path, b: &Path) -> bool {
    let mut ca = a.components();
    let mut cb = b.components();
    loop {
        match (ca.next(), cb.next()) {
            (Some(x), Some(y)) if x.as_os_str().to_string_lossy().eq_ignore_ascii_case(&y.as_os_str().to_string_lossy()) => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

fn remove_existing(p: &Path) -> std::io::Result<()> {
    let p = crate::wide::exact(p);
    let meta = std::fs::symlink_metadata(&*p)?;
    let ft = meta.file_type();
    // (a link to a folder is removed as a folder entry, the link itself only; what it points at stays)
    if ft.is_symlink() {
        return std::fs::remove_dir(&*p).or_else(|_| std::fs::remove_file(&*p));
    }
    if meta.is_dir() {
        return std::fs::remove_dir_all(&*p);
    }
    let mut perms = meta.permissions();
    if perms.readonly() {
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        let _ = std::fs::set_permissions(&*p, perms);
    }
    std::fs::remove_file(&*p)
}

/// Whether Windows refused the link for want of rights: administrator rights or Developer Mode. An access denied on the
/// destination folder looks the same and an elevated copy can make it too.
pub fn is_privilege_missing(err: &std::io::Error) -> bool {
    matches!(err.raw_os_error(), Some(1314) | Some(5))
}

/// Whether a path the elevated copy is given is safe to act on: absolute, no quote, no trailing separator, no `..`.
/// Pure.
fn valid_helper_path(s: &str) -> bool {
    if s.is_empty() || s.contains('"') || s.ends_with(['\\', '/']) {
        return false;
    }
    let p = Path::new(s);
    p.is_absolute() && !p.components().any(|c| matches!(c, Component::ParentDir))
}

/// The command line of the elevated copy: [`ARG`] and every link, target and replace flag (0 or 1) in quotes. `None` when
/// a path cannot be passed safely (Windows does not allow a quote in a name, so such a path is not a real item). Pure.
pub fn command_line(items: &[(PathBuf, PathBuf, bool)]) -> Option<String> {
    let mut line = String::from(ARG);
    for (link, target, replace) in items {
        let (l, t) = (link.to_string_lossy(), target.to_string_lossy());
        if !valid_helper_path(&l) || !valid_helper_path(&t) || t.ends_with(['\\', '/']) {
            return None;
        }
        line.push_str(&format!(" \"{l}\" \"{t}\" {}", u8::from(*replace)));
    }
    Some(line)
}

/// Makes the links (link, target, replace) in an elevated copy of this program, after Windows' administrator prompt. Blocks
/// until the copy ends (at most a minute): call it off the interface thread.
#[cfg(windows)]
pub fn create_elevated(items: &[(PathBuf, PathBuf, bool)]) -> Outcome {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    use windows::core::{PCWSTR, w};
    if items.is_empty() {
        return Outcome::Done;
    }
    let Some(line) = command_line(items) else { return Outcome::Failed };
    let Ok(exe) = std::env::current_exe() else { return Outcome::Failed };
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (file, args) = (wide(&exe.to_string_lossy()), wide(&line));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    unsafe {
        if let Err(e) = ShellExecuteExW(&mut info) {
            if e.code() == windows::Win32::Foundation::ERROR_CANCELLED.to_hresult() {
                return Outcome::Declined;
            }
            log::warn!("symlink: the elevated copy could not start: {e}");
            return Outcome::Failed;
        }
        if info.hProcess.is_invalid() {
            return Outcome::Failed;
        }
        let waited = WaitForSingleObject(info.hProcess, 60_000);
        let mut code = 1u32;
        let ok = waited == WAIT_OBJECT_0 && GetExitCodeProcess(info.hProcess, &mut code).is_ok() && code == 0;
        let _ = CloseHandle(info.hProcess);
        if !ok {
            log::warn!("symlink: the elevated copy ended with {code} (wait {})", waited.0);
        }
        if ok { Outcome::Done } else { Outcome::Failed }
    }
}

/// The elevated copy: `args` are link, target and replace flag triples after [`ARG`]. 0 when every link was made, 2 when any
/// was refused.
pub fn helper_main(args: &[String]) -> i32 {
    if args.len() % 3 != 0 {
        return 2;
    }
    let mut failed = 0;
    for triple in args.chunks(3) {
        let (link, target, flag) = (&triple[0], &triple[1], &triple[2]);
        if !valid_helper_path(link) || !valid_helper_path(target) || !matches!(flag.as_str(), "0" | "1") {
            failed += 1;
            continue;
        }
        if make(Path::new(link), Path::new(target), flag == "1").is_err() {
            failed += 1;
        }
    }
    if failed == 0 { 0 } else { 2 }
}

#[cfg(test)]
mod tests {
    use super::{command_line, create, helper_main, make, valid_helper_path};
    use std::path::PathBuf;

    #[test]
    fn a_link_leads_to_its_file_and_folder() {
        let base = std::env::temp_dir().join(format!("rf-symlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("dir")).unwrap();
        std::fs::write(base.join("a.txt"), b"x").unwrap();
        let file_link = base.join("file-link");
        let dir_link = base.join("dir-link");
        if create(&file_link, &base.join("a.txt")).is_err() {
            // creating a link needs a privilege this account may not have; nothing to try then
            let _ = std::fs::remove_dir_all(&base);
            return;
        }
        create(&dir_link, &base.join("dir")).unwrap();
        assert_eq!(std::fs::read_to_string(&file_link).unwrap(), "x");
        assert!(dir_link.is_dir());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn replacing_swaps_the_item_for_the_link_and_never_loses_it_on_refusal() {
        let base = std::env::temp_dir().join(format!("rf-symlink-replace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("target.txt"), b"target").unwrap();
        std::fs::write(base.join("existing.txt"), b"existing").unwrap();
        if create(&base.join("probe"), &base.join("target.txt")).is_err() {
            let _ = std::fs::remove_dir_all(&base);
            return;
        }
        let _ = std::fs::remove_file(base.join("probe"));
        make(&base.join("existing.txt"), &base.join("target.txt"), true).unwrap();
        assert_eq!(std::fs::read_to_string(base.join("existing.txt")).unwrap(), "target");
        assert!(std::fs::symlink_metadata(base.join("existing.txt")).unwrap().file_type().is_symlink());
        // a link cannot take the place of its own target
        assert!(make(&base.join("target.txt"), &base.join("target.txt"), true).is_err());
        assert_eq!(std::fs::read_to_string(base.join("target.txt")).unwrap(), "target");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    #[cfg(windows)]
    fn the_helper_command_line_quotes_paths_and_refuses_bad_ones() {
        let p = |s: &str| PathBuf::from(s);
        assert_eq!(
            command_line(&[(p(r"C:\a\link"), p(r"C:\b\target"), true)]).as_deref(),
            Some(r#"--create-symlink "C:\a\link" "C:\b\target" 1"#)
        );
        assert_eq!(command_line(&[(p(r"C:\a\link"), p(r"C:\b"), false)]).as_deref(), Some(r#"--create-symlink "C:\a\link" "C:\b" 0"#));
        assert_eq!(command_line(&[(p(r#"C:\a\" --x"#), p(r"C:\b"), false)]), None);
        assert_eq!(command_line(&[(p(r"C:\a\"), p(r"C:\b"), false)]), None);
        assert_eq!(command_line(&[(p(""), p(r"C:\b"), false)]), None);
        assert!(!valid_helper_path(r"C:\a\..\b"));
        assert!(valid_helper_path(r"C:\a\b"));
    }

    #[test]
    fn the_elevated_copy_refuses_bad_arguments() {
        assert_eq!(helper_main(&[]), 0);
        assert_eq!(helper_main(&["only-one".to_string()]), 2);
        assert_eq!(helper_main(&["relative".to_string(), "C:\\x".to_string(), "0".to_string()]), 2);
        assert_eq!(helper_main(&["C:\\link".to_string(), "C:\\target".to_string(), "x".to_string()]), 2);
    }
}
