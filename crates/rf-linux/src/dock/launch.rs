//! What a click on a desktop application does on Linux: start a `.desktop` entry's program (through [`crate::apps`]) or a
//! program of its own. Everything can wait on another program, so callers run it on a worker thread, never on the UI thread.

use std::path::{Path, PathBuf};

use anyhow::Context as _;

use super::model::{ClickAction, IconSource, Launch};

fn is_desktop_file(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("desktop"))
}

/// Starts the `.desktop` entry `id` found in the desktop's data folders, using the same command parsing as the app list.
fn start_desktop_id(id: &str, args: &str) -> anyhow::Result<()> {
    if !args.trim().is_empty() {
        log::debug!("launch: desktop entry {id} starts without extra arguments on Linux");
    }
    crate::apps::launch_id(id)
}

/// Starts the `.desktop` file at `path` directly (a link or a pin from outside the data folders).
fn start_desktop_file(path: &Path, args: &str, files: &[PathBuf]) -> anyhow::Result<()> {
    let id = path.file_name().and_then(|n| n.to_str()).unwrap_or("app.desktop");
    let text = std::fs::read_to_string(path).with_context(|| format!("{}: cannot read the desktop entry", path.display()))?;
    if args.is_empty() && crate::apps::activate_file(id, path, &text, files)? {
        return Ok(());
    }
    let entry = crate::openwith::parse_entry(id, path, &text, &super::pins::desktop_lang())
        .ok_or_else(|| anyhow::anyhow!("{}: not a runnable desktop entry", path.display()))?;
    let dir = Some(Path::new(&entry.folder)).filter(|d| d.is_dir()).or_else(|| files.first()?.parent());
    // Match Open with: %F opens the whole drop, %f needs one launch per file.
    for mut argv in crate::openwith::command_lines(&entry, files) {
        anyhow::ensure!(argv.first().is_some_and(|p| !p.trim().is_empty()), "{id}: empty Exec=");
        if !args.trim().is_empty() {
            argv.extend(crate::thumbnails::split_args(args));
        }
        let argv = if entry.terminal { crate::shell::in_terminal(argv)? } else { argv };
        let (program, argv) = argv.split_first().ok_or_else(|| anyhow::anyhow!("{id}: empty Exec="))?;
        crate::shell::spawn_detached(Path::new(program), argv, dir)?;
    }
    Ok(())
}

/// Starts an app: a `.desktop` id (`Launch::Packaged` or an `Exe` whose path is the id), a `.desktop` file, or a program.
pub fn start(launch: &Launch) -> anyhow::Result<()> {
    match launch {
        Launch::Packaged(id) => start_desktop_id(id, ""),
        Launch::Exe { path, args } => {
            // A desktop id is looked up in XDG data directories. A file with
            // the same name in the dock's working directory is unrelated.
            if is_desktop_file(path) && path.components().count() == 1 {
                return start_desktop_id(&path.to_string_lossy(), args);
            }
            if path.is_file() {
                if is_desktop_file(path) {
                    return start_desktop_file(path, args, &[]);
                }
                return crate::shell::run_program(path, args, path.parent());
            }
            if is_desktop_file(path) {
                let id = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
                return start_desktop_id(id, args);
            }
            anyhow::bail!("{}: no such program", path.display())
        }
        Launch::Link(path) => {
            if !path.is_file() {
                anyhow::bail!("{}: no such desktop entry", path.display());
            }
            if !is_desktop_file(path) {
                anyhow::bail!("{}: not a desktop entry", path.display());
            }
            start_desktop_file(path, "", &[])
        }
    }
}

/// Activate often just focuses an existing window. For middle click,
/// Shift+click and New window, use the launcher's own action when it
/// has one. An explicit command line always keeps its arguments (#4875).
pub fn start_another(launch: &Launch) -> anyhow::Result<()> {
    let file = match launch {
        Launch::Packaged(id) => crate::apps::entry_path(id),
        Launch::Link(path) if is_desktop_file(path) => Some(path.clone()),
        Launch::Exe { path, args } if args.is_empty() && is_desktop_file(path) => {
            if path.components().count() > 1 && path.is_file() {
                Some(path.clone())
            } else {
                path.file_name().and_then(|s| s.to_str()).and_then(crate::apps::entry_path)
            }
        }
        _ => None,
    };
    if let Some(file) = file && crate::apps::launch_new_window(&file)? { return Ok(()); }
    start(launch)
}

/// Starts an executable and asks for its task window to come forward. Stage 1 has no window activation, so this is [`start`].
pub fn start_and_activate(launch: &Launch, _front: isize) -> anyhow::Result<()> {
    start(launch)
}

/// Open a drop with the pinned program. Keep each file in its own argument,
/// including names containing spaces, quotes or shell metacharacters (#4875).
pub fn open_files(launch: &Launch, files: &[PathBuf]) -> anyhow::Result<()> {
    anyhow::ensure!(!files.is_empty(), "no files");
    let by_id = |id: &str, args: &str| {
        let path = crate::apps::entry_path(id).ok_or_else(|| anyhow::anyhow!("{id}: no application entry"))?;
        start_desktop_file(&path, args, files)
    };
    match launch {
        Launch::Packaged(id) => by_id(id, ""),
        Launch::Link(path) => {
            anyhow::ensure!(is_desktop_file(path), "{}: not a desktop entry", path.display());
            start_desktop_file(path, "", files)
        }
        Launch::Exe { path, args } if is_desktop_file(path) => {
            if path.components().count() == 1 || !path.is_file() {
                let id = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
                by_id(id, args)
            } else {
                start_desktop_file(path, args, files)
            }
        }
        Launch::Exe { path, args } => {
            anyhow::ensure!(path.is_file(), "{}: no such program", path.display());
            let mut argv: Vec<_> = crate::thumbnails::split_args(args).into_iter().map(std::ffi::OsString::from).collect();
            argv.extend(files.iter().map(|p| p.as_os_str().to_owned()));
            crate::shell::spawn_detached(path, argv, path.parent())
        }
    }
}

/// The task-list worker has already checked the executable. A Wayland app id is never a path.
pub fn program_of_window(hwnd: isize) -> Option<PathBuf> {
    crate::tasklist::cached_window(hwnd)?.exe
}

/// Starts a packaged app by its AppUserModelID (on Linux, its `.desktop` id).
pub fn start_packaged_with(aumid: &str, _args: &str) -> anyhow::Result<()> {
    start_desktop_id(aumid, "")
}

/// How a click brings a running window forward: the front or the Alt+Tab route. Kept for parity with the Windows API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// The ordinary calls.
    Front,
    /// A window that refused the restore: switched to through the Alt+Tab way.
    AltTab,
}

/// [`Way`] for a click on a window (pure).
pub fn way(minimized: bool, restore_taken: bool) -> Way {
    if minimized && !restore_taken { Way::AltTab } else { Way::Front }
}

/// Whether the restore goes without its animation. Kept for parity with the Windows API.
pub fn restore_without_animation(_shell: bool, _win11: bool) -> bool {
    false
}

/// Brings a window forward; a window that is gone or cannot be reached is only noted in the debug log.
pub fn activate(hwnd: isize) {
    if !crate::tasklist::activate_window(hwnd) {
        log::debug!("launch: cannot activate window {hwnd}");
    }
}

/// Minimizes a window; a window that is gone or cannot be reached is only noted in the debug log.
pub fn minimize(hwnd: isize) {
    if !crate::tasklist::minimize_window(hwnd) {
        log::debug!("launch: cannot minimize window {hwnd}");
    }
}

/// Resolves a tray-resident chat client's program (QQ, Weixin): window tracking is not here yet.
pub fn resolve_tray_chat_program(_launch: &Launch) -> Option<PathBuf> {
    None
}

/// Brings a hidden tray-resident main window back. No-op on Linux until window tracking arrives.
pub fn restore_hidden_main_window(_hwnd: isize) {}

/// What a click on an app does, once decided by [`super::model::click_action`]. `launch` is the app's way to start (needed for
/// [`ClickAction::Start`]; an app that cannot be started again just does nothing).
pub fn perform(action: ClickAction, launch: Option<&Launch>) -> anyhow::Result<()> {
    match action {
        ClickAction::Start => match launch {
            Some(l) => start(l),
            None => Ok(()),
        },
        ClickAction::Raise(h) => {
            activate(h);
            Ok(())
        }
        ClickAction::Minimize(h) => {
            minimize(h);
            Ok(())
        }
    }
}

/// What the app is called for a tooltip: the desktop entry's name, a program's file stem, else nothing.
pub fn friendly_name(icon: &IconSource) -> Option<String> {
    match icon {
        IconSource::Packaged(id) => super::pins::packaged_name(id),
        IconSource::File(p) | IconSource::Resource { file: p, .. } => p.file_stem().map(|s| s.to_string_lossy().into_owned()),
        IconSource::Shell(_) | IconSource::Window(_) => None,
    }
}

/// What the shell can say about an app's name, the two sources the app menu prefers over the bare file name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KnownNames {
    /// The name "All apps" shows for a packaged app.
    pub display: Option<String>,
    /// The program file's description.
    pub description: Option<String>,
}

/// Asks for the names of an app. On Linux the desktop entry gives the display name; there is no file description source yet.
pub fn known_names(packaged: Option<&str>, _exe: Option<&Path>) -> KnownNames {
    KnownNames { display: packaged.and_then(super::pins::packaged_name), description: None }
}

/// The packaged part of a jump-list identity's AppUserModelID.
pub fn packaged_id(aumid: Option<&str>) -> Option<&str> {
    aumid.filter(|a| super::model::looks_packaged(a))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_packaged_apps_id_is_asked_for_a_display_name() {
        assert_eq!(packaged_id(Some("Microsoft.Paint_8wekyb3d8bbwe!App")), Some("Microsoft.Paint_8wekyb3d8bbwe!App"));
        assert_eq!(packaged_id(Some("Microsoft.VisualStudioCode")), None);
        assert_eq!(packaged_id(None), None);
    }

    #[test]
    fn nothing_to_start_is_not_an_error() {
        assert!(perform(ClickAction::Start, None).is_ok());
        assert!(start(&Launch::Packaged("missing.desktop".into())).is_err());
    }
}

#[cfg(test)]
mod linux_launch_tests {
    use super::*;

    #[test]
    fn a_regular_click_and_a_new_window_use_different_commands() {
        let dir = std::env::temp_dir().join(format!("rf-launch-window-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("writer.desktop");
        std::fs::write(&file, format!(
            "[Desktop Entry]\nType=Application\nName=Writer\nNoDisplay=true\nPath={}\nExec=/usr/bin/touch normal\nActions=new-window;\n\
             [Desktop Action new-window]\nName=New window\nExec=/usr/bin/touch another\n", dir.display()
        )).unwrap();
        let pin = Launch::Link(file.clone());
        let wait = |name: &str| {
            for _ in 0..100 {
                if dir.join(name).exists() { return; }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            panic!("missing {name}");
        };
        start_another(&pin).unwrap();
        wait("another");
        assert!(!dir.join("normal").exists());
        start(&pin).unwrap();
        wait("normal");
        start_another(&Launch::Exe { path: file, args: "explicit".into() }).unwrap();
        wait("explicit");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_desktop_file_starts_its_exec_line() {
        let dir = std::env::temp_dir().join(format!("rf-launch-desktop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mark = dir.join("started");
        let file = dir.join("probe.desktop");
        std::fs::write(
            &file,
            format!("[Desktop Entry]\nType=Application\nName=Probe\nExec=/bin/sh -c \"echo hi > {}\"\n", mark.display()),
        )
        .unwrap();
        start(&Launch::Link(file)).unwrap();
        for _ in 0..100 {
            if std::fs::read_to_string(&mark).is_ok_and(|s| s == "hi\n") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(std::fs::read_to_string(&mark).unwrap(), "hi\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_drop_keeps_filenames_separate_and_uses_the_desktop_working_directory() {
        let root = std::env::temp_dir().join(format!("rf-dock-drop-{}", std::process::id()));
        let dir = root.join("working folder");
        std::fs::create_dir_all(&dir).unwrap();
        let exec = root.join("receiver");
        let entry = root.join("app.desktop");
        std::fs::write(&exec, "#!/bin/sh\nprintf '%s\\n' \"$PWD\" \"$@\" > \"$1\"\n").unwrap();
        let files = [root.join("a file.txt"), root.join("$(echo b) & 'c'.txt")];
        for (name, desktop) in [("from-entry", true), ("from-exe", false)] {
            let out = root.join(name);
            let (launch, cwd) = if desktop {
                std::fs::write(&entry, format!(
                    "[Desktop Entry]\nType=Application\nName=Receiver\nPath={}\nExec=/bin/sh \"{}\" \"{}\" %F\n",
                    dir.display(), exec.display(), out.display()
                )).unwrap();
                (Launch::Link(entry.clone()), dir.clone())
            } else {
                let args = format!("\"{}\" \"{}\"", exec.display(), out.display());
                (Launch::Exe { path: "/bin/sh".into(), args }, PathBuf::from("/bin"))
            };
            assert!(open_files(&launch, &[]).is_err());
            open_files(&launch, &files).unwrap();
            let expected = format!("{}\n{}\n{}\n{}\n", cwd.canonicalize().unwrap().display(), out.display(), files[0].display(), files[1].display());
            for _ in 0..100 {
                if std::fs::read_to_string(&out).is_ok_and(|text| text == expected) { break }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            assert_eq!(std::fs::read_to_string(&out).unwrap(), expected);
        }
        assert!(open_files(&Launch::Packaged("no-such.desktop".into()), &files).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_unknown_desktop_app_is_an_error_not_a_panic() {
        assert!(start(&Launch::Packaged("no-such.desktop".into())).is_err());
        assert!(start(&Launch::Exe { path: PathBuf::from("no-such.desktop"), args: String::new() }).is_err());
        assert!(start(&Launch::Link(PathBuf::from("no-such.desktop"))).is_err());
    }

    #[test]
    fn a_broken_or_hidden_desktop_entry_is_an_error_not_a_panic() {
        let dir = std::env::temp_dir().join(format!("rf-launch-broken-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, body) in [
            ("empty.desktop", "[Desktop Entry]\nType=Application\nName=Empty\nExec=\n"),
            ("hidden.desktop", "[Desktop Entry]\nType=Application\nHidden=true\nName=Hidden\nExec=/bin/true\n"),
            ("tryexec.desktop", "[Desktop Entry]\nType=Application\nName=No\nExec=/bin/true\nTryExec=/nonexistent/program\n"),
        ] {
            let file = dir.join(name);
            std::fs::write(&file, body).unwrap();
            assert!(start(&Launch::Link(file)).is_err(), "{name}");
            assert!(super::super::pins::pinned_from_shortcut(&dir.join(name), name).is_none(), "{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_desktop_id_starts_through_the_app_list() {
        let dir = std::env::temp_dir().join(format!("rf-launch-id-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let apps = dir.join("applications");
        std::fs::create_dir_all(&apps).unwrap();
        let mark = dir.join("started");
        std::fs::write(
            apps.join("rf-dock-launch-test.desktop"),
            format!("[Desktop Entry]\nType=Application\nName=Launch Test\nExec=/bin/sh -c \"echo id > {}\"\n", mark.display()),
        )
        .unwrap();
        // SAFETY: this test sets the variable and restores it; no other test reads it at the same moment.
        let old = std::env::var_os("XDG_DATA_HOME");
        unsafe { std::env::set_var("XDG_DATA_HOME", &dir) };
        let started = start(&Launch::Packaged("rf-dock-launch-test.desktop".into()));
        unsafe {
            match old {
                Some(v) => std::env::set_var("XDG_DATA_HOME", v),
                None => std::env::remove_var("XDG_DATA_HOME"),
            }
        }
        started.unwrap();
        for _ in 0..100 {
            if std::fs::read_to_string(&mark).is_ok_and(|s| s == "id\n") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(std::fs::read_to_string(&mark).unwrap(), "id\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
