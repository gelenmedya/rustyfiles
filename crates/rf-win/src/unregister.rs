//! Scoop removes the files without running Velopack's uninstall hook (discussion 7662).
//! A second copy may still be installed. Check each command separately, even if Folder is already gone.

use crate::{default_fm as fm, dialog_reg, dialogs, shell_switch};
use anyhow::{Context, Result};
use std::path::Path;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
use windows_registry::CURRENT_USER;

/// Only registrations are removed. A package manager owns the files and the user's settings stay where they are.
pub fn for_this_copy() -> Result<()> {
    let exe = std::env::current_exe()?;
    let classes = registry(fm::CLASSES, &exe);
    let task = sign_in_task(&exe).context("Checking the sign-in task");
    let shell = restore_shell(&exe).context("Restoring File Explorer");
    classes.and(task).and(shell)
}

fn optional<T>(result: windows::core::Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() || e.code() == ERROR_PATH_NOT_FOUND.to_hresult() => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn value(key: &str, name: &str) -> Result<Option<String>> {
    optional(CURRENT_USER.open(key).and_then(|k| k.get_string(name))).with_context(|| format!(r"Reading HKCU\{key}\{name}"))
}

fn remove_value(key: &str, name: &str) -> Result<()> {
    optional(CURRENT_USER.options().write().open(key).and_then(|k| k.remove_value(name)))
        .with_context(|| format!(r"Removing HKCU\{key}\{name}"))?;
    Ok(())
}

fn remove_tree(key: &str) -> Result<()> {
    optional(CURRENT_USER.remove_tree(key)).with_context(|| format!(r"Removing HKCU\{key}"))?;
    Ok(())
}

// Even an empty per-user CLSID can hide Windows' own class. Keep sibling verbs and values (discussion 7662).
fn remove_empty(key: &str) -> Result<()> {
    if let Some(k) = optional(CURRENT_USER.open(key))?
        && k.keys()?.next().is_none() && k.values()?.next().is_none()
    {
        remove_tree(key)?;
    }
    Ok(())
}

// Scoop's current junction and the version folder can name the same program (issue 2173).
fn same_file(a: &Path, b: &Path) -> bool {
    if !a.is_absolute() || !b.is_absolute() {
        return false;
    }
    a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
        || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a.as_os_str().eq_ignore_ascii_case(b.as_os_str()))
}

fn starts(command: &str, exe: &Path) -> bool {
    fm::program_of(command).is_some_and(|p| same_file(&p, exe))
}

fn owns_verb(verb: &str, exe: &Path) -> Result<bool> {
    let key = format!(r"{verb}\command");
    Ok(value(&key, "")?.is_some_and(|c| starts(&c, exe)) && value(&key, "DelegateExecute")?.is_none_or(|v| v.is_empty()))
}

fn remove_verb(class: &str, name: &str, exe: &Path) -> Result<()> {
    let shell = format!(r"{class}\shell");
    let verb = format!(r"{shell}\{name}");
    if owns_verb(&verb, exe)? {
        if name == fm::MENU_VERB {
            remove_tree(&verb)?;
        } else {
            remove_tree(&format!(r"{verb}\command"))?;
            remove_empty(&verb)?;
        }
        remove_empty(&shell)?;
        remove_empty(class)?;
    }
    Ok(())
}

fn link_scheme(classes: &str, exe: &Path) -> Result<()> {
    let scheme = format!(r"{classes}\rustyfiles");
    if owns_verb(&format!(r"{scheme}\shell\open"), exe)? {
        remove_tree(&scheme)?;
    }
    Ok(())
}

fn give_back(classes: &str, exe: &Path, (class, default, command, saved): (&str, &str, &str, &str)) -> Result<()> {
    let shell = format!(r"{classes}\{class}\shell");
    let verb = format!(r"{shell}\open");
    if !owns_verb(&verb, exe)? {
        return Ok(());
    }
    let backup = fm::backup_key(classes);
    let had_backup = value(&backup, saved)?.is_some();
    let old = if had_backup { value(&backup, command)? } else { None };
    let can_restore = old.as_ref().is_some_and(|c| c.is_empty() || (!starts(c, exe) && fm::command_still_works(c)));
    // A different default verb can have been chosen since we took over just the open command (issue 5543).
    if value(&shell, "")?.is_some_and(|v| v.eq_ignore_ascii_case("open")) {
        let before = if can_restore { value(&backup, default)? } else { None };
        match before.filter(|v| !v.is_empty()) {
            Some(v) => CURRENT_USER.options().write().open(&shell)?.set_string("", v)?,
            None => remove_value(&shell, "")?,
        }
    }
    if let Some(old) = old.filter(|c| can_restore && !c.is_empty()) {
        let key = format!(r"{verb}\command");
        remove_value(&key, "DelegateExecute")?;
        CURRENT_USER.options().write().open(key)?.set_string("", old)?;
    } else {
        remove_verb(&format!(r"{classes}\{class}"), "open", exe)?;
    }
    if had_backup {
        for name in [default, command, saved] {
            remove_value(&backup, name)?;
        }
        if class == "Directory" {
            remove_value(&backup, "AutoDirectory")?;
        }
    }
    Ok(())
}

fn archives(classes: &str, exe: &Path) -> Result<()> {
    let progid = format!(r"{classes}\{}", fm::PROGID);
    if !owns_verb(&format!(r"{progid}\shell\open"), exe)? {
        return Ok(());
    }
    for ext in fm::ARCHIVE_EXTS {
        remove_value(&format!(r"{classes}\{ext}\OpenWithProgids"), fm::PROGID)?;
    }
    let root = fm::software_root(classes);
    let apps = format!(r"{root}\RegisteredApplications");
    let caps = format!(r"{root}\rustyfiles\Capabilities");
    if value(&apps, fm::APP_NAME)?.is_some_and(|v| v.eq_ignore_ascii_case(&caps)) {
        remove_value(&apps, fm::APP_NAME)?;
    }
    // FolderHandlerBackup lives next to Capabilities and may still belong to another copy.
    remove_tree(&caps)?;
    remove_tree(&progid)
}

fn dialog(classes: &str, id: &str, exe: &Path) -> Result<()> {
    let server = dialog_reg::server_key(classes, id);
    let Some(path) = value(&server, "")? else { return Ok(()) };
    let dll = Path::new(path.trim_matches('"'));
    if !dll.is_absolute() || !dll.file_name().is_some_and(|f| f.eq_ignore_ascii_case(dialog_reg::DLL_NAME)) {
        return Ok(());
    }
    // Follow the DLL's own choice of program (rf-dialog, issue 2173). The shared DLL stays for apps that cached its path.
    let mut owner = dll.with_file_name("rustyfiles.exe");
    if !owner.try_exists()? {
        match std::fs::read_to_string(dll.with_file_name("rustyfiles-exe.txt")) {
            Ok(path) => owner = path.trim().into(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        }
    }
    if same_file(&owner, exe) {
        remove_tree(&server)?;
        remove_empty(&format!(r"{classes}\CLSID\{id}"))?;
    }
    Ok(())
}

fn registry(classes: &str, exe: &Path) -> Result<()> {
    // Keep going after a failure. A broken folder registration must not prevent Open and Save from working (discussion 7662).
    let mut result = Ok(());
    let mut attempt = |r: Result<()>| {
        if let Err(e) = r {
            result = Err(e);
        }
    };
    for verb in ["open", "explore"] {
        attempt(remove_verb(&format!(r"{classes}\Folder"), verb, exe));
    }
    for verb in fm::ARCHIVE_VERBS {
        if let Some(class) = verb.strip_suffix(r"\shell\open") {
            attempt(remove_verb(&format!(r"{classes}\{class}"), "open", exe));
        }
    }
    attempt(remove_verb(&format!(r"{classes}\{}", fm::WIN_E_CLSID), "opennewwindow", exe));
    for (clsid, _) in fm::SHELL_CLASS_VERBS {
        attempt(remove_verb(&format!(r"{classes}\{clsid}"), "open", exe));
    }
    for class in fm::HANDLER_CLASSES {
        attempt(give_back(classes, exe, class));
    }
    for class in fm::MENU_CLASSES {
        attempt(remove_verb(&format!(r"{classes}\{class}"), fm::MENU_VERB, exe));
    }
    attempt(archives(classes, exe));
    attempt(link_scheme(classes, exe));
    for id in dialog_reg::CLSIDS {
        attempt(dialog(classes, id, exe));
    }
    let run = format!(r"{}\Microsoft\Windows\CurrentVersion\Run", fm::software_root(classes));
    for name in ["rustyfiles", "DirectLook"] {
        attempt(value(&run, name).and_then(|cmd| {
            if cmd.is_some_and(|c| starts(&c, exe) || (name == "DirectLook" && starts(&c, &exe.with_file_name("directlook.exe")))) {
                remove_value(&run, name)?;
            }
            Ok(())
        }));
    }
    result
}

fn restore_shell(exe: &Path) -> Result<()> {
    let guard = exe.with_file_name(shell_switch::GUARD_FILE);
    if value(shell_switch::WINLOGON, "Shell")?.is_some_and(|v| same_file(Path::new(v.trim().trim_matches('"')), &guard)) {
        remove_value(shell_switch::WINLOGON, "Shell")?;
        shell_switch::restore_explorer()?;
    }
    Ok(())
}

// The task and the Run value can survive independently (issue 3279). The name alone does not tell us which copy starts.
fn sign_in_task(exe: &Path) -> Result<()> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::System::TaskScheduler::{IExecAction, ITaskService, TASK_ACTION_EXEC, TaskScheduler};
    use windows::Win32::System::Variant::VARIANT;
    use windows::core::{BSTR, Interface};

    crate::shell::ensure_com();
    // SAFETY: All interfaces stay on this thread. COM fills the local count, action type and strings.
    unsafe {
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let empty = VARIANT::default();
        service.Connect(&empty, &empty, &empty, &empty)?;
        let root = service.GetFolder(&BSTR::from(r"\"))?;
        let name = BSTR::from(dialogs::sign_in_task_name());
        let Some(task) = optional(root.GetTask(&name))? else { return Ok(()) };
        let actions = task.Definition()?.Actions()?;
        let mut count = 0;
        actions.Count(&mut count)?;
        if count != 1 {
            return Ok(());
        }
        let action = actions.get_Item(1)?;
        let mut kind = Default::default();
        action.Type(&mut kind)?;
        if kind == TASK_ACTION_EXEC {
            let exec = action.cast::<IExecAction>()?;
            let (mut path, mut args) = (BSTR::new(), BSTR::new());
            exec.Path(&mut path)?;
            exec.Arguments(&mut args)?;
            if args.to_string() == "--background" && same_file(Path::new(&path.to_string()), exe) {
                optional(root.DeleteTask(&name, 0))?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = r"C:\Scoop apps\rustyfiles\current\current\rustyfiles.exe";
    const OTHER: &str = r#""C:\Other\rustyfiles.exe" "%1""#;

    #[test]
    fn the_scoop_junction_and_the_version_folder_name_the_same_program() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("rf-unregister-junction-{}", std::process::id()));
        let version = dir.join("1.3.5");
        let link = dir.join("current");
        let exe = version.join(r"current\rustyfiles.exe");
        std::fs::create_dir_all(version.join("current"))?;
        std::fs::write(&exe, b"x")?;
        let out = std::process::Command::new("cmd").args(["/D", "/C", "mklink", "/J"]).arg(&link).arg(&version).output()?;
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let path = link.join(r"current\rustyfiles.exe");
        assert!(starts(&format!(r#""{}" "%1""#, path.display()), &exe));
        assert!(!starts(&format!(r#""another.exe" "{}""#, path.display()), &exe));
        std::fs::remove_dir(link)?;
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn each_folder_command_is_checked_even_when_another_copy_opens_folders() -> Result<()> {
        let root = format!(r"Software\rf-unregister-folders-{}", std::process::id());
        let classes = format!(r"{root}\Classes");
        let exe = Path::new(EXE);
        registry(&classes, exe)?;
        assert!(CURRENT_USER.open(&root).is_err(), "nothing to undo");
        fm::enable(EXE, &classes)?;
        fm::add_menu_entry(EXE, "Open in rustyfiles", &classes)?;
        crate::link_scheme::register(EXE, &classes)?;
        let base = CURRENT_USER.open(&classes)?;
        base.create(r"Folder\shell\open\command")?.set_string("", OTHER)?;
        base.create(r"Directory\shell\rustyfiles.open\command")?.set_string("", OTHER)?;
        base.create(format!(r"{}\shell\other", fm::WIN_E_CLSID))?.set_string("", "keep")?;
        let run = CURRENT_USER.create(format!(r"{root}\Microsoft\Windows\CurrentVersion\Run"))?;
        run.set_string("rustyfiles", OTHER)?;
        run.set_string("DirectLook", format!(r#""{}" --background"#, exe.with_file_name("directlook.exe").display()))?;
        registry(&classes, exe)?;
        registry(&classes, exe)?;
        assert_eq!(fm::verb_command(&classes, r"Folder\shell\open").as_deref(), Some(OTHER));
        assert!(fm::verb_command(&classes, r"Folder\shell\explore").is_none());
        assert!(fm::verb_command(&classes, r"Directory\shell\open").is_none());
        assert!(fm::verb_command(&classes, &format!(r"{}\shell\opennewwindow", fm::WIN_E_CLSID)).is_none());
        assert!(base.open(fm::THIS_PC_CLSID).is_err());
        assert_eq!(base.open(format!(r"{}\shell\other", fm::WIN_E_CLSID))?.get_string("")?, "keep");
        assert!(fm::menu_entry_on(&classes));
        assert!(fm::verb_command(&classes, r"Drive\shell\rustyfiles.open").is_none());
        assert!(base.open(fm::PROGID).is_err() && base.open("rustyfiles").is_err());
        assert!(base.open(r".zip\OpenWithProgids")?.get_string(fm::PROGID).is_err());
        assert_eq!(run.get_string("rustyfiles")?, OTHER);
        assert!(run.get_string("DirectLook").is_err());
        CURRENT_USER.remove_tree(root)?;
        Ok(())
    }

    #[test]
    fn a_saved_command_returns_only_where_this_copy_still_opens_the_folder() -> Result<()> {
        let root = format!(r"Software\rf-unregister-saved-{}", std::process::id());
        let classes = format!(r"{root}\Classes");
        let base = CURRENT_USER.create(&classes)?;
        for class in ["Directory", "Drive"] {
            base.create(format!(r"{class}\shell\open\command"))?.set_string("", "old.exe")?;
        }
        fm::take_over_folders(EXE, &classes)?;
        base.create(r"Drive\shell\open\command")?.set_string("", OTHER)?;
        base.create(r"Directory\shell")?.set_string("", "later")?;
        registry(&classes, Path::new(EXE))?;
        assert_eq!(fm::verb_command(&classes, r"Directory\shell\open").as_deref(), Some("old.exe"));
        assert_eq!(base.open(r"Directory\shell")?.get_string("")?, "later");
        assert_eq!(fm::verb_command(&classes, r"Drive\shell\open").as_deref(), Some(OTHER));
        assert_eq!(CURRENT_USER.open(fm::backup_key(&classes))?.get_string("DriveOpenCommand")?, "old.exe");
        CURRENT_USER.remove_tree(root)?;
        Ok(())
    }

    #[test]
    fn a_failed_read_is_reported_and_the_other_dialog_is_still_checked() -> Result<()> {
        let root = format!(r"Software\rf-unregister-dialogs-{}", std::process::id());
        let classes = format!(r"{root}\Classes");
        let file = std::env::temp_dir().join(format!("rf-unregister-dialogs-{}", std::process::id()));
        std::fs::create_dir_all(&file)?;
        let dll = file.join(dialog_reg::DLL_NAME);
        let owner = file.join("rustyfiles-exe.txt");
        std::fs::write(&dll, b"dll")?;
        std::fs::write(&owner, EXE)?;
        dialog_reg::enable(&dll.to_string_lossy(), &classes)?;
        let [open, save] = dialog_reg::CLSIDS.map(|id| dialog_reg::server_key(&classes, id));
        let first = CURRENT_USER.create(&open)?;
        first.set_u32("", 1)?;
        assert!(registry(&classes, Path::new(EXE)).is_err());
        assert!(CURRENT_USER.open(save).is_err());
        assert!(CURRENT_USER.open(format!(r"{classes}\CLSID\{}", dialog_reg::CLSIDS[1])).is_err());
        first.set_string("", dll.to_string_lossy())?;
        std::fs::write(&owner, r"C:\Other\rustyfiles.exe")?;
        registry(&classes, Path::new(EXE))?;
        assert_eq!(first.get_string("")?, dll.to_string_lossy());
        assert!(dll.exists() && owner.exists());
        CURRENT_USER.remove_tree(root)?;
        std::fs::remove_dir_all(file)?;
        Ok(())
    }
}
