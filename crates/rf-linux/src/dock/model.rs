//! What the middle island shows and what a click on it does, on Linux.
//!
//! The pure decisions are the same as the Windows model's: pinned apps, running groups and places merge in the same order, and a
//! click starts, raises or minimises by the same rule. Linux has no Windows taskbar pins, AppUserModelIDs or shell icons, so the
//! platform-specific icon/name lookups are replaced with desktop-entry values.

use std::path::{Path, PathBuf};

use crate::tasklist::{Relaunch, Task};

/// How to start an app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Launch {
    /// Open this shortcut (`.lnk`/`.desktop`) like the desktop does.
    Link(PathBuf),
    /// Start this program.
    Exe { path: PathBuf, args: String },
    /// A packaged (Store) app by its AppUserModelID; on Linux, a `.desktop` entry id until the pin is resolved.
    Packaged(String),
}

impl Launch {
    /// The file on disk this app is started from: the shortcut or the program. `None` for a packaged app or a bare desktop id.
    pub fn file(&self) -> Option<&std::path::Path> {
        match self {
            Launch::Link(p) | Launch::Exe { path: p, .. } => Some(p),
            Launch::Packaged(_) => None,
        }
    }
}

/// Where an app's icon comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IconSource {
    /// A program, a document or a folder on disk.
    File(PathBuf),
    /// An icon stored in a file at an index (a Windows shortcut's icon location; kept for API compatibility).
    Resource { file: PathBuf, index: i32 },
    /// A packaged app by its AppUserModelID; on Linux, a `.desktop` entry id (or icon theme name when no entry exists).
    Packaged(String),
    /// A desktop place or icon theme name (`user-trash`, `folder-download`); shell parsing names on Windows.
    Shell(String),
    /// The icon a running window has set itself.
    Window(isize),
}

/// An app pinned to the dock's own list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinnedApp {
    pub name: String,
    pub aumid: Option<String>,
    pub exe: Option<String>,
    pub launch: Launch,
    pub icon: IconSource,
}

/// A place the dock links to after the apps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    RecycleBin,
    Downloads,
    TaskManager,
}

/// The ordinary user-trash icon stays the fallback in themes without a full bin.
pub fn recycle_bin_icon(full: bool) -> Option<IconSource> {
    full.then(|| IconSource::Shell("user-trash-full".into()))
}

// A minimal desktop may have no user-dirs.dirs. Prefer the user's actual
// download folder, then ~/Downloads if present. Never create a folder on click.
fn downloads(configured: Option<PathBuf>, home: Option<PathBuf>, exists: impl Fn(&Path) -> bool) -> PathBuf {
    if let Some(path) = configured.filter(|p| p.is_absolute() && exists(p)) {
        return path;
    }
    let Some(home) = home else { return PathBuf::from("/") };
    let folder = home.join("Downloads");
    if exists(&folder) { folder } else { home }
}

impl Place {
    /// The icon source the dock asks for.
    pub fn icon_source(self) -> IconSource {
        match self {
            Place::RecycleBin => IconSource::Shell("user-trash".into()),
            Place::Downloads => IconSource::Shell("folder-download".into()),
            Place::TaskManager => IconSource::Shell("utilities-system-monitor".into()),
        }
    }

    /// The argument rustyfiles opens the place with.
    pub fn open_argument(self) -> String {
        match self {
            Place::RecycleBin => "shell:RecycleBinFolder".into(),
            Place::Downloads => downloads(dirs::download_dir(), dirs::home_dir(), Path::is_dir).to_string_lossy().into_owned(),
            Place::TaskManager => "taskmgr".into(),
        }
    }
}

/// One app in the dock, pinned or only running.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DockApp {
    pub key: String,
    pub name: String,
    pub pinned: bool,
    pub launch: Option<Launch>,
    pub icon: IconSource,
    pub windows: Vec<isize>,
    pub active: bool,
}

impl DockApp {
    pub fn running(&self) -> bool {
        !self.windows.is_empty()
    }

    /// Everything its icon can come from, best first: the icon the app was given, its windows' icons, then the package icon.
    pub fn icon_chain(&self) -> Vec<IconSource> {
        let mut chain = vec![self.icon.clone()];
        for &w in self.windows.iter().take(3) {
            let src = IconSource::Window(w);
            if !chain.contains(&src) {
                chain.push(src);
            }
        }
        if looks_packaged(&self.key) && !chain.iter().any(|s| matches!(s, IconSource::Packaged(_))) {
            chain.push(IconSource::Packaged(self.key.clone()));
        }
        chain
    }
}

/// An item of the middle island, left to right.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DockItem {
    App(DockApp),
    Separator,
    Place(Place),
}

#[path = "../../../rf-win/src/dock/click.rs"]
mod click;
pub use click::{ClickAction, IconMiddleClick, click_action, icon_middle_click, middle_click_action};

// An idle pin needs the group's key too. Two launchers called "Editor"
// must not share the same icon cache or swap places on launch (#4875).
fn desktop_key(pin: &PinnedApp) -> Option<String> {
    let id = match &pin.launch {
        Launch::Exe { path, .. } => path.to_str(),
        Launch::Packaged(id) => Some(id.as_str()),
        Launch::Link(_) => None,
    }?;
    super::ownpins::is_desktop_id(std::path::Path::new(id)).then(|| id.to_lowercase())
}

/// Whether a pinned app is the same app as a running group.
pub fn pin_matches(pin: &PinnedApp, group: &str, tasks: &[Task]) -> bool {
    if let Some(id) = &pin.aumid
        && id == group
    {
        return true;
    }
    if let Some(id) = desktop_key(pin)
        && group.to_lowercase() == id
    {
        return true;
    }
    let pin_publisher = pin.aumid.as_deref().and_then(|id| id.split_once('!').and_then(|(family, _)| family.rsplit_once('_').map(|(_, pubid)| pubid)));
    let group_publisher = group.split_once('!').and_then(|(family, _)| family.rsplit_once('_').map(|(_, pubid)| pubid));
    let same_publisher = pin_publisher.is_some()
        && pin_publisher == group_publisher
        && pin_publisher != Some("8wekyb3d8bbwe")
        && pin.aumid.as_deref().is_some_and(looks_packaged)
        && looks_packaged(group);
    if same_publisher
        && pin.exe.is_some()
        && pin.exe.as_deref() == tasks.first().and_then(|t| t.exe.as_deref()).map(|p| p.to_string_lossy().to_lowercase()).as_deref()
    {
        return true;
    }
    let firefox = pin.exe.as_deref().is_some_and(|exe| exe.ends_with("\\firefox.exe") || exe.ends_with("/firefox.exe"))
        || tasks.iter().any(|t| t.exe.as_deref().and_then(|exe| exe.file_name()).is_some_and(|name| name.eq_ignore_ascii_case("firefox.exe")));
    let firefox_site = firefox && (is_uuid(group) || pin.aumid.as_deref().is_some_and(is_uuid));
    if firefox_site
        || is_web_app(group)
        || (looks_packaged(group) && !same_publisher)
        || pin.aumid.as_deref().is_some_and(|id| is_web_app(id) || (looks_packaged(id) && !same_publisher))
    {
        return false;
    }
    if let Some(exe) = &pin.exe {
        if exe == group {
            return true;
        }
        let same = |p: &Path| p.to_string_lossy().to_lowercase() == *exe;
        return tasks
            .iter()
            .any(|t| t.exe.as_deref().is_some_and(same) || t.relaunch.as_ref().is_some_and(|r| same(&r.program)));
    }
    false
}

/// Whether an AppUserModelID (lower case) is a browser site window.
pub fn is_web_app(aumid: &str) -> bool {
    aumid.contains("._crx_") || aumid.contains(":taskbartab")
}

/// Whether the text is a UUID in its plain hyphenated form.
pub(super) fn is_uuid(text: &str) -> bool {
    let mut parts = text.split('-');
    [8, 4, 4, 4, 12]
        .into_iter()
        .all(|len| parts.next().is_some_and(|part| part.len() == len && part.bytes().all(|byte| byte.is_ascii_hexdigit())))
        && parts.next().is_none()
}

/// Whether the AppUserModelID of a packaged app looks like `Package.Name_publisherid!AppId`.
pub fn looks_packaged(aumid: &str) -> bool {
    let Some((family, app)) = aumid.split_once('!') else { return false };
    !app.is_empty() && family.contains('_') && !aumid.contains(char::is_whitespace) && !aumid.contains(['\\', '/', ':'])
}

/// What an app's jump list and its names are looked up by.
pub fn jump_identity(app: &DockApp) -> (Option<String>, Option<PathBuf>) {
    let aumid = match &app.launch {
        Some(Launch::Packaged(id)) => Some(id.clone()),
        _ if looks_packaged(&app.key) => Some(app.key.clone()),
        _ => None,
    };
    let exe = match &app.launch {
        Some(Launch::Exe { path, .. }) => Some(path.clone()),
        _ => match &app.icon {
            IconSource::File(p) if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) => Some(p.clone()),
            _ => None,
        },
    };
    (aumid, exe)
}

/// A name for a running app that has no pin to take it from.
pub fn fallback_name(tasks: &[Task]) -> String {
    let t = tasks.first();
    if let Some(name) = t.and_then(|t| t.relaunch.as_ref()).and_then(|r| r.name.clone()) {
        return name;
    }
    if let Some(id) = t.and_then(|t| t.app_id.as_deref()) {
        if id == super::identity::FILE_MANAGER { return "rustyfiles".into() }
        if let Some(name) = super::identity::installed_name(id) { return name }
    }
    let program = t.and_then(|t| t.relaunch.as_ref().map(|r| &r.program).or(t.exe.as_ref()));
    if let Some(stem) = program.and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().into_owned()) {
        let mut c = stem.chars();
        return match c.next() {
            Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
            None => stem,
        };
    }
    if let Some(t) = t {
        if !t.title.is_empty() {
            return t.title.clone();
        }
        if let Some(id) = &t.app_id {
            return id.clone();
        }
    }
    String::new()
}

fn running_icon(first: Option<&Relaunch>, exe: Option<&PathBuf>, hwnd: isize) -> IconSource {
    if let Some(r) = first {
        return IconSource::File(r.program.clone());
    }
    match exe {
        Some(exe) => IconSource::File(exe.clone()),
        None => IconSource::Window(hwnd),
    }
}

/// The app for a running group.
fn running_app_with(group: &str, tasks: &[Task], foreground: isize) -> DockApp {
    let first = &tasks[0];
    let active = foreground != 0 && tasks.iter().any(|t| t.hwnd == foreground && !t.minimized);
    let windows: Vec<isize> = tasks.iter().map(|t| t.hwnd).collect();
    // The icon's menu and middle-click take the first window, too (#4875).
    let windows = crate::switcher::mru::last_used_first(&windows);
    // A client can name its theme icon. Never interpret its app id as a path or invent a launch command (#4875).
    let app_id = first.app_id.as_deref().filter(|id| super::identity::icon_name(id));
    let desktop_id = app_id.filter(|id| id.to_lowercase().ends_with(".desktop"));
    let by_id = app_id.filter(|id| looks_packaged(id) || is_web_app(&id.to_lowercase()));
    let again = first.relaunch.as_ref();
    let launch = match (desktop_id, by_id, again, &first.exe) {
        (Some(id), _, _, _) => Some(Launch::Exe { path: PathBuf::from(id), args: String::new() }),
        (None, Some(id), _, _) => Some(Launch::Packaged(id.to_string())),
        (None, None, Some(r), _) => Some(Launch::Exe { path: r.program.clone(), args: r.args.clone() }),
        (None, None, None, Some(exe)) => Some(Launch::Exe { path: exe.clone(), args: String::new() }),
        (None, None, None, None) => None,
    };
    let icon = match app_id {
        Some(_) if group == super::identity::FILE_MANAGER => IconSource::Packaged(crate::default_fm::DESKTOP_ID.into()),
        Some(id) if desktop_id.is_some() || by_id.is_some() || (again.is_none() && first.exe.is_none()) => IconSource::Packaged(id.to_string()),
        _ => running_icon(again, first.exe.as_ref(), first.hwnd),
    };
    DockApp { key: group.to_string(), name: fallback_name(tasks), pinned: false, launch, icon, active, windows }
}

/// The middle island's items: pins in their order (with matching running groups), then unpinned running groups, then the places.
pub fn merge(pins: &[PinnedApp], groups: Vec<(String, Vec<Task>)>, foreground: isize) -> Vec<DockItem> {
    let mut groups: Vec<Option<(String, Vec<Task>)>> = groups.into_iter().filter(|(_, t)| !t.is_empty()).map(Some).collect();
    let mut items = Vec::new();
    for pin in pins {
        let hit = groups.iter().position(|g| g.as_ref().is_some_and(|(k, t)| pin_matches(pin, k, t)));
        let (key, windows, active) = match hit {
            Some(i) => {
                let (k, t) = groups[i].take().unwrap_or_default();
                if t.is_empty() {
                    (k, Vec::new(), false)
                } else {
                    let app = running_app_with(&k, &t, foreground);
                    (k, app.windows, app.active)
                }
            }
            None => (
                pin.aumid.clone().or_else(|| desktop_key(pin)).or_else(|| pin.exe.clone()).unwrap_or_else(|| pin.name.to_lowercase()),
                Vec::new(),
                false,
            ),
        };
        items.push(DockItem::App(DockApp {
            key,
            name: pin.name.clone(),
            pinned: true,
            launch: Some(pin.launch.clone()),
            icon: pin.icon.clone(),
            windows,
            active,
        }));
    }
    for (k, t) in groups.into_iter().flatten() {
        let app = running_app_with(&k, &t, foreground);
        items.push(DockItem::App(app));
    }
    items.push(DockItem::Separator);
    items.push(DockItem::Place(Place::RecycleBin));
    items.push(DockItem::Place(Place::Downloads));
    drop_lone_separator(&mut items);
    items
}

/// Which of the middle island's places are hidden.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HiddenPlaces {
    pub recycle_bin: bool,
    pub downloads: bool,
}

impl HiddenPlaces {
    pub const NONE: Self = Self { recycle_bin: false, downloads: false };
    pub const ALL: Self = Self { recycle_bin: true, downloads: true };

    pub fn hides(self, place: Place) -> bool {
        match place {
            Place::RecycleBin => self.recycle_bin,
            Place::Downloads => self.downloads,
            Place::TaskManager => false,
        }
    }
}

/// Match the same names and desktop IDs in the running, pinned and recent rows (#4875).
pub fn ignored_apps(ignored: &str) -> impl Fn(&DockApp) -> bool {
    let ignored: Vec<String> = ignored.split([',', ';']).map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect();
    move |a: &DockApp| {
        if ignored.is_empty() { return false }
        let file = match &a.launch {
            Some(Launch::Exe { path, .. }) => path.file_name().map(|n| n.to_string_lossy().to_lowercase()),
            Some(Launch::Link(path)) => path.file_stem().map(|n| n.to_string_lossy().to_lowercase()),
            _ => None,
        };
        let name = a.name.to_lowercase();
        ignored.iter().any(|i| {
            let matches_id = |id: &str| id == i || id.strip_suffix(".desktop") == Some(i.as_str());
            *i == name
                || matches_id(&a.key)
                || i.strip_suffix(".exe") == Some(name.as_str())
                || file.as_deref().is_some_and(|f| matches_id(f) || f.strip_suffix(".exe") == Some(i.as_str()))
                || a.key.ends_with(&format!("\\{i}"))
                || a.key.ends_with(&format!("/{i}"))
                || a.key.ends_with(&format!("\\{i}.exe"))
                || a.key.ends_with(&format!("/{i}.exe"))
        })
    }
}

/// The middle island's items as the user wants them: hidden places, ignored apps, optional Task Manager and divider.
pub fn shape(items: Vec<DockItem>, hidden_places: HiddenPlaces, ignored: &str, divider: bool, show_task_manager: bool) -> Vec<DockItem> {
    let is_ignored = ignored_apps(ignored);
    let mut out: Vec<DockItem> = items
        .into_iter()
        .filter(|i| match i {
            DockItem::Place(p) => !hidden_places.hides(*p),
            DockItem::App(a) => !is_ignored(a),
            DockItem::Separator => true,
        })
        .collect();
    if !out.iter().any(|i| matches!(i, DockItem::Place(_))) {
        while matches!(out.last(), Some(DockItem::Separator)) {
            out.pop();
        }
    }
    if show_task_manager && !out.iter().any(|i| matches!(i, DockItem::Place(Place::TaskManager))) {
        if !out.is_empty() && !out.iter().any(|i| matches!(i, DockItem::Place(_))) && !matches!(out.last(), Some(DockItem::Separator)) {
            out.push(DockItem::Separator);
        }
        out.push(DockItem::Place(Place::TaskManager));
    }
    drop_lone_separator(&mut out);
    if divider {
        let last_pinned = out.iter().rposition(|i| matches!(i, DockItem::App(a) if a.pinned));
        let first_running = out.iter().position(|i| matches!(i, DockItem::App(a) if !a.pinned));
        if let (Some(lp), Some(fr)) = (last_pinned, first_running)
            && fr == lp + 1
        {
            out.insert(fr, DockItem::Separator);
        }
    }
    out
}

/// The running Task Manager stands where its place stands (`Settings::dock_show_task_manager`): the place only starts it, so while its
/// window was open the island had two icons of it, the place and the running app. One the user pinned keeps its pin.
pub fn task_manager_in_its_place(items: &mut Vec<DockItem>, program: &str) {
    if !items.iter().any(|i| matches!(i, DockItem::Place(Place::TaskManager))) {
        return;
    }
    let is_it = |a: &DockApp| match &a.launch {
        Some(Launch::Exe { path, .. }) => path.file_name().and_then(|n| n.to_str()).is_some_and(|name| {
            name == program || name.ends_with(".desktop") && super::identity::installed_program(name, program)
        }),
        Some(Launch::Packaged(id)) => super::identity::installed_program(id, program),
        _ => false,
    };
    let mut open = None;
    items.retain(|i| match i {
        DockItem::App(a) if !a.pinned && is_it(a) => {
            if open.is_none() && a.running() {
                open = Some(i.clone());
            }
            false
        }
        _ => true,
    });
    items.dedup_by(|b, a| matches!(a, DockItem::Separator) && matches!(b, DockItem::Separator));
    if matches!(items.first(), Some(DockItem::Separator)) {
        items.remove(0);
    }
    if let (Some(app), Some(at)) = (open, items.iter().position(|i| matches!(i, DockItem::Place(Place::TaskManager)))) {
        items[at] = app;
    }
}

pub fn drop_lone_separator(items: &mut Vec<DockItem>) {
    if !items.iter().any(|i| matches!(i, DockItem::App(_))) {
        items.retain(|i| !matches!(i, DockItem::Separator));
    }
}

/// Puts the running groups in the order they were first seen in.
pub fn keep_order(seen: &mut Vec<String>, groups: Vec<(String, Vec<Task>)>) -> Vec<(String, Vec<Task>)> {
    seen.retain(|k| groups.iter().any(|(g, t)| g == k && !t.is_empty()));
    for (k, t) in &groups {
        if !t.is_empty() && !seen.contains(k) {
            seen.push(k.clone());
        }
    }
    let place = |k: &str| seen.iter().position(|s| s == k).unwrap_or(usize::MAX);
    let mut groups = groups;
    groups.sort_by_key(|(k, _)| place(k));
    groups
}

/// The `hover` slots of an item list.
pub fn slots(items: &[DockItem]) -> Vec<super::hover::Slot> {
    items.iter().map(|i| if matches!(i, DockItem::Separator) { super::hover::Slot::Separator } else { super::hover::Slot::Icon }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downloads_opens_an_existing_folder_with_or_without_an_xdg_entry() {
        let home = || Some(PathBuf::from("/home/test"));
        let both = |path: &Path| path == Path::new("/media/Downloads") || path == Path::new("/home/test/Downloads");
        assert_eq!(downloads(Some("/media/Downloads".into()), home(), both), Path::new("/media/Downloads"));
        assert_eq!(downloads(Some("/mnt/offline".into()), home(), both), Path::new("/home/test/Downloads"));
        assert_eq!(downloads(None, home(), both), Path::new("/home/test/Downloads"));
        assert_eq!(downloads(None, home(), |_| false), Path::new("/home/test"));
    }

    #[test]
    fn click_actions_follow_the_foreground_window() {
        assert_eq!(click_action(&[], 0, false, false), ClickAction::Start);
        assert_eq!(click_action(&[10], 10, false, false), ClickAction::Minimize(10));
        assert_eq!(click_action(&[10], 10, true, false), ClickAction::Raise(10));
        assert_eq!(click_action(&[10], 0, false, false), ClickAction::Raise(10));
        assert_eq!(click_action(&[10, 11, 12], 10, false, true), ClickAction::Raise(12));
        assert_eq!(click_action(&[12, 10, 11], 12, false, true), ClickAction::Raise(11));
        assert_eq!(click_action(&[10, 11, 12], 10, false, false), ClickAction::Minimize(10));
        assert_eq!(click_action(&[10], 10, false, true), ClickAction::Minimize(10));
    }

    #[test]
    fn a_group_keeps_its_last_window_first_after_it_is_minimized() {
        let task = |hwnd, minimized| Task {
            hwnd, title: String::new(), pid: 5, exe: None, app_id: Some("editor".into()),
            minimized, relaunch: None,
        };
        crate::switcher::mru::used(310002);
        crate::switcher::mru::used(310003);
        let app = running_app_with("editor", &[task(310001, false), task(310002, true)], 310003);
        assert_eq!(app.windows, [310002, 310001]);
        assert_eq!(click_action(&app.windows, 310003, false, false), ClickAction::Raise(310002));
    }

    #[test]
    fn hidden_places_are_left_out_of_the_island() {
        let items = vec![DockItem::Separator, DockItem::Place(Place::RecycleBin), DockItem::Place(Place::Downloads)];
        let hidden = HiddenPlaces { recycle_bin: true, ..HiddenPlaces::default() };
        assert_eq!(shape(items, hidden, "", false, false), vec![DockItem::Place(Place::Downloads)]);
    }

    #[test]
    fn one_desktop_id_can_be_hidden_even_when_the_display_names_match() {
        let pins = ["org.one.Editor.desktop", "org.two.Editor.desktop"].map(|id| {
            super::super::pins::pin_from_desktop_entry(&crate::apps::App { name: "Editor".into(), id: id.into() })
        });
        let shown = |ignored| shape(merge(&pins, Vec::new(), 0), HiddenPlaces::ALL, ignored, false, false);
        for id in ["org.one.Editor", "Other, org.one.Editor.desktop", " ; ORG.ONE.EDITOR "] {
            assert!(matches!(&shown(id)[..], [DockItem::App(a)] if a.key == "org.two.editor.desktop"));
        }
        assert!(shown("editor").is_empty());
        assert_eq!(shown("editor2").len(), 2);
    }

    #[test]
    fn a_running_system_monitor_uses_its_place_and_leaves_other_apps_alone() {
        let task = |hwnd, name: &str| Task {
            hwnd, title: name.into(), pid: 7, exe: Some(PathBuf::from(name)), app_id: None, minimized: false, relaunch: None,
        };
        let apps = vec![("monitor".into(), vec![task(81, "monitor")]), ("monitor-helper".into(), vec![task(82, "monitor-helper")])];
        let mut items = shape(merge(&[], apps, 81), HiddenPlaces::NONE, "", false, true);
        task_manager_in_its_place(&mut items, "monitor");
        assert!(matches!(items.last(), Some(DockItem::App(app)) if app.windows == [81] && app.active));
        assert!(matches!(items.first(), Some(DockItem::App(app)) if app.windows == [82]));
        assert_eq!(items.iter().filter(|item| matches!(item, DockItem::App(_))).count(), 2);
    }

    #[test]
    fn pins_with_the_same_name_keep_their_own_icon_and_place_on_launch() {
        let pins = ["org.one.Editor.desktop", "org.two.Editor.desktop"].map(|id| {
            super::super::pins::pin_from_desktop_entry(&crate::apps::App { name: "Editor".into(), id: id.into() })
        });
        let items = merge(&pins, Vec::new(), 0);
        let keys: Vec<_> = items.iter().filter_map(|i| match i {
            DockItem::App(app) => Some(app.key.as_str()),
            _ => None,
        }).collect();
        assert_eq!(keys, ["org.one.editor.desktop", "org.two.editor.desktop"]);
    }

    #[test]
    fn a_desktop_id_pin_meets_the_running_group_of_its_windows() {
        let task = Task { hwnd: 7, title: "RF Dock Test".into(), pid: 10, exe: None, app_id: Some("rf-dock-test.desktop".into()), minimized: false, relaunch: None };
        let pin = PinnedApp {
            name: "RF Dock Test".into(),
            aumid: None,
            exe: None,
            launch: Launch::Exe { path: PathBuf::from("rf-dock-test.desktop"), args: String::new() },
            icon: IconSource::Packaged("rf-dock-test.desktop".into()),
        };
        assert!(pin_matches(&pin, "rf-dock-test.desktop", std::slice::from_ref(&task)));
        assert!(!pin_matches(&pin, "other.desktop", std::slice::from_ref(&task)));
        let items = merge(&[pin.clone()], vec![("rf-dock-test.desktop".into(), vec![task.clone()])], 7);
        let DockItem::App(app) = &items[0] else { panic!() };
        assert!(app.pinned && app.active);
        assert_eq!(app.windows, vec![7]);
        assert_eq!(app.name, "RF Dock Test");
        assert_eq!(app.launch.as_ref(), Some(&pin.launch));
        assert_eq!(app.icon, pin.icon);
    }

    #[test]
    fn an_unpinned_desktop_window_starts_and_icons_from_its_desktop_id() {
        let task = Task { hwnd: 9, title: "Test Window".into(), pid: 10, exe: None, app_id: Some("rf-dock-test.desktop".into()), minimized: false, relaunch: None };
        let items = merge(&[], vec![("rf-dock-test.desktop".into(), vec![task])], 0);
        let DockItem::App(app) = &items[0] else { panic!() };
        assert_eq!(app.launch, Some(Launch::Exe { path: PathBuf::from("rf-dock-test.desktop"), args: String::new() }));
        assert_eq!(app.icon, IconSource::Packaged("rf-dock-test.desktop".into()));
    }

    #[test]
    fn a_standalone_file_manager_can_be_pinned_regardless_of_the_folder_title() {
        let id = super::super::identity::FILE_MANAGER;
        let file = PathBuf::from("/opt/Rusty Files/rustyfiles");
        let mut task = Task { hwnd: 5, title: "Downloads".into(), pid: 10, exe: Some(file.clone()), app_id: Some(id.into()), minimized: false, relaunch: None };
        let app = running_app_with(id, std::slice::from_ref(&task), 5);
        assert_eq!(app.name, "rustyfiles");
        assert_eq!(app.icon, IconSource::Packaged(crate::default_fm::DESKTOP_ID.into()));
        assert_eq!(app.launch, Some(Launch::Exe { path: file, args: String::new() }));
        let pin = super::super::ownpins::pin_from_app(&app).unwrap();
        assert_eq!(pin.aumid.as_deref(), Some(id));
        task.title = "Another folder".into();
        assert_eq!(running_app_with(id, &[task], 5).name, app.name);
    }

    #[test]
    fn a_window_cannot_turn_an_arbitrary_path_into_a_launcher_or_icon() {
        for id in ["/tmp/other.desktop", "/tmp/icon.png", "../other", r"..\other.desktop", ".", "..", " ", "bad\0id"] {
            let task = Task { hwnd: 5, title: "Other".into(), pid: 0, exe: None, app_id: Some(id.into()), minimized: false, relaunch: None };
            let app = running_app_with(id, &[task], 5);
            assert!(app.launch.is_none(), "{id:?}");
            assert_eq!(app.icon, IconSource::Window(5), "{id:?}");
        }
    }

    #[test]
    fn packing_a_wide_id_needs_an_app_id_and_a_family() {
        assert!(looks_packaged("spotifyab.spotifymusic_zpdnekdrzrea0!spotify"));
        assert!(!looks_packaged("firefox.desktop"));
    }
}
