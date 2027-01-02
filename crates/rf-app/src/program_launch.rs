//! Shared Windows launch path for toolbar commands and file drops.

#[cfg(windows)]
use std::ffi::OsStr;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use gpui::{App, Window};

use crate::i18n::tx;

#[cfg(windows)]
pub(crate) fn split_arguments(text: &str) -> anyhow::Result<Vec<OsString>> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::UI::Shell::CommandLineToArgvW;
    use windows::core::PCWSTR;

    // Windows parses argv[0] differently, so supply a dummy executable name.
    anyhow::ensure!(!text.contains('\0'), "Invalid command arguments");
    let line = format!("program {text}");
    let wide: Vec<u16> = OsStr::new(&line).encode_wide().chain([0]).collect();
    let mut count = 0;
    unsafe {
        let argv = CommandLineToArgvW(PCWSTR(wide.as_ptr()), &mut count);
        if argv.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        let args = std::slice::from_raw_parts(argv, count as usize).iter().skip(1)
            .map(|p| OsString::from_wide(p.as_wide())).collect();
        let _ = LocalFree(Some(HLOCAL(argv.cast())));
        Ok(args)
    }
}

#[cfg(not(windows))]
pub(crate) fn split_arguments(text: &str) -> anyhow::Result<Vec<OsString>> {
    anyhow::ensure!(!text.contains('\0'), "Invalid command arguments");
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in text.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !cur.is_empty() {
                    args.push(OsString::from(std::mem::take(&mut cur)));
                }
            }
            None => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        args.push(OsString::from(cur));
    }
    Ok(args)
}

/// One argument for [`launch`]: text the user wrote in the command, or a path rustyfiles put in (a selected file, the folder; for a
/// word of the search also what was typed after it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Arg {
    Text(OsString),
    Path(OsString),
}

/// A path for cmd.exe, in double quotes: inside them `(`, `)` and spaces are plain characters (issue 1290: "a(bc).txt" was refused).
/// The characters that would still end the quoted text or reach cmd's own parsing inside it are refused before this (`"`, `%`, `!`,
/// `^`, `&`, `|`, `<`, `>`, line breaks). A path ending in a backslash (a drive root, `C:\`) gets a second one, so that a program
/// cmd starts with it does not read `\"` as an escaped quote.
#[cfg(windows)]
fn quoted_for_cmd(path: &OsStr) -> OsString {
    let mut q = OsString::from("\"");
    q.push(path);
    if path.to_string_lossy().ends_with('\\') {
        q.push("\\");
    }
    q.push("\"");
    q
}

const PROGRAM_EXTS: [&str; 5] = ["exe", "com", "bat", "cmd", "lnk"];

pub(crate) fn accepts_program(path: &Path) -> bool {
    path.extension().is_some_and(|e| PROGRAM_EXTS.iter().any(|ext| e.eq_ignore_ascii_case(ext)))
}

/// [`accepts_program`] for an extension that is lower case already, as `Entry::ext` is: a row being drawn has that and no path yet.
pub(crate) fn accepts_program_ext(ext: &str) -> bool {
    PROGRAM_EXTS.contains(&ext)
}

/// Whether files dropped on `path` go to its type's drop handler, as Explorer gives them (a Python script runs with them, a zip takes
/// them in; issue 865). Programs and shortcuts are not asked here: [`accepts_program`] starts them itself. Remembered per extension
/// for a minute: every row of the list asks while it is drawn, and a type installed meanwhile is seen soon enough.
pub(crate) fn takes_drops(path: &Path) -> bool {
    let Some(ext) = path.extension().map(|e| e.to_string_lossy().to_lowercase()) else { return false };
    takes_drops_ext(&ext, || Some(path.to_path_buf()))
}

/// [`takes_drops`] for a lower-case extension, as `Entry::ext` is. The path is made only when the remembered answer is missing or a
/// minute old, because the registry is asked by extension: a row whose type was asked about lately needs no path at all. `None` from
/// `path` (the item has no path here) answers no and remembers nothing, since that says nothing about the type.
pub(crate) fn takes_drops_ext(ext: &str, path: impl FnOnce() -> Option<PathBuf>) -> bool {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};
    static SEEN: OnceLock<Mutex<HashMap<String, (bool, Instant)>>> = OnceLock::new();
    if ext.is_empty() {
        return false;
    }
    let mut seen = SEEN.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner());
    if let Some(&(yes, at)) = seen.get(ext)
        && at.elapsed() < Duration::from_secs(60)
    {
        return yes;
    }
    let Some(path) = path() else { return false };
    let yes = rf_win::fileactions::has_drop_handler(&path);
    seen.insert(ext.to_owned(), (yes, Instant::now()));
    yes
}

/// What [`checked`] let through.
struct Ready {
    exe: PathBuf,
    /// Those of a shortcut first.
    arguments: Vec<Arg>,
    folder: Option<PathBuf>,
}

fn is_cmd(exe: &Path) -> bool {
    exe.file_stem().is_some_and(|s| s.eq_ignore_ascii_case("cmd"))
}

/// The program behind `program` (a shortcut's target) with everything it gets, once no path among that can be read as a command; or the
/// directory a shortcut points to.
fn checked(program: PathBuf, arguments: Vec<Arg>, folder: Option<PathBuf>) -> anyhow::Result<Result<Ready, PathBuf>> {
    let uses_paths = arguments.iter().any(|a| matches!(a, Arg::Path(_)));
    let (exe, existing, working_dir) = if program.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) {
        let shortcut = rf_win::shortcut::resolve(&program)?;
        if shortcut.target.is_dir() {
            return Ok(Err(shortcut.target));
        }
        (shortcut.target, split_arguments(&shortcut.args)?, Some(shortcut.working_dir))
    } else {
        (program, Vec::new(), None)
    };
    anyhow::ensure!(exe.is_absolute() && accepts_program(&exe) && rf_win::runfind::is_program_file(&exe),
        "{}", tx("Program bulunamadı.", "Program not found."));
    // Command can quote paths for an executable or a batch file. Explicit shell command
    // evaluation has its own syntax and must not interpret characters from filenames: cmd gets
    // the paths in double quotes, and a path with a character that would reach cmd's parsing
    // even there is refused.
    if uses_paths && is_cmd(&exe) {
        anyhow::ensure!(
            !arguments.iter().any(|a| matches!(a, Arg::Path(p) if p.to_string_lossy().contains(['&', '|', '<', '>', '^', '%', '!', '"', '\r', '\n']))),
            "{}", tx("Bu bağımsız değişkenleri doğrudan bir .bat veya .cmd dosyasına verin.", "Pass these arguments directly to a .bat or .cmd file."));
    }
    if uses_paths && exe.file_stem().is_some_and(|s| s.eq_ignore_ascii_case("powershell") || s.eq_ignore_ascii_case("pwsh")) {
        let all: Vec<String> = existing
            .iter()
            .cloned()
            .chain(arguments.iter().map(|a| match a {
                Arg::Text(t) | Arg::Path(t) => t.clone(),
            }))
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        anyhow::ensure!(rf_core::launchguard::powershell_runs_a_file(&all), "{}", tx("Dosya yollarını geçirmek için PowerShell -File kullanın.", "Use PowerShell -File to pass file paths."));
    }
    if arguments.iter().any(|a| matches!(a, Arg::Path(p) if rf_core::launchguard::splits_terminal(&exe, &p.to_string_lossy()))) {
        anyhow::bail!("{}", tx("Adında noktalı virgül olan bir yol Windows Terminal'e verilemez.", "A path with a semicolon in its name cannot be passed to Windows Terminal."));
    }
    let folder = working_dir.filter(|p| p.is_dir()).or(folder).or_else(|| exe.parent().map(Path::to_path_buf));
    let arguments = existing.into_iter().map(Arg::Text).chain(arguments).collect();
    Ok(Ok(Ready { exe, arguments, folder }))
}

/// Starts an executable or a batch script, or returns the directory a shortcut points to.
/// Run off the UI thread. Paths are passed as individual arguments.
pub(crate) fn launch(program: PathBuf, arguments: Vec<Arg>, folder: Option<PathBuf>) -> anyhow::Result<Option<PathBuf>> {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt as _;
    let Ready { exe, arguments, folder } = match checked(program, arguments, folder)? {
        Ok(ready) => ready,
        Err(directory) => return Ok(Some(directory)),
    };
    #[cfg(windows)]
    let to_cmd = is_cmd(&exe);
    let mut command = std::process::Command::new(&exe);
    for a in arguments {
        match a {
            #[cfg(windows)]
            Arg::Path(p) if to_cmd => {
                command.raw_arg(quoted_for_cmd(&p));
            }
            Arg::Text(t) | Arg::Path(t) => {
                command.arg(t);
            }
        }
    }
    if let Some(dir) = folder {
        command.current_dir(dir);
    }
    // (a console program dropped on from the desktop showed nothing: issue 5824)
    #[cfg(windows)]
    rf_win::stdhandles::drop_null_std_handles();
    match command.spawn() {
        Ok(_) => Ok(None),
        // a program that runs only as administrator: Windows asks, as for a double click (issue 7234). Not for a script: a
        // batch file's arguments are quoted safely by the start above only.
        #[cfg(windows)]
        Err(e) if rf_win::shell::needs_elevation(&e) && exe.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe")) && !to_cmd => {
            let args: Vec<String> = command.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
            let dir = command.get_current_dir().unwrap_or(Path::new("")).to_path_buf();
            rf_win::shell::run_elevated(&exe, &args, &dir)?;
            Ok(None)
        }
        Err(e) => Err(e.into()),
    }
}

/// [`launch`] as administrator (Windows asks for permission first).
pub(crate) fn launch_elevated(program: PathBuf, arguments: Vec<Arg>, folder: Option<PathBuf>) -> anyhow::Result<Option<PathBuf>> {
    let ready = match checked(program, arguments, folder)? {
        Ok(ready) => ready,
        Err(directory) => return Ok(Some(directory)),
    };
    let arguments = elevated_arguments(&ready.exe, &ready.arguments)?;
    rf_win::shell::run_elevated(&ready.exe, &arguments, &ready.folder.unwrap_or_default())?;
    Ok(None)
}

/// The arguments for a program that runs as administrator. WHY more is refused here: Windows starts a batch file as administrator
/// through `cmd /C "file" arguments`, so cmd reads the line, where `Command` writes it for cmd ([`launch`]): a file called
/// `report&calc.txt` ran calc, with those rights. `,`, `;` and `=` start nothing, but without quotes (a space brings them) they end the
/// argument, and the script would work on another file than the one selected.
fn elevated_arguments(exe: &Path, arguments: &[Arg]) -> anyhow::Result<Vec<String>> {
    let by_cmd = is_cmd(exe) || exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("bat") || e.eq_ignore_ascii_case("cmd"));
    let safe = |p: &str| !p.contains(['&', '|', '<', '>', '^', '%', '!', '"', '\r', '\n']) && (p.contains(' ') || !p.contains([',', ';', '=']));
    let refused = arguments.iter().any(|a| matches!(a, Arg::Path(p) if by_cmd && !safe(&p.to_string_lossy())));
    anyhow::ensure!(!refused, "{}", tx(
        "Adında & | < > ^ % ! \" , ; = olan bir öğe, yönetici olarak çalışan bir toplu iş dosyasına verilemez.",
        "An item with & | < > ^ % ! \" , ; = in its name cannot be passed to a batch file that runs as administrator."));
    Ok(arguments.iter().map(|a| match a { Arg::Text(t) | Arg::Path(t) => t.to_string_lossy().into_owned() }).collect())
}

pub(crate) fn launch_error(error: anyhow::Error, window: &mut Window, cx: &mut App) {
    crate::prompt::notice(tx("Program başlatılamadı", "Could not start the program"), error.to_string(), window, cx);
}

#[cfg(test)]
mod tests {
    use super::{Arg, accepts_program_ext, checked, elevated_arguments, launch, takes_drops_ext};

    #[test]
    fn a_program_extension_is_known_without_a_path_and_a_type_without_one_takes_nothing() {
        assert!(accepts_program_ext("exe") && accepts_program_ext("lnk") && accepts_program_ext("bat"));
        assert!(!accepts_program_ext("zip") && !accepts_program_ext("txt") && !accepts_program_ext(""));
        // no extension: the path is never made
        assert!(!takes_drops_ext("", || panic!("a file with no extension needs no path")));
        // a type nobody registered: asked once by path, then remembered for a minute
        let ext = "rf-no-such-type-drop-target";
        assert!(!takes_drops_ext(ext, || Some(std::path::PathBuf::from(format!("notes.{ext}")))));
        assert!(!takes_drops_ext(ext, || panic!("the remembered answer needs no path")));
        // no path here answers no and remembers nothing, so the next ask still makes its path
        let ext = "rf-no-such-type-drop-target-no-path";
        assert!(!takes_drops_ext(ext, || None));
        assert!(!takes_drops_ext(ext, || Some(std::path::PathBuf::from(format!("notes.{ext}")))));
    }

    /// Nothing is started here: what would be handed to Windows with administrator rights is looked at.
    #[test]
    #[cfg(windows)]
    fn a_files_name_is_never_a_command_to_a_script_that_runs_as_administrator() {
        let dir = std::env::temp_dir().join(format!("rf-elevated-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let system = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap()).join("System32");
        let (batch, shortcut) = (dir.join("tool.bat"), dir.join("tool.lnk"));
        std::fs::write(&batch, b"@rem nothing\r\n").unwrap();
        rf_win::shortcut::create(&shortcut, &batch).unwrap();
        let powershell = system.join(r"WindowsPowerShell\v1.0\powershell.exe");
        let text = |s: &str| Arg::Text(s.into());
        let tried = |exe: &std::path::Path, before: &[&str], path: &str| -> anyhow::Result<Vec<String>> {
            let arguments = before.iter().map(|b| text(b)).chain([Arg::Path(path.into())]).collect();
            let ready = checked(exe.to_path_buf(), arguments, None)?.map_err(|_| anyhow::anyhow!("a directory"))?;
            elevated_arguments(&ready.exe, &ready.arguments)
        };
        for name in [r"C:\a&calc.txt", r"C:\a |b.txt", r"C:\a^b.txt", r"C:\%PATH%.txt", r"C:\a!b.txt", "a\"b", "a\nb", r"C:\a,b.txt"] {
            assert!(tried(&batch, &[], name).is_err(), "a batch file, {name:?}");
            assert!(tried(&shortcut, &[], name).is_err(), "a shortcut to one, {name:?}");
            assert!(tried(&system.join("cmd.exe"), &["/c", "type"], name).is_err(), "cmd, {name:?}");
            // a program that reads its arguments itself gets the name as it is
            assert_eq!(tried(&system.join("notepad.exe"), &[], name).unwrap(), [name]);
        }
        assert_eq!(tried(&batch, &["/x"], r"C:\my files, all (1).txt").unwrap(), ["/x", r"C:\my files, all (1).txt"]);
        assert!(tried(&powershell, &["-Command"], r"C:\$(calc).txt").is_err());
        assert!(tried(&powershell, &["-NoProfile", "-File", r"C:\tool.ps1"], r"C:\$(calc).txt").is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Issue 1290: `cmd /c ... {selection}` with "a(bc).txt" was refused. The path goes to cmd in quotes now, where the parentheses
    /// and the space are plain; a path with a character cmd would still act on, even in quotes, is refused as before.
    #[test]
    fn cmd_gets_a_path_with_parentheses_in_quotes_and_still_refuses_an_ampersand() {
        let dir = std::env::temp_dir().join(format!("rf-cmd-paren-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("a (bc).txt");
        let output = dir.join("out (1).txt");
        std::fs::write(&input, "paren data").unwrap();
        let cmd = std::path::PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into()));
        let text = |s: &str| Arg::Text(s.into());
        let args = vec![text("/c"), text("copy"), text("/Y"), Arg::Path(input.clone().into_os_string()), Arg::Path(output.clone().into_os_string())];
        assert_eq!(launch(cmd.clone(), args, None).unwrap(), None);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(4);
        let copied = loop {
            if let Ok(c) = std::fs::read_to_string(&output)
                && !c.is_empty()
            {
                break c;
            }
            assert!(std::time::Instant::now() < until, "cmd did not copy the file with parentheses in its name");
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert_eq!(copied, "paren data");
        let refused = launch(cmd, vec![text("/c"), text("type"), Arg::Path(dir.join("x & y.txt").into_os_string())], None);
        assert!(refused.is_err(), "an ampersand still reaches cmd's parsing");
        let until = std::time::Instant::now() + std::time::Duration::from_secs(4);
        while std::fs::remove_dir_all(&dir).is_err() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn batch_shortcut_receives_a_file_path_with_spaces_and_ampersand() {
        let dir = std::env::temp_dir().join(format!("rf-quick-command-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("file & name.txt");
        let output = dir.join("copied.txt");
        let batch = dir.join("receive.bat");
        let shortcut = dir.join("receive.lnk");
        std::fs::write(&input, "test data").unwrap();
        std::fs::write(&batch, b"@copy /Y \"%~1\" \"%~dp0copied.txt\" >nul\r\n").unwrap();
        rf_win::shortcut::create(&shortcut, &batch).unwrap();
        assert_eq!(launch(shortcut, vec![Arg::Path(input.into_os_string())], None).unwrap(), None);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(4);
        let copied = loop {
            if let Ok(contents) = std::fs::read_to_string(&output)
                && !contents.is_empty()
            {
                break contents;
            }
            assert!(std::time::Instant::now() < until, "the batch file did not copy the argument");
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert_eq!(copied, "test data");

        // cmd.exe can still hold the batch file open after writing the output.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(4);
        loop {
            match std::fs::remove_dir_all(&dir) {
                Ok(()) => break,
                Err(err) if err.raw_os_error() == Some(32) && std::time::Instant::now() < until => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(err) => panic!("could not clean up the batch test: {err}"),
            }
        }
    }
}
