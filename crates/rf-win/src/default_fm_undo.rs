//! The undoing half of the default file manager (`default_fm`): the keys it writes and `disable`, which takes them away again. Its
//! own file, with nothing but the registry crate, so that the Store edition's launcher (crates/rf-launcher, `rustyfiles-open`) can
//! compile it in and undo the registration after the package is gone: an MSIX uninstall runs none of our code, and a folder verb
//! left pointing at a removed program leaves Windows unable to open any folder (notes/design/2026-12-16-store-uninstall-safety.md).

use windows_registry::CURRENT_USER;

pub const CLASSES: &str = r"Software\Classes";
pub const WIN_E_CLSID: &str = r"CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}";
/// The Recycle Bin and This PC classes. Their desktop icons run the open verb (issue 2577).
pub const RECYCLE_BIN_CLSID: &str = r"CLSID\{645FF040-5081-101B-9F08-00AA002F954E}";
pub const THIS_PC_CLSID: &str = r"CLSID\{20D04FE0-3AEA-1069-A2D8-08002B30309D}";
/// Shell classes whose open verb points at rustyfiles with a fixed shell name. The app maps
/// each name to its own view.
pub const SHELL_CLASS_VERBS: [(&str, &str); 4] = [
    (RECYCLE_BIN_CLSID, "shell:RecycleBinFolder"),
    (THIS_PC_CLSID, "shell:MyComputerFolder"),
    (r"CLSID\{031E4825-7B94-4DC3-B131-E946B44C8DD5}", "shell:Libraries"),
    (r"CLSID\{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}", "shell:NetworkPlacesFolder"),
];
pub const SHELL_PATH_CLASSES: [&str; 1] = ["LibraryFolder"];
pub const FOLDER_VERBS: [&str; 4] = [r"Directory\shell\open", r"Drive\shell\open", r"Folder\shell\open", r"Folder\shell\explore"];
/// zip (CompressedFolder) and 7z, rar, tar, gz… (ArchiveFolder): their `open` verbs. Earlier
/// versions pointed these at rustyfiles; no more: "Open with" then merged Windows' own handler
/// ("File Explorer") with ours into one entry with Explorer's name. Ours are removed.
pub const ARCHIVE_VERBS: [&str; 2] = [r"CompressedFolder\shell\open", r"ArchiveFolder\shell\open"];

/// Archive types rustyfiles browses, offered in Windows' Default apps and "Open with". Which
/// app opens them is the user's choice (Windows keeps it signed; no program may set it).
/// (Windows types a file by its last extension: a `.tar.gz` is a `.gz` to it.)
pub const ARCHIVE_EXTS: [&str; 13] = [".zip", ".7z", ".rar", ".tar", ".tgz", ".txz", ".tzst", ".tbz2", ".tbz", ".gz", ".bz2", ".xz", ".zst"];
pub const PROGID: &str = "rustyfiles.Archive";
/// Name under RegisteredApplications (`ms-settings:defaultapps?registeredAppUser=rustyfiles`).
pub const APP_NAME: &str = "rustyfiles";

/// `Software` for `Software\Classes` (tests use a scratch root).
pub fn software_root(classes_root: &str) -> &str {
    classes_root.strip_suffix(r"\Classes").unwrap_or(classes_root)
}

pub fn unregister_app(classes_root: &str) {
    let Ok(base) = CURRENT_USER.create(classes_root) else { return };
    let _ = base.remove_tree(PROGID);
    for e in ARCHIVE_EXTS {
        // (`open` is read-only in windows-registry, so removing a value through it failed silently: issue 2194)
        if let Ok(k) = base.options().read().write().open(format!(r"{e}\OpenWithProgids")) {
            let _ = k.remove_value(PROGID);
        }
    }
    let root = software_root(classes_root);
    // Another edition may still need its folder-handler backup (issue 2273).
    let _ = CURRENT_USER.remove_tree(format!(r"{root}\rustyfiles\Capabilities"));
    remove_empty_key(&format!(r"{root}\rustyfiles"));
    if let Ok(k) = CURRENT_USER.options().read().write().open(format!(r"{root}\RegisteredApplications")) {
        let _ = k.remove_value(APP_NAME);
    }
}

fn remove_empty_key(path: &str) {
    let empty = CURRENT_USER.open(path).is_ok_and(|key| {
        key.keys().is_ok_and(|mut keys| keys.next().is_none()) && key.values().is_ok_and(|mut values| values.next().is_none())
    });
    if empty {
        let _ = CURRENT_USER.remove_tree(path);
    }
}

pub fn verb_command(classes_root: &str, verb: &str) -> Option<String> {
    CURRENT_USER.open(format!(r"{classes_root}\{verb}\command")).and_then(|k| k.get_string("")).ok()
}

pub fn ours(classes_root: &str, verb: &str) -> bool {
    verb_command(classes_root, verb).is_some_and(|v| v.to_lowercase().contains("rustyfiles"))
}

/// "Open in rustyfiles" in File Explorer's right-click menu, for those who keep Explorer (Discord, 2026-12-28): a command of our own
/// beside the others, on a folder, on a drive and on the empty room of a folder. Never `open`: it changes nothing about what a double
/// click does. Off until the user asks for it in Settings; the keys themselves say whether it is on.
pub const MENU_VERB: &str = "rustyfiles.open";
pub const MENU_CLASSES: [&str; 3] = ["Directory", "Drive", r"Directory\Background"];

/// Whether the entry is there.
pub fn menu_entry_on(classes_root: &str) -> bool {
    verb_command(classes_root, &format!(r"Directory\shell\{MENU_VERB}")).is_some()
}

pub fn remove_menu_entry(classes_root: &str) {
    // (not `create`: nothing is made in order to take something away)
    let Ok(base) = CURRENT_USER.options().read().write().open(classes_root) else { return };
    for class in MENU_CLASSES {
        let _ = base.remove_tree(format!(r"{class}\shell\{MENU_VERB}"));
    }
}

/// Our old archive verb overrides go (another app's own ones stay).
pub fn remove_archive_verbs(classes_root: &str) -> bool {
    let Ok(base) = CURRENT_USER.create(classes_root) else { return false };
    let mut removed = false;
    for v in ARCHIVE_VERBS {
        if ours(classes_root, v) {
            removed |= base.remove_tree(v).is_ok();
        }
    }
    removed
}

/// The classes another program's handler is looked for in, and what the backup calls each one's two values. `Directory` is a
/// folder on a disk; `Drive` is a drive itself, and a program that registers for folders registers for it too (Discord, 2026-12-18:
/// File Pilot's `Drive\shell\open` stayed after `Directory` had been taken over (`default_fm::take_over_folders`), so `D:` and the folders programs open through it
/// still went to an exe that was gone).
pub const HANDLER_CLASSES: [(&str, &str, &str, &str); 2] =
    [("Directory", "ShellDefault", "OpenCommand", "Saved"), ("Drive", "DriveShellDefault", "DriveOpenCommand", "DriveSaved")];

/// Where the other handler's values are kept while ours stand in their place (see [`take_over_folders`]).
pub fn backup_key(classes_root: &str) -> String {
    format!(r"{}\rustyfiles\FolderHandlerBackup", software_root(classes_root))
}

/// The program a command line starts: the quoted first part, or up to the first space; `%VARIABLES%` in it are expanded.
pub fn program_of(command: &str) -> Option<std::path::PathBuf> {
    let c = command.trim();
    let p = match c.strip_prefix('"') {
        Some(rest) => rest.split('"').next()?,
        None => c.split(' ').next()?,
    };
    (!p.is_empty()).then(|| expand_vars(p).into())
}

/// `%NAME%` replaced by the environment variable's value; a name with no value is left as it is. Std only (see the module).
fn expand_vars(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        let Some(len) = rest[start + 1..].find('%') else { break };
        let name = &rest[start + 1..start + 1 + len];
        out.push_str(&rest[..start]);
        match std::env::var(name) {
            Ok(v) if !name.is_empty() => out.push_str(&v),
            _ => out.push_str(&rest[start..start + len + 2]),
        }
        rest = &rest[start + len + 2..];
    }
    out.push_str(rest);
    out
}

/// Whether the program a saved folder command starts is still there. A command whose program is not a full path (`explorer.exe`)
/// cannot be told and counts as there.
pub fn command_still_works(command: &str) -> bool {
    match program_of(command) {
        Some(p) if p.is_absolute() => p.exists(),
        Some(_) => true,
        None => false,
    }
}

/// Restores the saved folder handlers, or removes our entries when the backup is missing (issue 2273).
///
/// Only a handler whose program is still on the disk is put back. The other file manager is often uninstalled while ours stands in
/// its place, and its values put back then made Windows start a program that is gone for every folder: Explorer's windows failed
/// and the user had to edit the registry (issue 4454). With the program gone, our values go and Windows' own folder handling takes
/// over, as when there was nothing to give back.
pub fn give_back_folders(classes_root: &str) {
    give_back_folders_matching(classes_root, &|command| command.to_lowercase().contains("rustyfiles"));
}

fn give_back_folders_matching(classes_root: &str, belongs_to: &impl Fn(&str) -> bool) {
    let backup = CURRENT_USER.options().read().write().open(backup_key(classes_root)).ok();
    // (each class that was taken over, `Directory` and `Drive`: see `HANDLER_CLASSES`)
    for (class, default_name, open_name, saved_name) in HANDLER_CLASSES {
        let verb = format!(r"{class}\shell\open");
        let current = verb_command(classes_root, &verb);
        if !current.as_deref().is_some_and(belongs_to) {
            continue;
        }
        let saved = backup.as_ref().filter(|key| key.get_string(saved_name).is_ok());
        let auto_name = format!("Auto{class}");
        let auto = saved.and_then(|key| key.get_string(&auto_name).ok());
        if auto.as_ref().is_some_and(|command| current.as_ref() != Some(command)) {
            continue;
        }
        let (mut default, mut open) = saved.map_or_else(|| (String::new(), String::new()), |key| {
            (key.get_string(default_name).unwrap_or_default(), key.get_string(open_name).unwrap_or_default())
        });
        if !open.is_empty() && !command_still_works(&open) {
            // (the default verb was that program's choice too: Windows' own takes over with it)
            (default, open) = (String::new(), String::new());
        }
        if let Ok(base) = CURRENT_USER.create(classes_root) {
            if open.is_empty() {
                let _ = base.remove_tree(format!(r"{class}\shell\open"));
            } else if let Ok(k) = base.create(format!(r"{class}\shell\open\command")) {
                let _ = k.set_string("", &open);
                let _ = k.remove_value("DelegateExecute");
            }
            if let Ok(shell) = base.create(format!(r"{class}\shell")) {
                // A later default verb survives automatic and explicit takeovers alike (issue 5543).
                if shell.get_string("").is_ok_and(|v| v.eq_ignore_ascii_case("open")) {
                    let _ = if default.is_empty() { shell.remove_value("") } else { shell.set_string("", &default) };
                }
            }
        }
        if let Some(backup) = &backup {
            for name in [default_name, open_name, saved_name, auto_name.as_str()] {
                let _ = backup.remove_value(name);
            }
        }
    }
    remove_empty_key(&backup_key(classes_root));
}

/// Removes our overrides (the system defaults under HKLM take over again), and gives another program's folder handler back when we
/// had taken its place.
pub fn disable(classes_root: &str) -> anyhow::Result<()> {
    disable_matching(classes_root, |command| command.to_lowercase().contains("rustyfiles"))
}

/// The Store launcher removes only its edition's commands when another copy has taken over (issue 2273).
pub fn disable_matching(classes_root: &str, belongs_to: impl Fn(&str) -> bool) -> anyhow::Result<()> {
    let base = CURRENT_USER.create(classes_root)?;
    let remove_verb = |verb: &str| {
        if verb_command(classes_root, verb).as_deref().is_some_and(&belongs_to) {
            let _ = base.remove_tree(verb);
        }
    };
    for sub in [r"Folder\shell\open".to_string(), r"Folder\shell\explore".to_string(), format!(r"{WIN_E_CLSID}\shell\opennewwindow")] {
        remove_verb(&sub);
    }
    // Only our open verbs go. The rest of each class may hold a choice of the user.
    for (clsid, _) in SHELL_CLASS_VERBS {
        remove_verb(&format!(r"{clsid}\shell\open"));
    }
    for class in SHELL_PATH_CLASSES {
        remove_verb(&format!(r"{class}\shell\open"));
    }
    give_back_folders_matching(classes_root, &belongs_to);
    for verb in ARCHIVE_VERBS {
        remove_verb(verb);
    }
    if verb_command(classes_root, &format!(r"{PROGID}\shell\open")).as_deref().is_some_and(&belongs_to) {
        unregister_app(classes_root);
    }
    Ok(())
}

pub fn is_enabled(classes_root: &str) -> bool {
    FOLDER_VERBS.iter().any(|verb| ours(classes_root, verb)) || ours(classes_root, &format!(r"{WIN_E_CLSID}\shell\opennewwindow"))
}
