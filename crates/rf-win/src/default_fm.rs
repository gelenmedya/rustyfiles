//! "Set as default file manager" (Files' Advanced setting), per-user (HKCU only, no admin):
//! folders and drives, Win+E and the supported shell places open in rustyfiles. Archives
//! are offered as an app registration (see `register_app`): the user picks rustyfiles for them
//! in Windows' Default apps.
//!
//! The app must hand non-folder arguments (e.g. `::{CLSID}` shell namespaces like Control Panel)
//! back to explorer.exe — see `rf-app` main.

use windows_registry::{CURRENT_USER, Key};

pub use crate::default_fm_undo::*;


fn set_command(base: &Key, sub: &str, command: &str) -> anyhow::Result<()> {
    let k = base.create(sub)?;
    k.set_string("", command)?;
    k.set_string("DelegateExecute", "")?;
    Ok(())
}

fn set_shell_class_verb(base: &Key, exe: &str, clsid: &str, shell_name: &str) -> anyhow::Result<()> {
    set_command(base, &format!(r"{clsid}\shell\open\command"), &format!("\"{exe}\" \"{shell_name}\""))
}

/// Whether another program's command for folders asks to stand first in their menu (`Position` = `Top`).
///
/// WHY it matters here: NordVPN's "Send with NordVPN Meshnet" does, and with an "open" of ours beside it in `Directory` a double click
/// on a folder started NordVPN instead (issues 7171, 7190 and 7363). It stopped when either of the two was taken away.
fn another_stands_first(classes_root: &str, class: &str) -> bool {
    let path = format!(r"{classes_root}\{class}\shell");
    [CURRENT_USER, windows_registry::LOCAL_MACHINE].into_iter().any(|hive| {
        let Ok(shell) = hive.open(&path) else { return false };
        let Ok(verbs) = shell.keys() else { return false };
        verbs.into_iter().any(|verb| {
            !verb.eq_ignore_ascii_case("open")
                && shell.open(&verb).and_then(|k| k.get_string("Position")).is_ok_and(|p| p.trim().eq_ignore_ascii_case("top"))
        })
    })
}

/// Removes an automatic registration if another command asks to stand first (issues 7171, 7190 and 7363).
fn remove_automatic_open(shell: &Key, classes_root: &str, class: &str, default_name: &str, open_name: &str, saved_name: &str) -> bool {
    let Ok(backup) = CURRENT_USER.options().read().write().open(backup_key(classes_root)) else { return false };
    let auto_name = format!("Auto{class}");
    let Ok(saved) = backup.get_string(&auto_name) else { return false };
    if verb_command(classes_root, &format!(r"{class}\shell\open")).as_deref() != Some(saved.as_str()) || shell.remove_tree("open").is_err() {
        return false;
    }
    if shell.get_string("").is_ok_and(|v| v.eq_ignore_ascii_case("open")) {
        let before = backup.get_string(default_name).unwrap_or_default();
        let _ = if before.is_empty() { shell.remove_value("") } else { shell.set_string("", &before) };
    }
    for name in [auto_name.as_str(), default_name, open_name, saved_name] {
        let _ = backup.remove_value(name);
    }
    true
}

/// Registers disk folders and drives without taking another program's choice (issues 2273 and 5543).
/// Windows keeps its own handling where another command asks to stand first (issues 7171, 7190 and 7363).
fn add_disk_open(base: &Key, classes_root: &str, command: &str, class: &str, default_name: &str, open_name: &str, saved_name: &str) -> anyhow::Result<bool> {
    let shell = base.create(format!(r"{class}\shell"))?;
    if another_stands_first(classes_root, class) {
        return Ok(remove_automatic_open(&shell, classes_root, class, default_name, open_name, saved_name));
    }
    let default = shell.get_string("").unwrap_or_default();
    if !default.is_empty() && !default.eq_ignore_ascii_case("open") {
        return Ok(false);
    }
    let backup = backup_key(classes_root);
    let auto_name = format!("Auto{class}");
    if shell.open("open").is_ok() {
        // Only update an existing command when we wrote it and the executable moved.
        let Ok(saved) = CURRENT_USER.open(&backup).and_then(|k| k.get_string(&auto_name)) else { return Ok(false) };
        if verb_command(classes_root, &format!(r"{class}\shell\open")).as_deref() != Some(saved.as_str()) {
            return Ok(false);
        }
        let delegate_cleared = shell.open(r"open\command").and_then(|k| k.get_string("DelegateExecute")).is_ok_and(|v| v.is_empty());
        if saved == command && default.eq_ignore_ascii_case("open") && delegate_cleared {
            return Ok(false);
        }
    } else if let Ok(machine) = windows_registry::LOCAL_MACHINE.open(format!(r"{classes_root}\{class}\shell")) {
        let verb = machine.get_string("").unwrap_or_default();
        if machine.open("open").is_ok() || !["", "none", "open"].iter().any(|v| verb.eq_ignore_ascii_case(v)) {
            return Ok(false);
        }
    }
    let backup = CURRENT_USER.create(backup)?;
    if backup.get_string(saved_name).is_err() {
        backup.set_string(default_name, &default)?;
        backup.set_string(open_name, "")?;
        backup.set_string(saved_name, "1")?;
    }
    backup.set_string(&auto_name, command)?;
    set_command(base, &format!(r"{class}\shell\open\command"), command)?;
    shell.set_string("", "open")?;
    Ok(true)
}

fn remove_legacy_folder_verbs(base: &Key, classes_root: &str) -> bool {
    let mut removed = false;
    for verb in [r"Folder\shell\open", r"Folder\shell\explore"] {
        if ours(classes_root, verb) {
            removed |= base.remove_tree(verb).is_ok();
        }
    }
    removed
}

/// Registers `exe` under `classes_root` (normally `CLASSES`; tests pass a scratch key).
pub fn enable(exe: &str, classes_root: &str) -> anyhow::Result<()> {
    let base = CURRENT_USER.create(classes_root)?;
    let cmd = format!("\"{exe}\" \"%1\"");
    for (class, default_name, open_name, saved_name) in HANDLER_CLASSES {
        add_disk_open(&base, classes_root, &cmd, class, default_name, open_name, saved_name)?;
    }
    set_command(&base, &format!(r"{WIN_E_CLSID}\shell\opennewwindow\command"), &format!("\"{exe}\""))?;
    for (clsid, shell_name) in SHELL_CLASS_VERBS {
        let verb = format!(r"{clsid}\shell\open");
        if base.open(&verb).is_err() || ours(classes_root, &verb) {
            set_shell_class_verb(&base, exe, clsid, shell_name)?;
        }
    }
    for class in SHELL_PATH_CLASSES {
        let verb = format!(r"{class}\shell\open");
        if base.open(&verb).is_err() || ours(classes_root, &verb) {
            set_command(&base, &format!(r"{verb}\command"), &cmd)?;
        }
    }
    // Existing commands follow the new executable without changing a later default verb (issue 2273).
    for (class, ..) in HANDLER_CLASSES {
        let verb = format!(r"{class}\shell\open");
        if let Some(previous) = verb_command(classes_root, &verb).filter(|_| ours(classes_root, &verb)) {
            set_command(&base, &format!(r"{verb}\command"), &cmd)?;
            let auto_name = format!("Auto{class}");
            if let Ok(backup) = CURRENT_USER.options().read().write().open(backup_key(classes_root))
                && backup.get_string(&auto_name).is_ok_and(|saved| saved == previous)
            {
                backup.set_string(&auto_name, &cmd)?;
            }
        }
    }
    // Generic Folder also receives Control Panel navigation, which must stay in its original window (issue 2273).
    remove_legacy_folder_verbs(&base, classes_root);
    remove_archive_verbs(classes_root);
    register_app(exe, classes_root)
}



/// Puts "Open in rustyfiles" (`label`, in the interface's language) into Explorer's menu: see [`MENU_VERB`]. Windows 11 lists such an
/// entry under "Show more options".
pub fn add_menu_entry(exe: &str, label: &str, classes_root: &str) -> anyhow::Result<()> {
    let base = CURRENT_USER.create(classes_root)?;
    for class in MENU_CLASSES {
        let verb = base.create(format!(r"{class}\shell\{MENU_VERB}"))?;
        verb.set_string("", label)?;
        // (the entry is written again when the program has moved: the icon chosen in Settings stays, as under "Open with")
        let chosen = verb.get_string("Icon").ok().filter(|v| is_chosen_icon(v));
        verb.set_string("Icon", chosen.unwrap_or_else(|| app_icon_value(exe)))?;
        // (%V: the folder itself, and on its empty room the folder that is open)
        verb.create("command")?.set_string("", format!("\"{exe}\" \"%V\""))?;
    }
    Ok(())
}

/// The entry, when it is on, starts this copy and is in the interface's language. True when something was written.
pub fn heal_menu_entry(exe: &str, label: &str, classes_root: &str) -> bool {
    let path = format!(r"Directory\shell\{MENU_VERB}");
    let Some(command) = verb_command(classes_root, &path) else { return false };
    let named = CURRENT_USER.open(format!(r"{classes_root}\{path}")).and_then(|k| k.get_string("")).unwrap_or_default();
    // (another copy's entry stays while that copy is there, as its registration for folders does)
    let theirs = program_of(&command).is_some_and(|p| p.exists() && !p.as_os_str().eq_ignore_ascii_case(exe));
    if theirs || (command == format!("\"{exe}\" \"%V\"") && named == label) {
        return false;
    }
    add_menu_entry(exe, label, classes_root).is_ok()
}

/// Where Explorer notes, for each session, which of its windows starts a program for the taskbar without asking the registry.
const SESSION_INFO: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\SessionInfo";

/// Makes the File Explorer icon on Windows' taskbar open rustyfiles too. True when something had to be taken away.
///
/// WHY: Windows 11 26H2 hands a left click on that icon straight to a window of Explorer's, whose handle it writes here when it
/// starts, so our registration for folders was passed by; a middle click and Win+E were not (issue 7365). Without the value the click
/// goes the ordinary way. As measured there: Explorer keeps opening windows ahead, nothing else on the taskbar changes, and the value
/// comes back only with a new Explorer, so this is asked again from time to time while we are the default file manager. Nothing has to
/// be put back: the next Explorer writes its own.
pub fn take_taskbar_icon() -> bool {
    let mut session = 0u32;
    // SAFETY: `session` is a valid out-pointer.
    let known = unsafe { windows::Win32::System::RemoteDesktop::ProcessIdToSessionId(std::process::id(), &mut session) }.is_ok();
    known && take_direct_launch(&format!(r"{SESSION_INFO}\{session}\DirectLaunchHandlers"))
}

fn take_direct_launch(handlers: &str) -> bool {
    const EXPLORER: &str = "microsoft.windows.explorer";
    // (looked at first: this is asked every few seconds, and nearly always there is nothing to do)
    if CURRENT_USER.open(handlers).and_then(|k| k.get_type(EXPLORER)).is_err() {
        return false;
    }
    CURRENT_USER.options().write().open(handlers).and_then(|k| k.remove_value(EXPLORER)).is_ok()
}

/// Registers rustyfiles as an app that opens archives (Default Programs capabilities): it
/// can then be picked in Settings → Default apps or "Open with → Always". Changes no default.
pub fn register_app(exe: &str, classes_root: &str) -> anyhow::Result<()> {
    let base = CURRENT_USER.create(classes_root)?;
    let p = base.create(PROGID)?;
    // (Windows shows this as the archives' type, in Explorer's Type column: in the interface's language, issue 1450's search)
    p.set_string("", type_name())?;
    // the zip folder icon, not ours: archives must still look like archives
    let icon = base.create(format!(r"{PROGID}\DefaultIcon"))?;
    if !keeps_icon(icon.get_string("").ok().as_deref()) {
        icon.set_expand_string("", r"%SystemRoot%\system32\zipfldr.dll")?;
    }
    // a plain command: `DelegateExecute` (needed above to beat HKLM's) would make Windows list
    // this handler as File Explorer
    let _ = base.remove_tree(format!(r"{PROGID}\shell"));
    base.create(format!(r"{PROGID}\shell\open\command"))?.set_string("", format!("\"{exe}\" \"%1\""))?;
    // the name and icon "Open with" / Default apps show for this handler
    let app = base.create(format!(r"{PROGID}\Application"))?;
    app.set_string("ApplicationName", "rustyfiles")?;
    // (an update registers again: the icon chosen in Settings stays, as long as its file is there)
    let chosen = app.get_string("ApplicationIcon").ok().filter(|v| is_chosen_icon(v));
    app.set_string("ApplicationIcon", chosen.unwrap_or_else(|| app_icon_value(exe)))?;
    app.set_string("ApplicationCompany", "rustyfiles")?;
    for e in ARCHIVE_EXTS {
        base.create(format!(r"{e}\OpenWithProgids"))?.set_string(PROGID, "")?;
    }
    let root = software_root(classes_root);
    let caps_path = format!(r"{root}\rustyfiles\Capabilities");
    let caps = CURRENT_USER.create(&caps_path)?;
    caps.set_string("ApplicationName", "rustyfiles")?;
    caps.set_string("ApplicationDescription", crate::tr::tr("Hızlı dosya yöneticisi"))?;
    let fa = caps.create("FileAssociations")?;
    for e in ARCHIVE_EXTS {
        fa.set_string(e, PROGID)?;
    }
    CURRENT_USER.create(format!(r"{root}\RegisteredApplications"))?.set_string(APP_NAME, &caps_path)?;
    Ok(())
}


/// `file`'s first icon, the way the registry names it.
fn app_icon_value(file: &str) -> String {
    format!("\"{file}\",0")
}

/// Whether an `ApplicationIcon` is one that was chosen in Settings (not a rustyfiles.exe, here or where it was before an update)
/// and can still be drawn.
fn is_chosen_icon(value: &str) -> bool {
    crate::tasklist::icon_resource(value).is_some_and(|(file, _)| !crate::app_icon::points_at_us(&file.to_string_lossy()) && file.exists())
}

/// Writes the icon chosen in Settings > "App icon" (`None`: the program's own) into our entry under "Open with" and in Windows'
/// Default apps, which kept the program's own icon whatever was chosen (issue 5789). True when it changed. Only an entry that is
/// there gets it: choosing an icon registers nothing.
pub fn set_app_icon(icon: Option<&str>, classes_root: &str) -> bool {
    // (the program that the entry opens: not always the one that runs, a portable copy can be beside an installed one)
    let Some(exe) = verb_command(classes_root, &format!(r"{PROGID}\shell\open")).as_deref().and_then(program_of) else { return false };
    let Ok(app) = CURRENT_USER.options().read().write().open(format!(r"{classes_root}\{PROGID}\Application")) else { return false };
    let wanted = match icon.map(str::trim).filter(|i| !i.is_empty()) {
        Some(i) => app_icon_value(i),
        None => app_icon_value(&exe.to_string_lossy()),
    };
    if app.get_string("ApplicationIcon").is_ok_and(|v| v.eq_ignore_ascii_case(&wanted)) {
        return false;
    }
    app.set_string("ApplicationIcon", wanted).is_ok()
}

/// The same for "Open in rustyfiles" in Explorer's menu, which kept the program's own icon too (issue 3416). True when it changed.
/// Nothing is written where the entry is off.
pub fn set_menu_icon(icon: Option<&str>, classes_root: &str) -> bool {
    let mut changed = false;
    for class in MENU_CLASSES {
        let path = format!(r"{class}\shell\{MENU_VERB}");
        let Some(exe) = verb_command(classes_root, &path).as_deref().and_then(program_of) else { continue };
        let Ok(verb) = CURRENT_USER.options().read().write().open(format!(r"{classes_root}\{path}")) else { continue };
        let wanted = match icon.map(str::trim).filter(|i| !i.is_empty()) {
            Some(i) => app_icon_value(i),
            None => app_icon_value(&exe.to_string_lossy()),
        };
        if !verb.get_string("Icon").is_ok_and(|v| v.eq_ignore_ascii_case(&wanted)) {
            changed |= verb.set_string("Icon", wanted).is_ok();
        }
    }
    changed
}

/// Whether the archives' icon as it is registered stays: one is there, ours or one that the user put in its place.
///
/// WHY: every update registers again, and it wrote the zip folder icon over the user's own (issue 4877). An icon whose file is gone
/// (its program was uninstalled) shows as a blank page, so that one is replaced. A value that names no full path cannot be told and
/// stays.
fn keeps_icon(value: Option<&str>) -> bool {
    let Some((file, _)) = value.and_then(|v| crate::tasklist::icon_resource(&crate::localized::expand_env(v))) else { return false };
    !file.is_absolute() || file.exists()
}

/// True when the archive app registration points at `exe`.
/// The archives' type name as Windows shows it, in the interface's language.
fn type_name() -> &'static str {
    crate::tr::tr("Sıkıştırılmış arşiv")
}

fn app_registered(exe: &str, classes_root: &str) -> bool {
    verb_command(classes_root, &format!(r"{PROGID}\shell\open")).is_some_and(|c| c == format!("\"{exe}\" \"%1\""))
        && CURRENT_USER.open(format!(r"{}\RegisteredApplications", software_root(classes_root))).and_then(|k| k.get_string(APP_NAME)).is_ok()
        // registrations before the name fix had DelegateExecute and no Application key
        && CURRENT_USER.open(format!(r"{classes_root}\{PROGID}\Application")).and_then(|k| k.get_string("ApplicationName")).is_ok()
        && CURRENT_USER.open(format!(r"{classes_root}\{PROGID}\shell\open\command")).and_then(|k| k.get_string("DelegateExecute")).is_err()
        // written in another language (before the type name was translated, or the interface's language changed since): written again
        && CURRENT_USER.open(format!(r"{classes_root}\{PROGID}")).and_then(|k| k.get_string("")).is_ok_and(|d| d == type_name())
        // written before a type was added to `ARCHIVE_EXTS`: written again
        && CURRENT_USER
            .open(format!(r"{}\rustyfiles\Capabilities\FileAssociations", software_root(classes_root)))
            .is_ok_and(|k| ARCHIVE_EXTS.iter().all(|e| k.get_string(e).is_ok_and(|p| p == PROGID)))
}


/// Brings an older registration up to date. The archive app registration is added and the old
/// archive verb overrides go and a missing shell class verb is written (issue 2577). A verb
/// that another program wrote stays. True when it changed something.
pub fn add_archives(exe: &str, classes_root: &str) -> bool {
    if !is_enabled(classes_root) {
        return false;
    }
    // A portable copy must not take over a working installed copy during migration (issue 2273).
    let registered = registered_exe(classes_root).filter(|p| p.is_file());
    let registered = registered.as_ref().map(|p| p.display().to_string());
    let exe = registered.as_deref().unwrap_or(exe);
    let command = format!("\"{exe}\" \"%1\"");
    let removed = remove_archive_verbs(classes_root);
    let added = !app_registered(exe, classes_root) && register_app(exe, classes_root).is_ok();
    let mut class_verbs = false;
    if let Ok(base) = CURRENT_USER.create(classes_root) {
        for (class, default_name, open_name, saved_name) in HANDLER_CLASSES {
            class_verbs |= add_disk_open(&base, classes_root, &command, class, default_name, open_name, saved_name).unwrap_or(false);
        }
        for (clsid, shell_name) in SHELL_CLASS_VERBS {
            let verb = format!(r"{clsid}\shell\open");
            let wanted = format!("\"{exe}\" \"{shell_name}\"");
            let current = verb_command(classes_root, &verb);
            if (base.open(&verb).is_err() || ours(classes_root, &verb)) && current.as_deref() != Some(wanted.as_str()) {
                class_verbs |= set_shell_class_verb(&base, exe, clsid, shell_name).is_ok();
            }
        }
        for class in SHELL_PATH_CLASSES {
            let verb = format!(r"{class}\shell\open");
            let current = verb_command(classes_root, &verb);
            if (base.open(&verb).is_err() || ours(classes_root, &verb)) && current.as_deref() != Some(command.as_str()) {
                class_verbs |= set_command(&base, &format!(r"{verb}\command"), &command).is_ok();
            }
        }
        let win_e = format!(r"{WIN_E_CLSID}\shell\opennewwindow");
        if verb_command(classes_root, &win_e).is_none_or(|c| c.trim().is_empty()) {
            class_verbs |= set_command(&base, &format!(r"{win_e}\command"), &format!("\"{exe}\"")).is_ok();
        }
        class_verbs |= remove_legacy_folder_verbs(&base, classes_root);
    }
    removed || added || class_verbs
}

/// Another program's folder handler (Discord, 2026-11-29: File Pilot's `Directory\shell\open`, left pointing at an exe that was
/// gone, made Windows answer every folder with "Application not found", and it also beat our `Folder\shell\open`, which is the less
/// specific key). `Directory` is what a folder on disk is; its verb wins over `Folder`'s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtherHandler {
    /// The command it runs (`"E:\apps\fpilot\FPilot.exe" "%1"`).
    pub command: String,
    /// Its program, when the command names one.
    pub program: Option<std::path::PathBuf>,
    /// Whether that program is still on the disk.
    pub program_exists: bool,
}


/// The verb `<class>\shell` opens with for this user (its default value, else `open`) and that verb's command, when the user's own
/// classes have one that is not ours.
fn other_handler_of(classes_root: &str, class: &str) -> Option<OtherHandler> {
    let verb = CURRENT_USER
        .open(format!(r"{classes_root}\{class}\shell"))
        .and_then(|k| k.get_string(""))
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "open".into());
    let command = verb_command(classes_root, &format!(r"{class}\shell\{verb}"))?;
    if command.to_lowercase().contains("rustyfiles") {
        return None;
    }
    let program = program_of(&command);
    let program_exists = program.as_ref().is_some_and(|p| p.exists());
    Some(OtherHandler { command, program, program_exists })
}

/// Another program's handler for folders or for drives (see [`HANDLER_CLASSES`]): the folders' one when both are there.
pub fn other_folder_handler(classes_root: &str) -> Option<OtherHandler> {
    HANDLER_CLASSES.iter().find_map(|(class, ..)| other_handler_of(classes_root, class))
}

/// Another copy of rustyfiles than `exe` that opens the folders (a portable copy, a build folder). Its command is ours by name, so
/// `is_enabled` says yes in every copy: the switch looked on here while folders opened in the other one.
pub fn other_copy(exe: &str, classes_root: &str) -> Option<OtherHandler> {
    ["Folder", "Directory", "Drive"].iter().find_map(|class| {
        let verb = format!(r"{class}\shell\open");
        let command = verb_command(classes_root, &verb).filter(|_| ours(classes_root, &verb))?;
        let program = program_of(&command).filter(|p| !p.as_os_str().eq_ignore_ascii_case(exe))?;
        Some(OtherHandler { program_exists: program.exists(), program: Some(program), command })
    })
}


/// Puts our command in the place of another program's folder handler (`Directory\shell`), keeping its values to be put back by
/// [`disable`]. This is what the "use rustyfiles anyway" choice does.
pub fn take_over_folders(exe: &str, classes_root: &str) -> anyhow::Result<()> {
    let base = CURRENT_USER.create(classes_root)?;
    let backup = CURRENT_USER.create(backup_key(classes_root))?;
    for (class, default_name, open_name, saved_name) in HANDLER_CLASSES {
        let shell = base.create(format!(r"{class}\shell"))?;
        let default = shell.get_string("").unwrap_or_default();
        // An explicit takeover may follow an automatic registration that another program replaced (issue 5543).
        let auto_name = format!("Auto{class}");
        if let Ok(saved) = backup.get_string(&auto_name) {
            if verb_command(classes_root, &format!(r"{class}\shell\open")).as_deref() != Some(saved.as_str()) {
                backup.remove_value(saved_name)?;
            } else if !default.eq_ignore_ascii_case("open") && backup.get_string(saved_name).is_ok() {
                // Keep the earlier open command: the unchanged automatic command is ours, not the later choice (issue 5543).
                backup.set_string(default_name, &default)?;
            }
            backup.remove_value(&auto_name)?;
        } else if !ours(classes_root, &format!(r"{class}\shell\open")) && backup.get_string(saved_name).is_ok() {
            // A later file manager can replace an explicit takeover too (issue 5543).
            backup.remove_value(saved_name)?;
        }
        // (only the first time: a second take-over must not back up our own values)
        if backup.get_string(saved_name).is_err() {
            backup.set_string(default_name, &default)?;
            backup.set_string(open_name, verb_command(classes_root, &format!(r"{class}\shell\open")).unwrap_or_default())?;
            backup.set_string(saved_name, "1")?;
        }
        shell.set_string("", "open")?;
        set_command(&base, &format!(r"{class}\shell\open\command"), &format!("\"{exe}\" \"%1\""))?;
    }
    Ok(())
}



/// The executable registered for disk folders, drives, Win+E or an older Folder registration.
pub fn registered_exe(classes_root: &str) -> Option<std::path::PathBuf> {
    [r"Folder\shell\open", r"Directory\shell\open", r"Drive\shell\open", r"Folder\shell\explore", &format!(r"{WIN_E_CLSID}\shell\opennewwindow")]
        .into_iter()
        .find_map(|verb| verb_command(classes_root, verb).filter(|_| ours(classes_root, verb)).and_then(|command| program_of(&command)))
}

/// While we are the default, a registered exe that no longer exists (moved, rebuilt elsewhere,
/// its folder cleaned) would leave Windows unable to open any folder: point it at `current`.
/// Returns true when it re-registered.
///
/// Also a registration that lost its `open` verb while its `explore` verb is still ours (issue 97: on a reporter's PC `Folder\shell\open`
/// was an empty key, so "Show in folder" from a browser went to Explorer, or to nothing, while every other folder opened here): it is
/// written again whole.
pub fn heal(current: &str, classes_root: &str) -> bool {
    if !std::path::Path::new(current).exists() {
        return false;
    }
    if !ours(classes_root, r"Folder\shell\open") && ours(classes_root, r"Folder\shell\explore") {
        let registered = registered_exe(classes_root).filter(|p| p.is_file());
        let registered = registered.as_ref().map(|p| p.display().to_string());
        return enable(registered.as_deref().unwrap_or(current), classes_root).is_ok();
    }
    match registered_exe(classes_root) {
        Some(old) if !old.exists() => enable(current, classes_root).is_ok(),
        Some(_) => false,
        None if verb_command(classes_root, r"Folder\shell\explore").is_some_and(|c| c.to_lowercase().contains("rustyfiles")) => {
            enable(current, classes_root).is_ok()
        }
        None => false,
    }
}

/// True when the argument should be handed back to Explorer (shell namespaces, non-folders).
pub fn should_forward_to_explorer(arg: &str) -> bool {
    let a = arg.trim().trim_matches('"');
    !a.is_empty() && (a.starts_with("::") || a.starts_with("shell:") || !std::path::Path::new(a).is_dir())
}

/// Opens a place of the shell (`::{CLSID}`, `shell:...`: Control Panel, Fonts, Credential Manager) in File Explorer through
/// Explorer's own "open in new window" verb, whose handler is Explorer's and never ours. True when Windows took it.
///
/// WHY (issue 2273: with rustyfiles as the default file manager, Control Panel and its pages opened only every other time). They
/// were handed back as `explorer.exe ::{CLSID}`; with Explorer as the shell that comes back through `Folder\shell\open`, which
/// is ours, and the loop guard then dropped it. Measured here: three opens of Control Panel through this verb, three windows, and
/// rustyfiles never called.
pub fn open_place_in_explorer(arg: &str) -> bool {
    use windows::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::core::{PCWSTR, w};
    let file = crate::wide::wide(arg.trim().trim_matches('"'));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("opennewwindow"),
        lpFile: PCWSTR(file.as_ptr()),
        nShow: windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL.0,
        ..Default::default()
    };
    crate::shell::ensure_com();
    // This process is windowless and ends at once. Without the handover Explorer cannot take the foreground and Control Panel
    // opens behind the window in front (issue 4557). The value is ASFW_ANY so whichever process shows the window may come forward.
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(u32::MAX) };
    // SAFETY: the strings outlive the call; `info` is set up as the API asks.
    unsafe { ShellExecuteExW(&mut info) }.is_ok()
}

/// Whether `arg` names a place of the shell rather than a path (`::{CLSID}...`, `shell:...`).
pub fn is_shell_place(arg: &str) -> bool {
    let a = arg.trim().trim_matches('"');
    a.starts_with("::") || a.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("shell:"))
}

/// Explorer opens folders through the same `Folder\shell\open` verb we take over, so an
/// argument we hand to it can come straight back (a server root like `\\nas`, a folder that
/// looked like a file). Forwards are remembered for a few seconds to break such a loop.
fn forward_log() -> std::path::PathBuf {
    std::env::temp_dir().join("rustyfiles-forward.txt")
}

fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis())
}

/// True when `arg` was handed to Explorer within the last few seconds.
pub fn forwarded_recently(arg: &str) -> bool {
    forwarded_within(&forward_log(), arg, now_ms(), 5_000)
}

/// Remembers that `arg` is being handed to Explorer.
pub fn note_forward(arg: &str) {
    note_in(&forward_log(), arg, now_ms());
}

fn forwarded_within(log: &std::path::Path, arg: &str, now: u128, window_ms: u128) -> bool {
    let Ok(text) = std::fs::read_to_string(log) else { return false };
    text.lines().filter_map(|l| l.split_once('\t')).any(|(t, a)| a == arg && t.parse::<u128>().is_ok_and(|t| now.saturating_sub(t) <= window_ms))
}

fn note_in(log: &std::path::Path, arg: &str, now: u128) {
    let old = std::fs::read_to_string(log).unwrap_or_default();
    let mut lines: Vec<&str> = old.lines().filter(|l| !l.is_empty()).collect();
    let keep = lines.len().saturating_sub(7);
    lines.drain(..keep);
    let mut out: String = lines.iter().map(|l| format!("{l}\n")).collect();
    out.push_str(&format!("{now}\t{arg}\n"));
    let _ = std::fs::write(log, out);
}

#[cfg(test)]
mod tests {
    /// "Open in rustyfiles" in Explorer's menu (Discord, 2026-12-28) stands beside what is there, follows the program and goes whole.
    #[test]
    fn the_menu_entry_changes_no_other_command_and_goes_whole() {
        let root = format!(r"Software\rustyfiles-test-menu-{}\Classes", std::process::id());
        let base = CURRENT_USER.create(&root).unwrap();
        base.create(r"Directory\shell\theirs\command").unwrap().set_string("", "x.exe").unwrap();
        assert!(!menu_entry_on(&root) && !heal_menu_entry(r"C:\a\rustyfiles.exe", "Open in rustyfiles", &root), "off: nothing is written");
        add_menu_entry(r"C:\a\rustyfiles.exe", "Open in rustyfiles", &root).unwrap();
        assert!(menu_entry_on(&root));
        for class in MENU_CLASSES {
            assert_eq!(verb_command(&root, &format!(r"{class}\shell\{MENU_VERB}")).as_deref(), Some(r#""C:\a\rustyfiles.exe" "%V""#), "{class}");
        }
        assert!(base.open(r"Directory\shell").unwrap().get_string("").is_err(), "what a double click does is as it was");
        assert!(!is_enabled(&root));
        assert!(!heal_menu_entry(r"C:\a\rustyfiles.exe", "Open in rustyfiles", &root));
        assert!(heal_menu_entry(r"C:\b\rustyfiles.exe", "rustyfiles'ta aç", &root), "moved, and in another language");
        assert_eq!(base.open(format!(r"Drive\shell\{MENU_VERB}")).unwrap().get_string("").unwrap(), "rustyfiles'ta aç");
        remove_menu_entry(&root);
        assert!(!menu_entry_on(&root) && base.open(format!(r"Directory\Background\shell\{MENU_VERB}")).is_err());
        assert_eq!(verb_command(&root, r"Directory\shell\theirs").as_deref(), Some("x.exe"));
        let _ = CURRENT_USER.remove_tree(root.trim_end_matches(r"\Classes"));
    }

    /// Issue 3416: "Open in rustyfiles" in Explorer's menu shows the icon chosen in Settings, also after the program has moved, and
    /// the program's own again when the choice is taken back.
    #[test]
    fn the_menu_entry_shows_the_chosen_app_icon() {
        let root = format!(r"Software\rustyfiles-test-menu-icon-{}\Classes", std::process::id());
        let icon = |class: &str| CURRENT_USER.open(format!(r"{root}\{class}\shell\{MENU_VERB}")).unwrap().get_string("Icon").unwrap();
        // (a program with an icon that is on every PC)
        let folder = format!(r"{}\explorer.exe", std::env::var("WINDIR").unwrap());
        assert!(!set_menu_icon(Some(&folder), &root));
        assert!(CURRENT_USER.open(&root).is_err(), "choosing an icon does not turn the entry on");
        add_menu_entry(r"C:\a\rustyfiles.exe", "Open in rustyfiles", &root).unwrap();
        assert!(set_menu_icon(Some(&folder), &root));
        for class in MENU_CLASSES {
            assert_eq!(icon(class), format!("\"{folder}\",0"), "{class}");
        }
        assert!(!set_menu_icon(Some(&folder), &root), "nothing to do the second time");
        assert!(heal_menu_entry(r"C:\b\rustyfiles.exe", "Open in rustyfiles", &root));
        assert_eq!(icon("Drive"), format!("\"{folder}\",0"), "the program has moved");
        assert!(set_menu_icon(None, &root));
        assert_eq!(icon("Drive"), r#""C:\b\rustyfiles.exe",0"#);
        let _ = CURRENT_USER.remove_tree(root.trim_end_matches(r"\Classes"));
    }

    /// Issue 7365: Explorer's own way for its taskbar icon goes, another program's stays, and a second look finds nothing to do.
    #[test]
    fn explorers_direct_launch_goes_and_nothing_else_with_it() {
        let key = format!(r"Software\rustyfiles-test-direct-{}", std::process::id());
        assert!(!take_direct_launch(&key), "a Windows without it");
        let k = CURRENT_USER.create(&key).unwrap();
        k.set_u32("microsoft.windows.explorer", 65876).unwrap();
        k.set_u32("other.app", 7).unwrap();
        assert!(take_direct_launch(&key));
        assert!(k.get_u32("microsoft.windows.explorer").is_err());
        assert_eq!(k.get_u32("other.app").unwrap(), 7);
        assert!(!take_direct_launch(&key));
        let _ = CURRENT_USER.remove_tree(&key);
    }

    /// Issue (Discord, 2026-11-29): another file manager's `Directory\shell\open` is seen, taken over with a backup, and given back.
    #[test]
    fn another_programs_folder_handler_is_seen_taken_over_and_given_back() {
        let root = format!(r"Software\rustyfiles-test-handler-{}\Classes", std::process::id());
        let base = CURRENT_USER.create(&root).unwrap();
        assert_eq!(other_folder_handler(&root), None, "nothing there");
        base.create(r"Directory\shell").unwrap().set_string("", "open").unwrap();
        // (a program that is on the disk; one that is gone is not given back, see the test after these)
        // (not this test's own exe: its path holds "rustyfiles", which counts as ours)
        let exe = std::path::PathBuf::from(std::env::var("WINDIR").unwrap()).join(r"System32\cmd.exe");
        let theirs = format!(r#""{}" "%1""#, exe.display());
        base.create(r"Directory\shell\open\command").unwrap().set_string("", &theirs).unwrap();
        let h = other_folder_handler(&root).unwrap();
        assert_eq!(h.program, Some(exe.clone()));
        take_over_folders(r"C:\x\rustyfiles.exe", &root).unwrap();
        assert_eq!(other_folder_handler(&root), None, "ours now");
        take_over_folders(r"C:\x\rustyfiles.exe", &root).unwrap();
        disable(&root).unwrap();
        assert_eq!(other_folder_handler(&root).map(|h| h.command), Some(theirs), "the first program's own command back");
        let _ = CURRENT_USER.remove_tree(root.trim_end_matches(r"\Classes"));
    }

    /// Discord, 2026-12-18: the drive's handler is taken over and given back with the folders' handler.
    #[test]
    fn another_programs_drive_handler_is_seen_taken_over_and_given_back() {
        let root = format!(r"Software\rustyfiles-test-drive-{}\Classes", std::process::id());
        let base = CURRENT_USER.create(&root).unwrap();
        // With no earlier Drive command, turning the default file manager off removes ours.
        take_over_folders(r"C:\x\rustyfiles.exe", &root).unwrap();
        assert!(ours(&root, r"Drive\shell\open"));
        disable(&root).unwrap();
        assert!(verb_command(&root, r"Drive\shell\open").is_none());
        // the leftover: Directory is ours already, Drive still names the other program
        base.create(r"Drive\shell").unwrap().set_string("", "open").unwrap();
        // (not this test's own exe: its path holds "rustyfiles", which counts as ours)
        let exe = std::path::PathBuf::from(std::env::var("WINDIR").unwrap()).join(r"System32\cmd.exe");
        let theirs = format!(r#""{}" "%1""#, exe.display());
        base.create(r"Drive\shell\open\command").unwrap().set_string("", &theirs).unwrap();
        base.create(r"Directory\shell\open\command").unwrap().set_string("", r#""C:\x\rustyfiles.exe" "%1""#).unwrap();
        let h = other_folder_handler(&root).expect("the drive's handler is seen");
        assert_eq!(h.program, Some(exe.clone()));
        take_over_folders(r"C:\x\rustyfiles.exe", &root).unwrap();
        assert_eq!(other_folder_handler(&root), None, "ours now");
        assert_eq!(verb_command(&root, r"Drive\shell\open").as_deref(), Some(r#""C:\x\rustyfiles.exe" "%1""#));
        take_over_folders(r"C:\x\rustyfiles.exe", &root).unwrap();
        disable(&root).unwrap();
        assert_eq!(verb_command(&root, r"Drive\shell\open").as_deref(), Some(theirs.as_str()), "the other program's own command back");
        let _ = CURRENT_USER.remove_tree(root.trim_end_matches(r"\Classes"));
    }

    /// Issue 4454: the other file manager was uninstalled while ours stood in its place. Its saved command names a program that is
    /// gone; putting it back made every folder start that program, so nothing is put back and Windows' own handling takes over.
    #[test]
    fn a_folder_handler_whose_program_is_gone_is_not_given_back() {
        let root = format!(r"Software\rustyfiles-test-gone-{}\Classes", std::process::id());
        let base = CURRENT_USER.create(&root).unwrap();
        base.create(r"Directory\shell").unwrap().set_string("", "openinfp").unwrap();
        base.create(r"Directory\shell\openinfp\command").unwrap().set_string("", r#""Z:\uninstalled\FPilot.exe" "%1""#).unwrap();
        base.create(r"Directory\shell\open\command").unwrap().set_string("", r#""Z:\uninstalled\FPilot.exe" "%1""#).unwrap();
        take_over_folders(r"C:\x\rustyfiles.exe", &root).unwrap();
        disable(&root).unwrap();
        assert!(verb_command(&root, r"Directory\shell\open").is_none(), "no command naming the removed program");
        let default = CURRENT_USER.open(format!(r"{root}\Directory\shell")).and_then(|k| k.get_string("")).unwrap_or_default();
        assert!(default.is_empty(), "nor its default verb: {default:?}");
        let _ = CURRENT_USER.remove_tree(root.trim_end_matches(r"\Classes"));
    }

    #[test]
    fn a_saved_command_works_only_while_its_program_is_there() {
        let exe = std::env::current_exe().unwrap();
        assert!(command_still_works(&format!(r#""{}" "%1""#, exe.display())));
        assert!(!command_still_works(r#""Z:\uninstalled\FPilot.exe" "%1""#));
        assert!(!command_still_works(r"Z:\uninstalled\FPilot.exe %1"));
        assert!(command_still_works("explorer.exe %1"), "not a full path: cannot be told, kept");
        assert!(!command_still_works(""));
        // %VARIABLES% are expanded first
        let windir = std::env::var("WINDIR").unwrap();
        assert!(command_still_works(r#""%WINDIR%\explorer.exe" "%1""#), "{windir}");
    }

    use super::*;

    /// Folders open in another copy of rustyfiles: that copy is named, and turning it on here takes every verb over, the ones the
    /// other copy had taken from a program too. That program still gets its own back.
    #[test]
    fn another_copy_is_seen_and_replaced() {
        let root = format!(r"Software\rustyfiles-test-copy-{}\Classes", std::process::id());
        let (old, me) = (r"C:\old\rustyfiles.exe", r"C:\new\rustyfiles.exe");
        assert_eq!(other_copy(me, &root), None, "nothing there");
        // (a program that is on the disk, and not this test's own exe: see the tests above)
        let theirs = format!(r#""{}\System32\cmd.exe" "%1""#, std::env::var("WINDIR").unwrap());
        let base = CURRENT_USER.create(&root).unwrap();
        for class in ["Directory", "Drive"] {
            base.create(format!(r"{class}\shell\open\command")).unwrap().set_string("", &theirs).unwrap();
        }
        assert_eq!(other_copy(me, &root), None, "another program is not a copy of ours");
        enable(old, &root).unwrap();
        take_over_folders(old, &root).unwrap();
        assert_eq!(other_copy(&old.to_uppercase(), &root), None, "its own path, in any letter case");
        assert_eq!(other_copy(me, &root).and_then(|o| o.program), Some(old.into()));
        enable(me, &root).unwrap();
        assert_eq!(other_copy(me, &root), None);
        disable(&root).unwrap();
        for class in ["Directory", "Drive"] {
            assert_eq!(verb_command(&root, &format!(r"{class}\shell\open")).as_deref(), Some(theirs.as_str()));
        }
        let _ = CURRENT_USER.remove_tree(root.trim_end_matches(r"\Classes"));
    }

    #[test]
    fn directory_open_for_packaged_apps_is_reversible() {
        let root = format!(r"Software\rustyfiles-test-directory-{}\Classes", std::process::id());
        let base = CURRENT_USER.create(&root).unwrap();
        let shell = base.create(r"Directory\shell").unwrap();
        let exe = r"C:\Program Files\rustyfiles.exe";
        let command = format!(r#""{exe}" "%1""#);
        enable(exe, &root).unwrap();
        assert_eq!(shell.get_string("").unwrap(), "open");
        assert_eq!(shell.open(r"open\command").unwrap().get_string("").unwrap(), command);
        assert_eq!(verb_command(&root, r"Drive\shell\open").as_deref(), Some(command.as_str()));
        assert_eq!(shell.open(r"open\command").unwrap().get_string("DelegateExecute").unwrap(), "");
        enable(exe, &root).unwrap();
        disable(&root).unwrap();
        assert!(shell.get_string("").is_err());
        assert!(shell.open("open").is_err());
        assert!(verb_command(&root, r"Drive\shell\open").is_none());

        // An older install has only Folder. A later choice of another handler must survive disable.
        set_command(&base, r"Folder\shell\open\command", &command).unwrap();
        assert!(add_archives(exe, &root));
        assert_eq!(shell.open(r"open\command").unwrap().get_string("").unwrap(), command);
        assert!(!add_archives(exe, &root));
        shell.create(r"open\command").unwrap().set_string("", "other.exe %1").unwrap();
        disable(&root).unwrap();
        assert_eq!(shell.open(r"open\command").unwrap().get_string("").unwrap(), "other.exe %1");
        let _ = CURRENT_USER.remove_tree(software_root(&root));
    }

    #[test]
    fn a_legacy_folder_registration_keeps_its_installed_copy_during_migration() {
        let root = format!(r"Software\rustyfiles-test-migrate-{}\Classes", std::process::id());
        let base = CURRENT_USER.create(&root).unwrap();
        let installed = std::env::temp_dir().join(format!("rustyfiles-installed-{}.exe", std::process::id()));
        std::fs::write(&installed, b"test executable path").unwrap();
        let exe = installed.display().to_string();
        let command = format!(r#""{exe}" "%1""#);
        set_command(&base, r"Folder\shell\open\command", &command).unwrap();
        set_command(&base, r"Folder\shell\explore\command", "other.exe %1").unwrap();

        assert!(add_archives(r"C:\portable\rustyfiles.exe", &root));
        assert!(verb_command(&root, r"Folder\shell\open").is_none());
        assert_eq!(verb_command(&root, r"Folder\shell\explore").as_deref(), Some("other.exe %1"));
        for class in ["Directory", "Drive"] {
            let verb = format!(r"{class}\shell\open");
            assert_eq!(verb_command(&root, &verb).as_deref(), Some(command.as_str()));
            assert_eq!(base.open(format!(r"{verb}\command")).unwrap().get_string("DelegateExecute").unwrap(), "");
        }
        for (class, shell_name) in SHELL_CLASS_VERBS {
            assert_eq!(verb_command(&root, &format!(r"{class}\shell\open")), Some(format!(r#""{exe}" "{shell_name}""#)));
        }
        for class in SHELL_PATH_CLASSES {
            assert_eq!(verb_command(&root, &format!(r"{class}\shell\open")).as_deref(), Some(command.as_str()));
        }
        assert_eq!(registered_exe(&root), Some(installed.clone()));
        assert!(!add_archives(r"C:\portable\rustyfiles.exe", &root));
        disable(&root).unwrap();
        assert_eq!(verb_command(&root, r"Folder\shell\explore").as_deref(), Some("other.exe %1"));
        let _ = CURRENT_USER.remove_tree(software_root(&root));
        let _ = std::fs::remove_file(installed);
    }

    #[test]
    fn existing_shell_place_handlers_survive_enable_and_disable() {
        let root = format!(r"Software\rustyfiles-test-shell-handlers-{}\Classes", std::process::id());
        let base = CURRENT_USER.create(&root).unwrap();
        let classes = SHELL_CLASS_VERBS.iter().map(|(class, _)| *class).chain(SHELL_PATH_CLASSES);
        for class in classes.clone() {
            let command = base.create(format!(r"{class}\shell\open\command")).unwrap();
            command.set_string("", "other.exe %1").unwrap();
            command.set_string("DelegateExecute", "other-delegate").unwrap();
        }
        let exe = r"C:\x\rustyfiles.exe";
        enable(exe, &root).unwrap();
        assert!(!add_archives(exe, &root));
        for class in classes.clone() {
            assert_eq!(verb_command(&root, &format!(r"{class}\shell\open")).as_deref(), Some("other.exe %1"), "{class}: enabling keeps the other handler");
            assert_eq!(base.open(format!(r"{class}\shell\open\command")).unwrap().get_string("DelegateExecute").unwrap(), "other-delegate");
        }
        disable(&root).unwrap();
        for class in classes {
            assert_eq!(verb_command(&root, &format!(r"{class}\shell\open")).as_deref(), Some("other.exe %1"), "{class}: disabling keeps the other handler");
            assert_eq!(base.open(format!(r"{class}\shell\open\command")).unwrap().get_string("DelegateExecute").unwrap(), "other-delegate");
        }
        let _ = CURRENT_USER.remove_tree(software_root(&root));
    }

    #[test]
    fn shell_place_delegates_without_a_command_survive_enable_and_disable() {
        for empty_command in [false, true] {
            let root = format!(r"Software\rustyfiles-test-shell-delegates-{empty_command}-{}\Classes", std::process::id());
            let base = CURRENT_USER.create(&root).unwrap();
            let classes = SHELL_CLASS_VERBS.iter().map(|(class, _)| *class).chain(SHELL_PATH_CLASSES);
            for class in classes.clone() {
                let command = base.create(format!(r"{class}\shell\open\command")).unwrap();
                command.set_string("DelegateExecute", "other-delegate").unwrap();
                if empty_command {
                    command.set_string("", "").unwrap();
                }
            }
            let exe = r"C:\x\rustyfiles.exe";
            enable(exe, &root).unwrap();
            assert!(!add_archives(exe, &root));
            for class in classes.clone() {
                assert_eq!(verb_command(&root, &format!(r"{class}\shell\open")).as_deref(), empty_command.then_some(""), "{class}: enabling keeps the delegate without adding a command");
                assert_eq!(base.open(format!(r"{class}\shell\open\command")).unwrap().get_string("DelegateExecute").unwrap(), "other-delegate");
            }
            disable(&root).unwrap();
            for class in classes {
                assert_eq!(verb_command(&root, &format!(r"{class}\shell\open")).as_deref(), empty_command.then_some(""), "{class}: disabling keeps the delegate without adding a command");
                assert_eq!(base.open(format!(r"{class}\shell\open\command")).unwrap().get_string("DelegateExecute").unwrap(), "other-delegate");
            }
            let _ = CURRENT_USER.remove_tree(software_root(&root));
        }
    }

    #[test]
    fn a_drive_handler_chosen_later_survives_disable_and_an_explicit_takeover() {
        let root = format!(r"Software\rustyfiles-test-drive-choice-{}\Classes", std::process::id());
        let base = CURRENT_USER.create(&root).unwrap();
        let exe = r"C:\x\rustyfiles.exe";
        let theirs = format!(r#""{}\System32\cmd.exe" "%1""#, std::env::var("WINDIR").unwrap());
        enable(exe, &root).unwrap();
        let shell = base.create(r"Drive\shell").unwrap();
        shell.create(r"open\command").unwrap().set_string("", &theirs).unwrap();
        shell.set_string("", "custom").unwrap();
        disable(&root).unwrap();
        assert_eq!(verb_command(&root, r"Drive\shell\open").as_deref(), Some(theirs.as_str()));
        assert_eq!(shell.get_string("").unwrap(), "custom");

        // A takeover after automatic registration saves the new choice, rather than the earlier empty command (issue 5543).
        shell.remove_tree("open").unwrap();
        shell.remove_value("").unwrap();
        enable(exe, &root).unwrap();
        let shell = base.create(r"Drive\shell").unwrap();
        shell.create(r"open\command").unwrap().set_string("", &theirs).unwrap();
        shell.set_string("", "custom").unwrap();
        take_over_folders(exe, &root).unwrap();
        take_over_folders(exe, &root).unwrap();
        disable(&root).unwrap();
        assert_eq!(verb_command(&root, r"Drive\shell\open").as_deref(), Some(theirs.as_str()));
        assert_eq!(shell.get_string("").unwrap(), "custom");
        let _ = CURRENT_USER.remove_tree(software_root(&root));
    }

    #[test]
    fn a_new_takeover_restores_the_handler_chosen_after_an_earlier_takeover() {
        for class in ["Directory", "Drive"] {
            let root = format!(r"Software\rustyfiles-test-takeover-again-{class}-{}\Classes", std::process::id());
            let base = CURRENT_USER.create(&root).unwrap();
            let shell = base.create(format!(r"{class}\shell")).unwrap();
            let verb = format!(r"{class}\shell\open");
            let before = format!(r#""{}\System32\cmd.exe" "%1""#, std::env::var("WINDIR").unwrap());
            let later = format!(r#""{}\System32\cmd.exe" /D "%1""#, std::env::var("WINDIR").unwrap());
            shell.set_string("", "before").unwrap();
            set_command(&base, &format!(r"{verb}\command"), &before).unwrap();
            let exe = r"C:\x\rustyfiles.exe";
            take_over_folders(exe, &root).unwrap();
            set_command(&base, &format!(r"{verb}\command"), &later).unwrap();
            shell.set_string("", "later").unwrap();
            disable(&root).unwrap();
            assert_eq!(verb_command(&root, &verb).as_deref(), Some(later.as_str()));
            assert_eq!(shell.get_string("").unwrap(), "later");

            take_over_folders(exe, &root).unwrap();
            take_over_folders(exe, &root).unwrap();
            disable(&root).unwrap();
            assert_eq!(verb_command(&root, &verb).as_deref(), Some(later.as_str()), "{class}: the second takeover restores the latest handler");
            assert_eq!(shell.get_string("").unwrap(), "later");
            let _ = CURRENT_USER.remove_tree(software_root(&root));
        }
    }

    #[test]
    fn an_explicit_takeover_saves_a_default_verb_chosen_after_automatic_registration() {
        for class in ["Directory", "Drive"] {
            let root = format!(r"Software\rustyfiles-test-default-takeover-{class}-{}\Classes", std::process::id());
            let base = CURRENT_USER.create(&root).unwrap();
            let exe = r"C:\x\rustyfiles.exe";
            enable(exe, &root).unwrap();
            let shell = base.create(format!(r"{class}\shell")).unwrap();
            shell.set_string("", "custom").unwrap();
            shell.create(r"custom\command").unwrap().set_string("", "other.exe %1").unwrap();
            take_over_folders(exe, &root).unwrap();
            assert_eq!(shell.get_string("").unwrap(), "open");
            disable(&root).unwrap();
            assert_eq!(shell.get_string("").unwrap(), "custom", "{class}: the later default is restored");
            assert!(verb_command(&root, &format!(r"{class}\shell\open")).is_none(), "{class}: our automatic command is removed");
            assert_eq!(shell.open(r"custom\command").unwrap().get_string("").unwrap(), "other.exe %1");
            let _ = CURRENT_USER.remove_tree(software_root(&root));
        }
    }

    #[test]
    fn disabling_keeps_a_default_verb_chosen_after_an_explicit_takeover() {
        for class in ["Directory", "Drive"] {
            let root = format!(r"Software\rustyfiles-test-default-disable-{class}-{}\Classes", std::process::id());
            let base = CURRENT_USER.create(&root).unwrap();
            let shell = base.create(format!(r"{class}\shell")).unwrap();
            shell.set_string("", "before").unwrap();
            take_over_folders(r"C:\x\rustyfiles.exe", &root).unwrap();
            shell.set_string("", "later").unwrap();
            shell.create(r"later\command").unwrap().set_string("", "other.exe %1").unwrap();
            disable(&root).unwrap();
            assert_eq!(shell.get_string("").unwrap(), "later", "{class}: the later default stays selected");
            assert!(verb_command(&root, &format!(r"{class}\shell\open")).is_none(), "{class}: our command is removed");
            assert_eq!(shell.open(r"later\command").unwrap().get_string("").unwrap(), "other.exe %1");
            let _ = CURRENT_USER.remove_tree(software_root(&root));
        }
    }

    #[test]
    fn updating_the_executable_keeps_a_later_default_verb_and_the_command_can_still_be_removed() {
        for class in ["Directory", "Drive"] {
            let root = format!(r"Software\rustyfiles-test-default-update-{class}-{}\Classes", std::process::id());
            let base = CURRENT_USER.create(&root).unwrap();
            enable(r"C:\old\rustyfiles.exe", &root).unwrap();
            let shell = base.create(format!(r"{class}\shell")).unwrap();
            shell.set_string("", "custom").unwrap();
            shell.create(r"custom\command").unwrap().set_string("", "other.exe %1").unwrap();
            enable(r"C:\new\rustyfiles.exe", &root).unwrap();
            assert_eq!(shell.get_string("").unwrap(), "custom", "{class}: updating keeps the later default");
            assert_eq!(verb_command(&root, &format!(r"{class}\shell\open")).as_deref(), Some(r#""C:\new\rustyfiles.exe" "%1""#));
            disable(&root).unwrap();
            assert!(verb_command(&root, &format!(r"{class}\shell\open")).is_none(), "{class}: our updated command is removed");
            assert_eq!(shell.get_string("").unwrap(), "custom", "{class}: turning it off keeps the later default");
            assert_eq!(shell.open(r"custom\command").unwrap().get_string("").unwrap(), "other.exe %1");
            let _ = CURRENT_USER.remove_tree(software_root(&root));
        }
    }

    /// Issues 7171, 7190 and 7363: NordVPN's command stands at the top of a folder's menu, and our "open" beside it made a double
    /// click start NordVPN.
    #[test]
    fn no_directory_open_beside_a_command_that_stands_first() {
        let root = format!(r"Software\rustyfiles-test-top-{}\Classes", std::process::id());
        let base = CURRENT_USER.create(&root).unwrap();
        let shell = base.create(r"Directory\shell").unwrap();
        let exe = r"C:\x\rustyfiles.exe";
        // registered by 1.3.5 first, the other program's command after it: ours goes at the next start
        enable(exe, &root).unwrap();
        assert!(shell.open("open").is_ok());
        let nord = shell.create("NordVPN-file-share").unwrap();
        nord.set_string("Position", "Top").unwrap();
        assert!(add_archives(exe, &root));
        assert!(shell.open("open").is_err() && shell.get_string("").is_err(), "the entry and its default are gone");
        assert!(is_enabled(&root) && shell.open("NordVPN-file-share").is_ok());
        assert!(!add_archives(exe, &root), "and it does not come back");
        // the other command gone again: folders are registered as for everyone
        shell.remove_tree("NordVPN-file-share").unwrap();
        assert!(add_archives(exe, &root));
        assert!(shell.open("open").is_ok());
        disable(&root).unwrap();
        assert!(shell.open("open").is_err() && shell.get_string("").is_err());
        let _ = CURRENT_USER.remove_tree(software_root(&root));
    }

    #[test]
    fn enabling_leaves_existing_directory_verbs_alone() {
        let root = format!(r"Software\rustyfiles-test-verbs-{}\Classes", std::process::id());
        let shell = CURRENT_USER.create(format!(r"{root}\Directory\shell")).unwrap();
        let exe = r"C:\x\rustyfiles.exe";
        shell.set_string("", "custom").unwrap();
        enable(exe, &root).unwrap();
        assert_eq!(shell.get_string("").unwrap(), "custom");
        assert!(shell.open("open").is_err());
        shell.remove_value("").unwrap();
        shell.create(r"open\command").unwrap().set_string("DelegateExecute", "other").unwrap();
        add_archives(exe, &root);
        disable(&root).unwrap();
        let k = shell.open(r"open\command").unwrap();
        assert_eq!(k.get_string("DelegateExecute").unwrap(), "other");
        assert!(k.get_string("").is_err());
        let _ = CURRENT_USER.remove_tree(software_root(&root));
    }

    #[test]
    fn enable_disable_in_scratch_key() {
        let root = format!(r"Software\rustyfiles-test-{}\Classes", std::process::id());
        enable(r"C:\x\rustyfiles.exe", &root).unwrap();
        assert!(is_enabled(&root));
        let k = CURRENT_USER.open(format!(r"{root}\{WIN_E_CLSID}\shell\opennewwindow\command")).unwrap();
        assert_eq!(k.get_string("").unwrap(), "\"C:\\x\\rustyfiles.exe\"");
        // the desktop Recycle Bin runs this verb (issue 2577)
        assert_eq!(verb_command(&root, &format!(r"{RECYCLE_BIN_CLSID}\shell\open")).as_deref(), Some(r#""C:\x\rustyfiles.exe" "shell:RecycleBinFolder""#));
        // the desktop This PC icon runs this verb too (issue 2577)
        assert_eq!(verb_command(&root, &format!(r"{THIS_PC_CLSID}\shell\open")).as_deref(), Some(r#""C:\x\rustyfiles.exe" "shell:MyComputerFolder""#));
        // Windows' own archive handlers stay Explorer's
        assert!(!ARCHIVE_VERBS.iter().any(|v| ours(&root, v)));
        assert!(app_registered(r"C:\x\rustyfiles.exe", &root));
        let fa = CURRENT_USER.open(format!(r"Software\rustyfiles-test-{}\rustyfiles\Capabilities\FileAssociations", std::process::id())).unwrap();
        assert_eq!(fa.get_string(".zip").unwrap(), PROGID);
        // an older registration: its archive verb overrides go
        let base = CURRENT_USER.create(&root).unwrap();
        set_command(&base, &format!(r"{}\command", ARCHIVE_VERBS[1]), r#""C:\x\rustyfiles.exe" "%1""#).unwrap();
        assert!(add_archives(r"C:\x\rustyfiles.exe", &root));
        assert!(!ours(&root, ARCHIVE_VERBS[1]));
        assert!(!add_archives(r"C:\x\rustyfiles.exe", &root)); // nothing left to do
        // an older registration with no shell class verbs gains them (issue 2577)
        let _ = base.remove_tree(format!(r"{RECYCLE_BIN_CLSID}\shell\open"));
        let _ = base.remove_tree(format!(r"{THIS_PC_CLSID}\shell\open"));
        assert!(add_archives(r"C:\x\rustyfiles.exe", &root));
        assert!(ours(&root, &format!(r"{RECYCLE_BIN_CLSID}\shell\open")));
        assert!(ours(&root, &format!(r"{THIS_PC_CLSID}\shell\open")));
        assert!(!add_archives(r"C:\x\rustyfiles.exe", &root)); // nothing left to do
        // A partial legacy registration still migrates when only explore remains (issue 97).
        disable(&root).unwrap();
        set_command(&base, r"Folder\shell\explore\command", r#""C:\x\rustyfiles.exe" "%1""#).unwrap();
        assert!(heal(&std::env::current_exe().unwrap().display().to_string(), &root));
        assert!(is_enabled(&root));
        disable(&root).unwrap();
        assert!(!is_enabled(&root));
        assert_eq!(verb_command(&root, &format!(r"{RECYCLE_BIN_CLSID}\shell\open")), None);
        assert_eq!(verb_command(&root, &format!(r"{THIS_PC_CLSID}\shell\open")), None);
        assert!(!ARCHIVE_VERBS.iter().any(|v| ours(&root, v)));
        assert!(!app_registered(r"C:\x\rustyfiles.exe", &root));
        assert!(CURRENT_USER.open(format!(r"{root}\{PROGID}")).is_err());
        // another app's archive verb survives
        set_command(&base, &format!(r"{}\command", ARCHIVE_VERBS[0]), r"C:\7z\7zFM.exe %1").unwrap();
        // another app's shell class verbs survive too
        set_command(&base, &format!(r"{RECYCLE_BIN_CLSID}\shell\open\command"), r"C:\other\other.exe").unwrap();
        set_command(&base, &format!(r"{THIS_PC_CLSID}\shell\open\command"), r"C:\other\other.exe").unwrap();
        disable(&root).unwrap();
        assert!(CURRENT_USER.open(format!(r"{root}\{}\command", ARCHIVE_VERBS[0])).is_ok());
        assert_eq!(verb_command(&root, &format!(r"{RECYCLE_BIN_CLSID}\shell\open")).as_deref(), Some(r"C:\other\other.exe"));
        assert_eq!(verb_command(&root, &format!(r"{THIS_PC_CLSID}\shell\open")).as_deref(), Some(r"C:\other\other.exe"));
        let _ = CURRENT_USER.remove_tree(format!(r"Software\rustyfiles-test-{}", std::process::id()));
        assert!(should_forward_to_explorer("::{26EE0668-A00A-44D7-9371-BEB064C98683}"));
        assert!(is_shell_place("::{26EE0668-A00A-44D7-9371-BEB064C98683}"));
        assert!(is_shell_place("\"shell:::{26EE0668-A00A-44D7-9371-BEB064C98683}\""));
        assert!(is_shell_place("Shell:Fonts"));
        assert!(!is_shell_place(r"C:\Users"));
        assert!(!is_shell_place(r"\\nas\share"));
        assert!(!should_forward_to_explorer(r"C:\Windows"));
    }

    /// Issue 5789: "Open with" and Default apps show the icon chosen in Settings, also after an update, and the program's own again
    /// when the choice is taken back.
    #[test]
    fn open_with_shows_the_chosen_app_icon() {
        let root = format!(r"Software\rustyfiles-openwith-{}\Classes", std::process::id());
        let key = format!(r"{root}\{PROGID}\Application");
        let icon = || CURRENT_USER.open(&key).unwrap().get_string("ApplicationIcon").unwrap();
        // (a program with an icon that is on every PC)
        let folder = format!(r"{}\explorer.exe", std::env::var("WINDIR").unwrap());
        assert!(!set_app_icon(Some(&folder), &root));
        assert!(CURRENT_USER.open(&key).is_err(), "choosing an icon registers nothing");
        enable(r"C:\x\rustyfiles.exe", &root).unwrap();
        assert_eq!(icon(), r#""C:\x\rustyfiles.exe",0"#);
        assert!(set_app_icon(Some(&folder), &root));
        assert_eq!(icon(), format!("\"{folder}\",0"));
        assert!(!set_app_icon(Some(&folder), &root), "nothing to do the second time");
        enable(r"C:\y\rustyfiles.exe", &root).unwrap();
        assert_eq!(icon(), format!("\"{folder}\",0"), "an update keeps it");
        assert!(set_app_icon(None, &root));
        assert_eq!(icon(), r#""C:\y\rustyfiles.exe",0"#, "the program that the entry opens now");
        enable(r"C:\z\rustyfiles.exe", &root).unwrap();
        assert_eq!(icon(), r#""C:\z\rustyfiles.exe",0"#, "the program's own icon follows the program");
        // the chosen file was deleted: the program's own rather than a blank page
        assert!(set_app_icon(Some(r"Z:\gone\mine.ico"), &root));
        enable(r"C:\z\rustyfiles.exe", &root).unwrap();
        assert_eq!(icon(), r#""C:\z\rustyfiles.exe",0"#);
        disable(&root).unwrap();
        let _ = CURRENT_USER.remove_tree(root.trim_end_matches(r"\Classes"));
    }

    /// Issue 4877: an icon the user gave the archives is still there after an update, which registers again.
    #[test]
    fn an_update_keeps_the_users_own_archive_icon() {
        let root = format!(r"Software\rustyfiles-icon-{}\Classes", std::process::id());
        let key = format!(r"{root}\{PROGID}\DefaultIcon");
        let icon = || CURRENT_USER.open(&key).unwrap().get_string("").unwrap();
        let zip = r"%SystemRoot%\system32\zipfldr.dll";
        enable(r"C:\x\rustyfiles.exe", &root).unwrap();
        assert_eq!(icon(), zip, "a new registration has the zip folder icon");
        // (a program with an icon that is on every PC)
        let own = format!(r#""{}\explorer.exe",0"#, std::env::var("WINDIR").unwrap());
        CURRENT_USER.create(&key).unwrap().set_string("", &own).unwrap();
        enable(r"C:\y\rustyfiles.exe", &root).unwrap();
        assert_eq!(icon(), own);
        assert_eq!(verb_command(&root, &format!(r"{PROGID}\shell\open")).as_deref(), Some(r#""C:\y\rustyfiles.exe" "%1""#), "the rest is written again");
        // its program was uninstalled: the zip folder icon rather than a blank page
        CURRENT_USER.create(&key).unwrap().set_string("", r#""Z:\uninstalled\WinRAR.exe",0"#).unwrap();
        enable(r"C:\y\rustyfiles.exe", &root).unwrap();
        assert_eq!(icon(), zip);
        disable(&root).unwrap();
        let _ = CURRENT_USER.remove_tree(root.trim_end_matches(r"\Classes"));
    }

    #[test]
    fn an_archive_icon_that_can_be_shown_is_kept() {
        assert!(!keeps_icon(None) && !keeps_icon(Some("")) && !keeps_icon(Some("  ")));
        assert!(keeps_icon(Some(r"%WINDIR%\explorer.exe")) && keeps_icon(Some(r"%WINDIR%\explorer.exe,-100")));
        assert!(keeps_icon(Some("imageres.dll,-174")), "found by Windows itself");
        assert!(!keeps_icon(Some(r"Z:\uninstalled\WinRAR.exe,0")));
    }

    #[test]
    fn a_registration_from_before_an_archive_type_was_added_gains_it() {
        let root = format!(r"Software\rustyfiles-types-{}\Classes", std::process::id());
        let fa = format!(r"Software\rustyfiles-types-{}\rustyfiles\Capabilities\FileAssociations", std::process::id());
        let progids = format!(r"{root}\.gz\OpenWithProgids");
        enable(r"C:\x\rustyfiles.exe", &root).unwrap();
        assert_eq!(CURRENT_USER.open(&fa).unwrap().get_string(".gz").unwrap(), PROGID);
        assert!(CURRENT_USER.open(&progids).unwrap().get_string(PROGID).is_ok());
        // as a version that did not offer itself for .gz left it
        CURRENT_USER.options().read().write().open(&fa).unwrap().remove_value(".gz").unwrap();
        CURRENT_USER.options().read().write().open(&progids).unwrap().remove_value(PROGID).unwrap();
        assert!(!app_registered(r"C:\x\rustyfiles.exe", &root));
        assert!(add_archives(r"C:\x\rustyfiles.exe", &root));
        assert_eq!(CURRENT_USER.open(&fa).unwrap().get_string(".gz").unwrap(), PROGID);
        assert!(CURRENT_USER.open(&progids).unwrap().get_string(PROGID).is_ok());
        assert!(!add_archives(r"C:\x\rustyfiles.exe", &root), "nothing left to do");
        disable(&root).unwrap();
        let _ = CURRENT_USER.remove_tree(format!(r"Software\rustyfiles-types-{}", std::process::id()));
    }

    #[test]
    fn heals_a_missing_exe() {
        let root = format!(r"Software\rustyfiles-heal-{}\Classes", std::process::id());
        let me = std::env::current_exe().unwrap().display().to_string();
        enable(r"C:\yok\rustyfiles.exe", &root).unwrap();
        assert_eq!(registered_exe(&root), Some(std::path::PathBuf::from(r"C:\yok\rustyfiles.exe")));
        // current_exe is a test binary: name it like the app for the "is it ours" check
        let fake = std::env::temp_dir().join(format!("rustyfiles-heal-{}.exe", std::process::id()));
        std::fs::copy(&me, &fake).unwrap();
        assert!(heal(&fake.display().to_string(), &root));
        assert_eq!(registered_exe(&root), Some(fake.clone()));
        assert_eq!(verb_command(&root, r"Directory\shell\open"), verb_command(&root, r"Drive\shell\open"));
        assert!(verb_command(&root, r"Folder\shell\open").is_none());
        assert!(!heal(&fake.display().to_string(), &root)); // already fine
        let _ = CURRENT_USER.remove_tree(format!(r"Software\rustyfiles-heal-{}", std::process::id()));
        let _ = std::fs::remove_file(&fake);
    }

    #[test]
    fn forward_loop_guard() {
        let log = std::env::temp_dir().join(format!("rf-fwd-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&log);
        assert!(!forwarded_within(&log, r"\\nas", 1_000, 5_000));
        note_in(&log, r"\\nas", 1_000);
        assert!(forwarded_within(&log, r"\\nas", 4_000, 5_000));
        assert!(!forwarded_within(&log, r"\\nas", 9_000, 5_000)); // long ago: forward again
        assert!(!forwarded_within(&log, r"\\other", 2_000, 5_000));
        for i in 0..20 {
            note_in(&log, &format!("x{i}"), 2_000 + i);
        }
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 8); // bounded
        let _ = std::fs::remove_file(&log);
    }

    /// Issue 2194: turning the registration off removes what registration wrote outside the
    /// PROGID tree too: each extension's `OpenWithProgids` value and the `RegisteredApplications`
    /// entry. (`Key::open` is read-only in windows-registry, so removing through it failed silently.)
    #[test]
    fn disable_removes_the_archive_registration_values() {
        let root = format!(r"Software\rustyfiles-test-unreg-{}\Classes", std::process::id());
        let software = format!(r"Software\rustyfiles-test-unreg-{}", std::process::id());
        enable(r"C:\x\rustyfiles.exe", &root).unwrap();
        assert!(CURRENT_USER.open(format!(r"{root}\.zip\OpenWithProgids")).and_then(|k| k.get_string(PROGID)).is_ok());
        assert!(CURRENT_USER.open(format!(r"{software}\RegisteredApplications")).and_then(|k| k.get_string(APP_NAME)).is_ok());
        disable(&root).unwrap();
        assert!(CURRENT_USER.open(format!(r"{root}\.zip\OpenWithProgids")).and_then(|k| k.get_string(PROGID)).is_err(), "the .zip OpenWithProgids value stays");
        assert!(CURRENT_USER.open(format!(r"{software}\RegisteredApplications")).and_then(|k| k.get_string(APP_NAME)).is_err(), "the RegisteredApplications entry stays");
        let _ = CURRENT_USER.remove_tree(software);
    }
}
