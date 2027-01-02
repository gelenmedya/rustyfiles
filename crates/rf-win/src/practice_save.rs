//! A Save window of Windows' own to practise with, for the tour of `dialog_jump`: rustyfiles started once more ([`ARG`]) shows it, as another
//! program would.
//!
//! WHY not Notepad: it keeps the files it had open as tabs of the user's and brings them back at its next start, it can be uninstalled, and
//! what is saved in it, and where, is not told. WHY a process of its own: a window of this process is no other program's, and what the
//! shell loads into such a window stays out of rustyfiles. It ends with the tour, and with rustyfiles, however that ends: its input closes.
//!
//! It saves one small text, only as a new file and only in the practice folder ([`save_new`]).

use std::ffi::OsString;
use std::io::{BufRead as _, Write as _};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND, LPARAM, RECT, S_FALSE};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FDE_OVERWRITE_RESPONSE, FDE_SHAREVIOLATION_RESPONSE, FDEOR_DEFAULT, FDESVR_DEFAULT, FOS_DEFAULTNOMINIMODE, FOS_DONTADDTORECENT, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_NOTESTFILECREATE,
    FOS_OVERWRITEPROMPT, FileSaveDialog, IFileDialog, IFileDialogEvents, IFileDialogEvents_Impl, IFileSaveDialog, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, EnumWindows, GetClassNameW, GetWindowRect, GetWindowThreadProcessId, HWND_TOPMOST, IsWindowVisible, SWP_NOACTIVATE, SetForegroundWindow, SetWindowPos,
};
use windows::core::{BOOL, GUID, PCWSTR, Ref, w};

use crate::wide::wide;

/// `--practice-save <left> <top> <width> <height> <title>`: shows the window there. It asks for a word on its input before that, and tells
/// what became of it on its output ([`Said`]).
///
/// WHY it is not told the folder: whoever starts it by hand could name any other one.
pub const ARG: &str = "--practice-save";
const GO: &str = "go";

/// What the window tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said {
    /// It is on the screen.
    Open,
    /// The file was saved in the practice folder, and the window closes.
    Saved,
    /// Not saved, the window stays: another folder was chosen.
    Outside,
    /// Not saved, the window stays: there is a file of that name.
    There,
    /// Not saved, the window stays: the file could not be made.
    Failed,
    /// It is gone.
    Closed,
}

impl Said {
    /// ([`Said::Closed`] is told once more by the end of the process, which may come without the word)
    const WORDS: [(Said, &str); 6] = [(Said::Open, "open"), (Said::Closed, "closed"), (Said::Saved, "saved"), (Said::Outside, "outside"), (Said::There, "there"), (Said::Failed, "failed")];

    fn read(word: &str) -> Option<Said> {
        Said::WORDS.into_iter().find(|(_, w)| *w == word.trim()).map(|(s, _)| s)
    }

    fn say(self) {
        if let Some((_, word)) = Said::WORDS.into_iter().find(|(s, _)| *s == self) {
            let mut out = std::io::stdout();
            let _ = writeln!(out, "{word}").and_then(|()| out.flush());
        }
    }
}

// ---------------------------------------------------------------- in rustyfiles

/// The process whose window is the practice window, by its number and the moment it was started: Windows gives the numbers out again.
static PROCESS: Mutex<Option<(u32, u64)>> = Mutex::new(None);

fn process() -> std::sync::MutexGuard<'static, Option<(u32, u64)>> {
    PROCESS.lock().unwrap_or_else(|p| p.into_inner())
}

/// When the process was started (the system's 100 ns count).
fn started(process: HANDLE) -> Option<u64> {
    let (mut made, mut ended, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetProcessTimes(process, &mut made, &mut ended, &mut kernel, &mut user) }.ok()?;
    Some(u64::from(made.dwHighDateTime) << 32 | u64::from(made.dwLowDateTime))
}

/// Whether `window` belongs to the process that rustyfiles started for the tour, and that still runs.
pub fn owns(window: isize) -> bool {
    let Some(known) = *process() else { return false };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(HWND(window as *mut _), Some(&mut pid)) };
    pid == known.0 && is_process(known)
}

/// Whether the process of this number is the one started at that moment.
fn is_process((pid, at): (u32, u64)) -> bool {
    let Ok(process) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else { return false };
    let same = started(process) == Some(at);
    let _ = unsafe { CloseHandle(process) };
    same
}

/// Where the process is on its way.
enum Slot {
    Starting,
    /// (held, not read: the window closes when this does)
    Runs(#[allow(dead_code)] ChildStdin),
    /// It is to end, also when it has not been started yet.
    Ends,
}

/// The practice window. It closes when this is dropped.
pub struct Window {
    slot: Arc<Mutex<Slot>>,
    ended: Receiver<()>,
}

impl Window {
    /// Opens it at `place` (left, top, width, height). `said` is called on a thread of its own, with [`Said::Closed`] at the end, always
    /// (and as soon as the window is gone, when the process takes longer).
    pub fn open(place: Place, title: &str, said: impl Fn(Said) + Send + 'static) -> Window {
        let slot = Arc::new(Mutex::new(Slot::Starting));
        let (tx, ended) = channel();
        let (theirs, title) = (slot.clone(), title.to_string());
        // (a thread: the start of a process takes its time, and then its output is read)
        let runs = std::thread::Builder::new().name("rf-practice-save".into()).spawn(move || {
            if let Err(e) = run(place, &title, &theirs, &said) {
                log::warn!("the practice window could not be opened: {e:#}");
            }
            said(Said::Closed);
            let _ = tx.send(());
        });
        if let Err(e) = runs {
            log::warn!("the practice window: {e}");
        }
        Window { slot, ended }
    }

    /// Closes it and waits for the end of its process, for so long at most.
    pub fn close(self, limit: Duration) {
        self.end();
        let _ = self.ended.recv_timeout(limit);
    }

    fn end(&self) {
        *self.slot.lock().unwrap_or_else(|p| p.into_inner()) = Slot::Ends;
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.end();
    }
}

fn run(place: Place, title: &str, slot: &Mutex<Slot>, said: &impl Fn(Said)) -> anyhow::Result<()> {
    use std::os::windows::io::AsRawHandle as _;
    use std::os::windows::process::CommandExt as _;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let exe = std::env::current_exe()?;
    // (only the file manager's exe answers the argument: another one would show a window)
    if !exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case("rustyfiles.exe")) {
        anyhow::bail!("not the file manager's process");
    }
    let mut child: Child = Command::new(exe)
        .arg(ARG)
        .args([place.left, place.top, place.width, place.height].map(|n| n.to_string()))
        .arg(title)
        // (Windows' own window also when rustyfiles' has taken its place in other programs)
        .env("RUSTYFILES_WINDOWS_DIALOG", "1")
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let (mut input, output) = (child.stdin.take(), child.stdout.take());
    // (known before it has a window: the watch looks at every new one at once)
    let known = started(HANDLE(child.as_raw_handle())).map(|at| (child.id(), at));
    *process() = known;
    // (else it opens behind rustyfiles, where the user has just clicked)
    let _ = unsafe { AllowSetForegroundWindow(child.id()) };
    if let Some(mut input) = input.take() {
        let mut slot = slot.lock().unwrap_or_else(|p| p.into_inner());
        if matches!(*slot, Slot::Starting) && known.is_some() && writeln!(input, "{GO}").is_ok() {
            *slot = Slot::Runs(input);
        }
    }
    for line in output.into_iter().flat_map(|o| std::io::BufReader::new(o).lines()).map_while(Result::ok) {
        if let Some(word) = Said::read(&line) {
            said(word);
        }
    }
    let status = child.wait();
    let mut process = process();
    if *process == known {
        *process = None;
    }
    drop(process);
    anyhow::ensure!(status.as_ref().is_ok_and(|s| s.success()), "it ended with {status:?}");
    Ok(())
}

/// Where a window goes, in pixels of the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

/// A place for the practice window beside `window`, or over it, right of its first `keep` pixels, where the card is. None: no such window.
pub fn beside(window: isize, keep: i32, size: (i32, i32), gap: i32) -> Option<Place> {
    let window = HWND(window as *mut _);
    let mut r = RECT::default();
    let mut monitor = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        GetWindowRect(window, &mut r).ok()?;
        GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut monitor).ok().ok()?;
    }
    Some(place(r, monitor.rcWork, keep, size, gap))
}

/// [`beside`] in numbers. `work`: the monitor without its taskbar. Pure.
fn place(window: RECT, work: RECT, keep: i32, (width, height): (i32, i32), gap: i32) -> Place {
    let height = height.min(work.bottom - work.top);
    let top = |wanted: i32| wanted.clamp(work.top, work.bottom - height);
    if window.right + gap + width <= work.right {
        return Place { left: window.right + gap, top: top(window.top), width, height };
    }
    if window.left - gap - width >= work.left {
        return Place { left: window.left - gap - width, top: top(window.top), width, height };
    }
    // over it, low: the first rows of its list, right of the names, stay as they are; made narrower before it covers the card
    let from = window.left.max(work.left) + keep;
    let width = width.min((work.right - gap - from).max(width * 2 / 3));
    Place { left: from.min(work.right - gap - width).max(work.left), top: top(window.bottom.min(work.bottom) - gap - height), width, height }
}

// ---------------------------------------------------------------- in the process of the window

/// What the window is about.
#[derive(Debug, Clone, Copy)]
pub struct Practice<'a> {
    /// The practice folder.
    pub root: &'a Path,
    /// The folder in it that the window opens in.
    pub start: &'a str,
    /// The name it offers.
    pub name: &'a str,
    /// What is saved.
    pub text: &'a str,
}

/// Why a file was not saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    Outside,
    There,
    Failed,
}

/// Saves `text` as the new file `to` in `root` or a folder in it. Nothing that is there is written over, and nothing is written elsewhere,
/// whatever way `to` is written: `..`, a link to another folder, another drive.
pub fn save_new(root: &Path, to: &Path, text: &str) -> Result<(), Refused> {
    let (Some(name), Some(folder)) = (to.file_name().and_then(|n| n.to_str()), to.parent()) else { return Err(Refused::Outside) };
    // (a colon: a stream of another file. A point or a space at the end, "con": Windows takes them for another name, or a device)
    if !to.is_absolute() || name.contains(':') || name.ends_with(['.', ' ']) || rf_core::rename::is_device_name(name) {
        return Err(Refused::Outside);
    }
    // (put in its place by somebody, a link would make another folder the practice folder)
    if !std::fs::symlink_metadata(root).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink()) {
        return Err(Refused::Outside);
    }
    // (where they really are)
    let (Ok(root), Ok(folder)) = (root.canonicalize(), folder.canonicalize()) else { return Err(Refused::Outside) };
    if !folder.starts_with(&root) {
        return Err(Refused::Outside);
    }
    match std::fs::File::create_new(folder.join(name)) {
        Ok(mut f) => f.write_all(text.as_bytes()).map_err(|_| Refused::Failed),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(Refused::There),
        Err(_) => Err(Refused::Failed),
    }
}

/// The window's own memory is kept under this name, apart from rustyfiles' other windows. The folder in it is taken away again; its size
/// stays in Windows' list of such windows (`CIDSizeMRU`), one entry however often the tour runs, without a path.
const CLIENT: GUID = GUID::from_u128(0x6d0f7c52_3b1e_4f0a_9a57_1c8e52f4b7d3);

/// The process ([`ARG`]) with what follows the argument; what it returns is its exit code.
pub fn helper_main(args: &[OsString], practice: Practice) -> i32 {
    let [left, top, width, height, title] = args else { return 1 };
    let number = |s: &OsString| s.to_str().and_then(|s| s.parse::<i32>().ok());
    let (Some(left), Some(top), Some(width), Some(height)) = (number(left), number(top), number(width), number(height)) else { return 1 };
    let mut word = String::new();
    if std::io::stdin().read_line(&mut word).is_err() || word.trim() != GO {
        return 0;
    }
    std::thread::spawn(|| {
        // (rustyfiles holds the other end: it closes with the tour, and when rustyfiles is gone)
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        std::process::exit(0);
    });
    crate::desktop::monitors::make_process_per_monitor_aware();
    std::thread::spawn(move || settle(Place { left, top, width, height }));
    match show(&title.to_string_lossy(), practice) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

/// Puts the window in its place as soon as it is on the screen, above the others: a click on a folder in rustyfiles would cover it, and
/// nobody would see it go along.
fn settle(place: Place) {
    for _ in 0..1000 {
        if let Some(window) = dialog_of_this_process() {
            let put = || unsafe { SetWindowPos(window, Some(HWND_TOPMOST), place.left, place.top, place.width, place.height, SWP_NOACTIVATE) };
            let _ = put();
            // (once more: on a monitor with another scale it takes a size of its own as it comes there)
            let _ = put();
            let _ = unsafe { SetForegroundWindow(window) };
            Said::Open.say();
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn dialog_of_this_process() -> Option<HWND> {
    unsafe extern "system" fn look(h: HWND, lp: LPARAM) -> BOOL {
        let (mut pid, mut class) = (0u32, [0u16; 16]);
        unsafe {
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid == std::process::id() && IsWindowVisible(h).as_bool() {
                let n = GetClassNameW(h, &mut class).max(0) as usize;
                if class[..n] == *w!("#32770").as_wide() {
                    // SAFETY: the variable below, for the length of the call
                    *(lp.0 as *mut Option<HWND>) = Some(h);
                    return BOOL(0);
                }
            }
        }
        BOOL(1)
    }
    let mut found: Option<HWND> = None;
    let _ = unsafe { EnumWindows(Some(look), LPARAM(&mut found as *mut _ as isize)) };
    found
}

fn show(title: &str, practice: Practice) -> windows::core::Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetClientGuid(&CLIENT)?;
        // (the last time may have been cut short)
        let _ = dialog.ClearClientData();
        // The folders are shown (without them there is no address bar), nothing is tried out in a folder that is not ours, and the file is
        // not among the recent ones afterwards. No question about writing over a file: that is never done.
        let options = dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR | FOS_NOTESTFILECREATE | FOS_DONTADDTORECENT | FOS_DEFAULTNOMINIMODE;
        dialog.SetOptions(options & !FOS_OVERWRITEPROMPT)?;
        let start = wide(practice.root.join(practice.start));
        let start: IShellItem = SHCreateItemFromParsingName(PCWSTR(start.as_ptr()), None)?;
        dialog.SetFolder(&start)?;
        let (title, name, kind) = (wide(title), wide(practice.name), wide("*.txt"));
        dialog.SetTitle(PCWSTR(title.as_ptr()))?;
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: PCWSTR(kind.as_ptr()), pszSpec: PCWSTR(kind.as_ptr()) }])?;
        dialog.SetDefaultExtension(w!("txt"))?;
        dialog.SetFileName(PCWSTR(name.as_ptr()))?;
        let events: IFileDialogEvents = Events { root: practice.root.to_path_buf(), text: practice.text.to_string() }.into();
        let cookie = dialog.Advise(&events)?;
        // (an error: the user cancelled it)
        let _ = dialog.Show(None);
        // (said here, not when the process has ended: something of Windows' own in it can hold that up for 14 seconds, also when the process
        // is ended by force, and until then the card would have no button for the next window)
        Said::Closed.say();
        let _ = dialog.Unadvise(cookie);
        let _ = dialog.ClearClientData();
    }
    Ok(())
}

#[windows::core::implement(IFileDialogEvents)]
struct Events {
    root: std::path::PathBuf,
    text: String,
}

impl IFileDialogEvents_Impl for Events_Impl {
    /// Save was pressed: the file is made here, and the window stays open when it is not.
    fn OnFileOk(&self, dialog: Ref<IFileDialog>) -> windows::core::Result<()> {
        let chosen = || unsafe {
            let name = dialog.ok()?.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = name.to_string().map(std::path::PathBuf::from);
            CoTaskMemFree(Some(name.0 as *const _));
            path.map_err(windows::core::Error::from)
        };
        let saved = chosen().map_or(Err(Refused::Outside), |to| save_new(&self.root, &to, &self.text));
        match saved {
            Ok(()) => Said::Saved,
            Err(Refused::Outside) => Said::Outside,
            Err(Refused::There) => Said::There,
            Err(Refused::Failed) => Said::Failed,
        }
        .say();
        // (S_FALSE keeps the window open)
        saved.map_err(|_| windows::core::Error::from_hresult(S_FALSE))
    }
    fn OnFolderChanging(&self, _: Ref<IFileDialog>, _: Ref<IShellItem>) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnFolderChange(&self, _: Ref<IFileDialog>) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnSelectionChange(&self, _: Ref<IFileDialog>) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnShareViolation(&self, _: Ref<IFileDialog>, _: Ref<IShellItem>) -> windows::core::Result<FDE_SHAREVIOLATION_RESPONSE> {
        Ok(FDESVR_DEFAULT)
    }
    fn OnTypeChange(&self, _: Ref<IFileDialog>) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnOverwrite(&self, _: Ref<IFileDialog>, _: Ref<IShellItem>) -> windows::core::Result<FDE_OVERWRITE_RESPONSE> {
        Ok(FDEOR_DEFAULT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn folder(name: &str) -> PathBuf {
        let at = std::env::temp_dir().join(format!("rf-practice-save-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&at);
        std::fs::create_dir_all(at.join("practice").join("Invoices")).unwrap();
        std::fs::create_dir_all(at.join("theirs")).unwrap();
        at
    }

    #[test]
    fn only_a_new_file_in_the_practice_folder_is_saved() {
        let at = folder("new");
        let (root, theirs) = (at.join("practice"), at.join("theirs"));
        assert_eq!(save_new(&root, &root.join("a.txt"), "text"), Ok(()));
        assert_eq!(save_new(&root, &root.join("Invoices").join("a.txt"), "text"), Ok(()));
        assert_eq!(save_new(&root, &root.join(r"..\practice\Invoices\b.txt"), "text"), Ok(()), "the same folder, written another way");
        std::fs::write(root.join("mine.txt"), "mine").unwrap();
        assert_eq!(save_new(&root, &root.join("mine.txt"), "text"), Err(Refused::There));
        assert_eq!(save_new(&root, &root.join("MINE.TXT"), "text"), Err(Refused::There));
        assert_eq!(std::fs::read_to_string(root.join("mine.txt")).unwrap(), "mine");
        let outside = [
            theirs.join("a.txt"),
            root.join(r"..\theirs\a.txt"),
            root.join(r"Invoices\..\..\theirs\a.txt"),
            at.join("practice2.txt"),
            root.clone(),
            root.join(".."),
            root.join(r"missing\a.txt"),
            PathBuf::from("a.txt"),
            PathBuf::from(r"C:a.txt"),
            PathBuf::from(r"\\?\Q:\practice\a.txt"),
            root.join("mine.txt:more"),
            root.join("a.txt."),
            root.join("con"),
        ];
        for to in outside {
            assert_eq!(save_new(&root, &to, "text"), Err(Refused::Outside), "{}", to.display());
        }
        assert_eq!(std::fs::read_dir(&theirs).unwrap().count(), 0);
        assert_eq!(std::fs::read_dir(&at).unwrap().count(), 2);
        std::fs::remove_dir_all(&at).unwrap();
    }

    #[test]
    fn a_link_leads_nowhere_else() {
        use std::os::windows::process::CommandExt as _;
        let at = folder("link");
        let (root, theirs) = (at.join("practice"), at.join("theirs"));
        let link = |from: &Path, to: &Path| Command::new("cmd").creation_flags(0x0800_0000).args(["/C", "mklink", "/J"]).arg(from).arg(to).output().unwrap().status.success();
        assert!(link(&root.join("elsewhere"), &theirs));
        assert_eq!(save_new(&root, &root.join("elsewhere").join("a.txt"), "text"), Err(Refused::Outside));
        // the practice folder itself is one
        let false_root = at.join("false");
        assert!(link(&false_root, &theirs));
        assert_eq!(save_new(&false_root, &false_root.join("a.txt"), "text"), Err(Refused::Outside));
        assert_eq!(std::fs::read_dir(&theirs).unwrap().count(), 0);
        std::fs::remove_dir(root.join("elsewhere")).unwrap();
        std::fs::remove_dir(&false_root).unwrap();
        std::fs::remove_dir_all(&at).unwrap();
    }

    #[test]
    fn a_process_is_known_by_its_start_too() {
        use windows::Win32::System::Threading::GetCurrentProcess;
        let at = started(unsafe { GetCurrentProcess() }).unwrap();
        assert!(is_process((std::process::id(), at)));
        assert!(!is_process((std::process::id(), at + 1)), "the number was given out again");
        assert!(!owns(0), "no practice window is open");
    }

    #[test]
    fn it_stands_beside_the_window_and_leaves_the_card_free() {
        let rect = |left, top, right, bottom| RECT { left, top, right, bottom };
        let work = rect(0, 0, 1920, 1040);
        let size = (700, 480);
        let at = |window| place(window, work, 448, size, 12);
        assert_eq!(at(rect(100, 100, 1000, 800)), Place { left: 1012, top: 100, width: 700, height: 480 });
        assert_eq!(at(rect(900, 700, 1900, 1040)), Place { left: 188, top: 560, width: 700, height: 480 }, "to the left, and not under the taskbar");
        assert_eq!(at(rect(-8, -8, 1928, 1048)), Place { left: 448, top: 548, width: 700, height: 480 }, "over a window that fills the screen");
        let small = place(rect(0, 0, 1024, 728), rect(0, 0, 1024, 728), 448, size, 12);
        assert_eq!((small.left, small.width), (448, 564), "narrower, and the card is free");
    }

    #[test]
    fn every_word_is_understood() {
        for (said, word) in Said::WORDS {
            assert_eq!(Said::read(&format!("{word}\r\n")), Some(said));
        }
        assert!(Said::WORDS.iter().any(|(said, _)| *said == Said::Closed), "the end of the process may be late");
    }

    #[test]
    fn it_refuses_what_it_does_not_know() {
        let practice = Practice { root: Path::new(r"C:\practice"), start: "a", name: "b.txt", text: "c" };
        let args = |a: &[&str]| a.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(helper_main(&args(&[]), practice), 1);
        assert_eq!(helper_main(&args(&["1", "2", "3", "x", "title"]), practice), 1);
        assert_eq!(Said::read("saved\r\n"), Some(Said::Saved));
        assert_eq!(Said::read("else"), None);
    }
}
