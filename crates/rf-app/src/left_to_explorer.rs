//! Settings › Replace File Explorer › "Folders left to File Explorer" (issue 3972).
//!
//! WHY: as the default file manager rustyfiles gets every folder the session opens, also from a program in a sandbox. Windows starts
//! rustyfiles.exe inside that sandbox, which hands the folder to the window running outside, and that one cannot see the sandbox's
//! drive. So the list is looked at by the process that was started, before it hands anything over, and that process opens File
//! Explorer where it is itself.

use std::path::Path;

/// Set for the rustyfiles.exe that our own Dock, desktop or DirectLook starts: what the user opens in rustyfiles stays in rustyfiles.
pub(crate) const OWN_LAUNCH_ENV: &str = "RUSTYFILES_OWN_LAUNCH";

/// Whether `path` is one of the folders in `list` or inside one.
pub(crate) fn covers(list: &[String], path: &Path) -> bool {
    !list.is_empty() && crate::folder_history::is_excluded(path, list)
}

/// A drive or a folder as the user typed it, the way the list keeps it (`M:`, `D:\Work`, `\\server\share`). `None` when it is no full
/// path.
pub(crate) fn typed(text: &str) -> Option<String> {
    let path = text.trim().trim_matches('"').replace('/', "\\");
    let path = path.trim_end_matches('\\');
    let b = path.as_bytes();
    let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b.len() == 2 || b[2] == b'\\');
    let share = path.strip_prefix(r"\\").is_some_and(|rest| !rest.is_empty() && !rest.starts_with(['?', '.', '\\']));
    (drive || share).then(|| path.to_string())
}

/// The folder of a launch that is nothing but one folder in full. Windows passes a drive as `"M:\"`, which arrives as `M:"`.
#[cfg(any(windows, test))]
fn folder_of(args: &[String]) -> Option<String> {
    let [arg] = args else { return None };
    let path = typed(crate::trim_arg(arg))?;
    // (`M:` alone is the folder the drive was last in, not the drive)
    Some(if path.len() == 2 { format!("{path}\\") } else { path })
}

/// Reads [`OWN_LAUNCH_ENV`] and takes it away, so that the programs started from here do not inherit it.
#[cfg(windows)]
pub(crate) fn take_own_launch() -> bool {
    let own = std::env::var_os(OWN_LAUNCH_ENV).is_some();
    if own {
        // SAFETY: called first thing in `main`, with no other thread yet.
        unsafe { std::env::remove_var(OWN_LAUNCH_ENV) };
    }
    own
}

/// Opens the folder this process was started with in File Explorer when the user left it there. False: rustyfiles opens it.
#[cfg(windows)]
pub(crate) fn open_there(args: &[String]) -> bool {
    let Some(folder) = folder_of(args) else { return false };
    let left = crate::settings::Settings::explorer_folders_only();
    if left.is_empty() {
        return false;
    }
    let folder = crate::in_own_names(folder);
    // (a file is not File Explorer's: an archive opens here. Not the default any more: who starts us by name wants us)
    if !covers(&left, Path::new(&folder))
        || !rf_win::default_fm::is_enabled(rf_win::default_fm::CLASSES)
        || crate::is_dir_bounded(folder.clone().into(), std::time::Duration::from_secs(2)) == Some(false)
    {
        return false;
    }
    rf_win::explorer_catch::quiet_for(std::time::Duration::from_secs(5));
    // (Explorer's own verb, which never comes back to us: issue 2273)
    rf_win::default_fm::open_place_in_explorer(&folder)
}

#[cfg(all(test, windows))]
mod tests {
    use super::{covers, folder_of, typed};
    use std::path::Path;

    #[test]
    fn a_listed_drive_or_folder_covers_everything_in_it() {
        let list = vec!["M:".to_string(), r"D:\Work".to_string(), r"\\nas\vault".to_string()];
        for p in [r"M:\", "M:", r"m:\a\b", r"D:\work", r"D:\Work\x", r"\\NAS\vault\2026"] {
            assert!(covers(&list, Path::new(p)), "{p}");
        }
        for p in [r"D:\", r"D:\Workshop", r"C:\M", r"\\nas\vault2"] {
            assert!(!covers(&list, Path::new(p)), "{p}");
        }
        assert!(!covers(&[], Path::new(r"M:\")));
    }

    #[test]
    fn only_a_full_path_can_be_typed() {
        for (text, kept) in [(r" M:\ ", "M:"), ("m:", "m:"), ("\"D:\\My Work\\\"", r"D:\My Work"), ("D:/Work/", r"D:\Work"), (r"\\nas\vault\", r"\\nas\vault")] {
            assert_eq!(typed(text).as_deref(), Some(kept), "{text}");
        }
        for text in ["", "M", "Work", "M:x", r"\Work", r"\\", r"\\?\M:\", "shell:Downloads", "http://x"] {
            assert_eq!(typed(text), None, "{text}");
        }
    }

    #[test]
    fn only_a_launch_with_one_folder_can_go_to_file_explorer() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // (how `"M:\"` arrives: the backslash escapes the closing quote)
        assert_eq!(folder_of(&args(&["M:\""])).as_deref(), Some(r"M:\"));
        assert_eq!(folder_of(&args(&[r"M:\a b"])).as_deref(), Some(r"M:\a b"));
        for a in [&[][..], &["--new-window"], &[r"/select,M:\a.txt"], &["::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"], &[r"M:\a", r"M:\b"]] {
            assert_eq!(folder_of(&args(a)), None, "{a:?}");
        }
    }
}
