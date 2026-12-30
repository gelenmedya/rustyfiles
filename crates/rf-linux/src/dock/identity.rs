//! Which installed application a Linux window belongs to, and the dock's groups of running windows.
//!
//! X11 windows carry `WM_CLASS` (instance, class), Wayland surfaces carry an `app_id`, and both have the process's executable:
//! an entry's `StartupWMClass=` (or its `.desktop` id/stem) names the window first, then the executable's name meets the
//! program its `Exec=` line starts. The installed entries are cached for a minute so the listing thread does not read the
//! applications' folders on every refresh.

use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::platform::apps::{self, AppDetails};
use crate::tasklist::Task;

/// The app id passed to GPUI by the Linux file manager, including portable builds.
pub(super) const FILE_MANAGER: &str = "com.rustyfiles.linux";

// An app id or WM_CLASS comes from another client. Only installed entries
// can supply an absolute path to an icon (#4875).
pub(crate) fn icon_name(id: &str) -> bool {
    !id.trim().is_empty() && !id.contains(['/', '\\', '\0']) && !matches!(id.trim(), "." | "..")
}

/// What a window tells the dock about itself when matching it to an installed desktop entry.
pub struct WindowIdentity<'a> {
    pub wm_instance: Option<&'a str>,
    pub wm_class: Option<&'a str>,
    pub app_id: Option<&'a str>,
    pub exe: Option<&'a Path>,
}

/// The entry id without the `.desktop` suffix.
fn id_stem(id: &str) -> &str {
    id.strip_suffix(".desktop").unwrap_or(id)
}

fn exec_basename(exec: &str) -> Option<std::borrow::Cow<'_, str>> {
    let first = exec.split_whitespace().next()?;
    let name = Path::new(first).file_name()?.to_str()?;
    if name != "env" && !first.contains(['"', '\'', '\\']) {
        return Some(name.into());
    }
    // A quoted path can contain spaces. Many Wine and Electron launchers also
    // set variables with env. Never identify the window as env itself (#4875).
    let mut words = crate::openwith::split_exec(exec).into_iter();
    let mut program = words.next()?;
    if Path::new(&program).file_name()? == "env" {
        loop {
            program = words.next()?;
            match program.as_str() {
                "-u" | "--unset" | "-C" | "--chdir" => { words.next()?; }
                "--" | "-i" | "--ignore-environment" => {}
                s if s.contains('=') => {}
                s if s.starts_with('-') => return None,
                _ => break,
            }
        }
    }
    Some(Path::new(&program).file_name()?.to_str()?.to_owned().into())
}

/// The installed application a window belongs to, when one matches: first by `StartupWMClass=` against the window's class,
/// then by the entry's id or id stem against the window's class or Wayland `app_id`, then by the executable's name against
/// the name of the program the entry's `Exec=` line starts.
pub fn match_desktop<'a>(details: &'a [AppDetails], info: &WindowIdentity<'_>) -> Option<&'a AppDetails> {
    let class_names: Vec<&str> = [info.wm_class, info.wm_instance].into_iter().flatten().filter(|s| !s.is_empty()).collect();
    if let Some(found) = details.iter().find(|d| {
        d.wm_class.as_deref().is_some_and(|wm| !wm.is_empty() && class_names.iter().any(|c| c.eq_ignore_ascii_case(wm)))
    }) {
        return Some(found);
    }
    let window_names: Vec<&str> = class_names
        .iter()
        .copied()
        .chain(info.app_id.filter(|s| !s.is_empty()))
        .collect();
    if let Some(found) = details.iter().find(|d| {
        window_names.iter().any(|name| {
            d.id.eq_ignore_ascii_case(name) || id_stem(&d.id).eq_ignore_ascii_case(name) || id_stem(name).eq_ignore_ascii_case(&d.id)
        })
    }) {
        return Some(found);
    }
    // The Wayland app id may be the class the entry advertises to X11.
    // Prefer an exact desktop id above when another entry shares the class.
    if let Some(id) = info.app_id.filter(|s| !s.is_empty())
        && let Some(found) = details.iter().find(|d| d.wm_class.as_deref().is_some_and(|wm| wm.eq_ignore_ascii_case(id)))
    {
        return Some(found);
    }
    let exe_name = info.exe.and_then(|p| p.file_name()).and_then(|n| n.to_str()).filter(|s| !s.is_empty());
    let exe_name = exe_name?;
    // A common runner can start unrelated apps, including NoDisplay helpers.
    // Do not pin or relaunch an arbitrary entry just because its runner matches.
    let mut candidates = details.iter().filter(|d| exec_basename(&d.exec).is_some_and(|n| n.eq_ignore_ascii_case(exe_name)));
    let first = candidates.next()?;
    if id_stem(&first.id).eq_ignore_ascii_case(exe_name) { return Some(first); }
    if candidates.clone().next().is_none() { return Some(first); }
    candidates.find(|d| id_stem(&d.id).eq_ignore_ascii_case(exe_name))
}

type DetailsCache = Mutex<Option<(Instant, Arc<[AppDetails]>)>>;
static DETAILS: OnceLock<DetailsCache> = OnceLock::new();

pub(super) fn applications_changed() {
    if let Some(cache) = DETAILS.get() {
        *cache.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

/// The installed desktop entries, held for a minute so one refresh of the task list does not read every `.desktop` file.
fn cached_details() -> Arc<[AppDetails]> {
    let cell = DETAILS.get_or_init(|| Mutex::new(None));
    if let Some((at, list)) = cell.lock().unwrap_or_else(|p| p.into_inner()).as_ref()
        && at.elapsed() < Duration::from_secs(60)
    {
        return Arc::clone(list);
    }
    // installed_name also runs when the UI labels a button. Never hold the
    // cache lock while the listing worker walks the data folders.
    let list: Arc<[AppDetails]> = apps::details().unwrap_or_default().into();
    *cell.lock().unwrap_or_else(|p| p.into_inner()) = Some((Instant::now(), Arc::clone(&list)));
    list
}

// A recent app stores its desktop ID in the same field as an executable.
// Looking it up relative to the dock's working directory loses it on restart (#4875).
pub fn launch_exists(path: &Path) -> bool {
    if path.is_absolute() {
        return path.is_file();
    }
    desktop_installed(path, &cached_details())
}

fn desktop_installed(path: &Path, entries: &[AppDetails]) -> bool {
    path.to_str().is_some_and(|id| {
        icon_name(id) && id.ends_with(".desktop") && entries.iter().any(|a| a.id == id)
    })
}

// The window list has already read the installed names on its worker. Do not
// read the whole applications directory again to label each running button.
pub(super) fn installed_name(id: &str) -> Option<String> {
    let cache = DETAILS.get()?.lock().unwrap_or_else(|p| p.into_inner());
    cache.as_ref()?.1.iter().find(|app| app.id.eq_ignore_ascii_case(id)).map(|app| app.name.clone())
}

// The dock launches a system monitor by program, but its window is grouped
// under an installed desktop ID such as org.gnome.SystemMonitor (#4875).
pub(super) fn installed_program(id: &str, program: &str) -> bool {
    let Some(cache) = DETAILS.get() else { return false };
    let cached = cache.lock().unwrap_or_else(|p| p.into_inner());
    cached.as_ref().is_some_and(|(_, entries)| starts_program(entries, id, program))
}

fn starts_program(entries: &[AppDetails], id: &str, program: &str) -> bool {
    entries.iter().find(|app| app.id.eq_ignore_ascii_case(id))
        .and_then(|app| exec_basename(&app.exec)).is_some_and(|name| name == program)
}

fn standalone(info: &WindowIdentity<'_>) -> bool {
    [info.app_id, info.wm_class, info.wm_instance].into_iter().flatten().any(|id| id.eq_ignore_ascii_case(FILE_MANAGER))
}

pub(super) fn store_id(_exe: &Path) -> Option<String> {
    None
}

pub(super) fn repair_store_id(_exe: &Path) -> Option<String> {
    None
}

pub fn process_aumid(_pid: u32) -> Option<String> {
    None
}

pub fn running_groups() -> Vec<(String, Vec<Task>)> {
    running_groups_on(false)
}

/// Match the running windows to installed applications before grouping them.
pub fn running_groups_on(all_desktops: bool) -> Vec<(String, Vec<Task>)> {
    groups(crate::tasklist::tasks_on(all_desktops), &cached_details())
}

fn groups(mut tasks: Vec<Task>, details: &[AppDetails]) -> Vec<(String, Vec<Task>)> {
    for task in &mut tasks {
        let class = crate::tasklist::window_class(task.hwnd);
        let (wm_instance, wm_class) = match class {
            Some((i, c)) => (Some(i), Some(c)),
            None => (None, None),
        };
        let info = WindowIdentity {
            wm_instance: wm_instance.as_deref(),
            wm_class: wm_class.as_deref(),
            app_id: task.app_id.as_deref(),
            exe: task.exe.as_deref(),
        };
        if let Some(app) = match_desktop(details, &info) {
            // Task::group folds case for matching. The icon and relaunch
            // still need the actual filename (org.gnome.Calculator, #4875).
            task.app_id = Some(app.id.clone());
        } else if standalone(&info) {
            // A copy run from its folder has no installed desktop file. Use
            // our own executable, never a path supplied by a window title.
            task.app_id = Some(FILE_MANAGER.into());
            task.exe = std::env::current_exe().ok();
        }
    }
    crate::tasklist::grouped(tasks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::apps::AppDetails;
    use std::path::Path;

    fn app(id: &str, exec: &str, wm: Option<&str>) -> AppDetails {
        AppDetails { id: id.into(), name: id.trim_end_matches(".desktop").into(), exec: exec.into(), icon: String::new(), wm_class: wm.map(str::to_string) }
    }

    fn info<'a>(wm_class: Option<&'a str>, app_id: Option<&'a str>, exe: Option<&'a str>) -> WindowIdentity<'a> {
        WindowIdentity { wm_instance: None, wm_class, app_id, exe: exe.map(Path::new) }
    }

    #[test]
    fn a_system_monitors_launcher_can_have_a_different_name_from_its_program() {
        let apps = [app("org.gnome.SystemMonitor.desktop", "env LANG=C /usr/bin/gnome-system-monitor %U", None)];
        assert!(starts_program(&apps, "org.gnome.systemmonitor.desktop", "gnome-system-monitor"));
        assert!(!starts_program(&apps, "org.gnome.systemmonitor.desktop", "gnome-system"));
        assert!(!starts_program(&apps, "org.other.SystemMonitor.desktop", "gnome-system-monitor"));
    }

    #[test]
    fn recent_desktop_ids_must_still_be_installed_with_the_same_filename() {
        let entries = [app("org.example.Editor.desktop", "editor", None)];
        assert!(desktop_installed(Path::new("org.example.Editor.desktop"), &entries));
        for missing in ["org.example.editor.desktop", "org.example.Editor", "Removed.desktop", "../org.example.Editor.desktop"] {
            assert!(!desktop_installed(Path::new(missing), &entries));
        }
        assert!(!launch_exists(Path::new("/")));
        assert!(launch_exists(&std::env::current_exe().unwrap()));
    }

    #[test]
    fn startup_wm_class_and_window_class_match_before_the_program_name() {
        let apps = [app("bar.desktop", "/usr/bin/bar", None), app("foo.desktop", "/usr/bin/bar", Some("Foo"))];
        let found = match_desktop(&apps, &info(Some("foo"), None, Some("/usr/bin/bar"))).unwrap();
        assert_eq!(found.id, "foo.desktop");
        let by_stem = [app("org.gnome.Terminal.desktop", "/usr/bin/gnome-terminal", None)];
        assert_eq!(match_desktop(&by_stem, &info(Some("org.gnome.Terminal"), None, None)).unwrap().id, "org.gnome.Terminal.desktop");
    }

    #[test]
    fn a_quoted_program_or_a_launcher_with_env_keeps_its_pinned_name() {
        for exec in [r#""/opt/My Editor/editor" %U"#, "env LANG=C /opt/editor %F", "/usr/bin/env -u DISPLAY editor %f"] {
            let apps = [app("org.example.Editor.desktop", exec, None)];
            let window = info(None, None, Some("/opt/My Editor/editor"));
            assert_eq!(match_desktop(&apps, &window), Some(&apps[0]), "{exec}");
            assert!(match_desktop(&apps, &info(None, None, Some("/bin/env"))).is_none());
        }
    }

    #[test]
    fn shared_runners_do_not_pick_an_unrelated_application() {
        let apps = [app("chat.desktop", "sunbird chat", Some("Chat")), app("work.desktop", "sunbird work", Some("Work")),
            app("sunbird.desktop", "sunbird", None)];
        let w = info(None, None, Some("/opt/sunbird"));
        assert!(match_desktop(&apps[..2], &w).is_none());
        assert_eq!(match_desktop(&apps, &w).unwrap().id, "sunbird.desktop");
        assert_eq!(match_desktop(&apps, &info(None, Some("Work"), Some("/opt/sunbird"))).unwrap().id, "work.desktop");
    }

    #[test]
    fn running_icons_and_launchers_keep_the_installed_desktop_filename() {
        use crate::dock::model::{DockItem, IconSource, Launch, merge};
        let id = "org.gnome.Calculator.desktop";
        let task = Task {
            hwnd: 871, title: "Calculator".into(), pid: 5, exe: None,
            app_id: Some("org.gnome.calculator".into()), minimized: false, relaunch: None,
        };
        let groups = groups(vec![task], &[app(id, "gnome-calculator", None)]);
        assert_eq!(groups[0].0, "org.gnome.calculator.desktop");
        let items = merge(&[], groups, 871);
        let DockItem::App(button) = &items[0] else { panic!() };
        assert_eq!(button.icon, IconSource::Packaged(id.into()));
        assert_eq!(button.launch, Some(Launch::Exe { path: id.into(), args: String::new() }));
    }

    #[test]
    fn a_wayland_window_matches_its_class_unless_its_desktop_id_matches_directly() {
        let apps = [app("rustyfiles.desktop", "/usr/bin/rustyfiles", Some(FILE_MANAGER)),
            app("com.rustyfiles.linux.desktop", "other", None)];
        let wayland = info(None, Some(FILE_MANAGER), None);
        assert_eq!(match_desktop(&apps[..1], &wayland).unwrap().id, "rustyfiles.desktop");
        assert_eq!(match_desktop(&apps, &wayland).unwrap().id, "com.rustyfiles.linux.desktop");
        assert!(standalone(&wayland));
        assert!(standalone(&info(Some(FILE_MANAGER), None, None)));
        assert!(!standalone(&info(None, Some("com.rustyfiles.directlook"), None)));
    }

    #[test]
    fn wayland_app_id_exec_path_and_exec_basename_match_desktop_entries() {
        let apps = [app("org.gnome.Terminal.desktop", "/usr/bin/gnome-terminal-server", None), app("firefox.desktop", "/usr/bin/firefox %u", None)];
        assert_eq!(match_desktop(&apps, &info(None, Some("org.gnome.Terminal"), None)).unwrap().id, "org.gnome.Terminal.desktop");
        assert_eq!(match_desktop(&apps, &info(None, None, Some("/usr/bin/firefox"))).unwrap().id, "firefox.desktop");
        assert_eq!(match_desktop(&apps, &info(None, None, Some("/opt/firefox/firefox"))).unwrap().id, "firefox.desktop");
        assert_eq!(match_desktop(&apps, &info(Some("unknown"), Some("other.app"), Some("/usr/bin/other"))), None);
    }
}
