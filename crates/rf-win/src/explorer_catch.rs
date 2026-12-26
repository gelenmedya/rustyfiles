//! Explorer windows that other programs open, taken over: the window is read (its folder and the selected item), closed, and the
//! same place is opened in rustyfiles. An option, off by default.
//!
//! WHY (issue 37: download managers such as IDM and Mister Download Manager opened File Explorer for "Open containing folder"
//! although rustyfiles is the default file manager). Such a program starts `explorer.exe /select,"<file>"` by name, so nothing
//! that decides the default is asked; the only thing rustyfiles can do is notice the window that appears.
//!
//! HOW. A lightweight `FindWindowExW("CabinetWClass")` sweep plus `EVENT_SYSTEM_FOREGROUND` and `EVENT_OBJECT_SHOW` hooks catch
//! new top-level `CabinetWClass` frames while they are still hidden (typically 120–400 ms before `ShowWindow`) and veil them at
//! alpha zero with DWM transitions disabled before the first opaque frame can paint — without subscribing to high-volume global
//! `EVENT_OBJECT_CREATE` / `EVENT_OBJECT_NAMECHANGE` streams. A caught window is read a moment after it is shown (its view has to
//! be there), through the shell's list of its windows. A window whose folder is no file-system folder (This PC, Control Panel) is
//! left alone and cleanly restored, and so is every window shown while rustyfiles itself is opening Explorer ([`quiet_for`]).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, Once};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_TRANSITIONS_FORCEDISABLED, DwmSetWindowAttribute};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EVENT_OBJECT_SHOW, EVENT_SYSTEM_FOREGROUND, FindWindowExW, GA_ROOT, GWL_EXSTYLE, GetAncestor,
    GetLayeredWindowAttributes, GetMessageW, GetWindowLongPtrW, IsWindow, IsWindowVisible, KillTimer, LAYERED_WINDOW_ATTRIBUTES_FLAGS,
    LWA_ALPHA, MSG, OBJID_WINDOW, PostMessageW, SW_HIDE, SW_SHOW, SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, ShowWindow,
    TranslateMessage, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_CLOSE, WM_TIMER, WS_EX_LAYERED,
};
use windows::core::{PCWSTR, w};

/// Command-line flag for the short-lived out-of-process unveil guard spawned while any Explorer window is veiled.
pub const GUARD_ARG: &str = "--explorer-veil-guard";

const VEIL_RECORD_PREFIX: &str = "rustyfiles-explorer-veiled-";
const VEIL_RECORD_SUFFIX: &str = ".txt";
#[cfg(not(test))]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(not(test))]
const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

/// Where an Explorer window was: its folder, and the item selected in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caught {
    pub folder: PathBuf,
    pub selected: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug)]
struct WaitingWindow {
    key: isize,
    veiled_at: Instant,
    shown_at: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct VeiledEntry {
    key: isize,
    /// Original `GWL_EXSTYLE` before applying `WS_EX_LAYERED` + `alpha = 0`, or `None` when `SW_HIDE` fallback was used.
    original_ex: Option<isize>,
}

static ON: AtomicBool = AtomicBool::new(false);
static STARTED: AtomicBool = AtomicBool::new(false);
/// Until when (milliseconds since 1970) a new Explorer window is left alone: rustyfiles is opening one itself.
static QUIET_UNTIL: AtomicU64 = AtomicU64::new(0);
static HANDLER: Mutex<Option<Box<dyn Fn(Caught) + Send>>> = Mutex::new(None);
/// Globally tracked veiled windows so shutdown, panics, or setting changes from any thread can restore them synchronously.
static VEILED: Mutex<Vec<VeiledEntry>> = Mutex::new(Vec::new());
#[cfg(not(test))]
static GUARD_ACTIVE: AtomicBool = AtomicBool::new(false);
static PANIC_HOOK_INSTALLED: Once = Once::new();

/// Interval of the lightweight `FindWindowExW("CabinetWClass")` pre-show sweep (~1.5 us per tick when idle).
const SWEEP_MS: u32 = 15;
/// How often waiting windows are inspected via `IShellWindows` (five times a second).
const INSPECT_EVERY: Duration = Duration::from_millis(200);
/// How long after it becomes visible a window is read (Explorer fills its view and selection after showing the frame).
const SETTLE: Duration = Duration::from_millis(600);
/// How long a visible window that is not ready yet is tried again before giving it back.
const GIVE_UP: Duration = Duration::from_secs(4);
/// Maximum wait if a veiled hidden window never becomes visible.
const PRE_SHOW_GIVE_UP: Duration = Duration::from_secs(6);

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Leaves the Explorer windows that appear in the next `d` alone: rustyfiles is opening Explorer itself (a place it hands back,
/// "Open in File Explorer"). The moment is also written where the resident process can read it. The process that hands a shell
/// place to Explorer ends at once and the window hook lives in the resident process. A signal held only in memory here never
/// reaches that hook and Control Panel is veiled and given back behind the window in front (issue 4557).
pub fn quiet_for(d: Duration) {
    let until = now_ms() + d.as_millis() as u64;
    QUIET_UNTIL.store(until, Ordering::Relaxed);
    let _ = std::fs::write(quiet_log(), until.to_string());
}

/// Where the quiet moment is shared between the short lived process and the resident process.
fn quiet_log() -> PathBuf {
    std::env::temp_dir().join("rustyfiles-explorer-quiet.txt")
}

/// The quiet moment a shared note holds. Anything unreadable is no quiet at all.
fn quiet_until_in(text: &str) -> u64 {
    text.trim().parse().unwrap_or(0)
}

/// True while rustyfiles itself is opening Explorer. The shared note counts beside the memory of this process.
fn quiet_now() -> bool {
    let now = now_ms();
    if now < QUIET_UNTIL.load(Ordering::Relaxed) {
        return true;
    }
    std::fs::read_to_string(quiet_log()).is_ok_and(|text| now < quiet_until_in(&text))
}

/// Switches the taking over on or off. The first switch on starts the watching thread; `found` is called (on that thread) for
/// every window taken over, after it was closed. Switching off immediately restores any currently veiled windows.
pub fn set(on: bool, found: impl Fn(Caught) + Send + 'static) {
    ON.store(on, Ordering::SeqCst);
    if !on {
        restore_all_veiled();
        return;
    }
    install_panic_restore();
    if let Ok(mut h) = HANDLER.lock() {
        *h = Some(Box::new(found));
    }
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::Builder::new().name("explorer-catch".into()).spawn(run).ok();
}

/// Synchronously stops catching and restores every Explorer window currently veiled by this process.
/// Call on normal quit, restart, or update exit so no uncaught window is ever left transparent.
pub fn shutdown() {
    ON.store(false, Ordering::SeqCst);
    restore_all_veiled();
}

fn install_panic_restore() {
    PANIC_HOOK_INSTALLED.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            ON.store(false, Ordering::SeqCst);
            restore_all_veiled();
            prev(info);
        }));
    });
}

fn veil_record_path_for(pid: u32) -> PathBuf {
    std::env::temp_dir().join(format!("{VEIL_RECORD_PREFIX}{pid}{VEIL_RECORD_SUFFIX}"))
}

fn own_veil_record_path() -> PathBuf {
    veil_record_path_for(std::process::id())
}

fn parse_record_pid(file_name: &str) -> Option<u32> {
    let rest = file_name.strip_prefix(VEIL_RECORD_PREFIX)?.strip_suffix(VEIL_RECORD_SUFFIX)?;
    rest.parse::<u32>().ok()
}

fn encode_veiled_records(entries: &[VeiledEntry]) -> String {
    let mut out = String::new();
    for e in entries {
        match e.original_ex {
            Some(ex) => out.push_str(&format!("{} {ex}\n", e.key)),
            None => out.push_str(&format!("{} hide\n", e.key)),
        }
    }
    out
}

fn decode_veiled_records(text: &str) -> Vec<VeiledEntry> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(k) = parts.next().and_then(|s| s.parse::<isize>().ok()) else { continue };
        let Some(v) = parts.next() else { continue };
        let original_ex = if v == "hide" {
            None
        } else if let Ok(ex) = v.parse::<isize>() {
            Some(ex)
        } else {
            continue;
        };
        out.push(VeiledEntry { key: k, original_ex });
    }
    out
}

fn sync_veil_record_file(entries: &[VeiledEntry]) {
    let path = own_veil_record_path();
    if entries.is_empty() {
        let _ = std::fs::remove_file(&path);
    } else {
        let _ = std::fs::write(&path, encode_veiled_records(entries));
    }
}

fn record_veiled(key: isize, original_ex: Option<isize>) {
    let snapshot = {
        let mut v = VEILED.lock().unwrap_or_else(|e| e.into_inner());
        if !ON.load(Ordering::SeqCst) {
            drop(v);
            restore_window(HWND(key as *mut _), original_ex);
            return;
        }
        if let Some(existing) = v.iter_mut().find(|e| e.key == key) {
            existing.original_ex = original_ex;
        } else {
            v.push(VeiledEntry { key, original_ex });
        }
        v.clone()
    };
    sync_veil_record_file(&snapshot);
    ensure_guard_running();
}

fn take_veiled(key: isize) -> Option<Option<isize>> {
    let (removed, snapshot) = {
        let mut v = VEILED.lock().unwrap_or_else(|e| e.into_inner());
        let removed = v.iter().position(|e| e.key == key).map(|i| v.remove(i).original_ex);
        (removed, v.clone())
    };
    if removed.is_some() {
        sync_veil_record_file(&snapshot);
    }
    removed
}

fn is_layered_veiled(key: isize) -> bool {
    let v = VEILED.lock().unwrap_or_else(|e| e.into_inner());
    v.iter().find(|e| e.key == key).and_then(|e| e.original_ex).is_some()
}

fn restore_all_veiled() {
    let entries = {
        let mut v = VEILED.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *v)
    };
    let _ = std::fs::remove_file(own_veil_record_path());
    for entry in entries {
        restore_window(HWND(entry.key as *mut _), entry.original_ex);
    }
}

/// Spawns a tiny short-lived guard process (`rustyfiles.exe --explorer-veil-guard <pid> <record>`) while any window is veiled.
/// If this process is killed abruptly (`TerminateProcess` / crash) before unveiling, the OS signals the parent handle immediately
/// and the guard restores every veiled `CabinetWClass` window within milliseconds. Exits automatically once idle with no veiled windows.
fn ensure_guard_running() {
    #[cfg(test)]
    {
        return;
    }
    #[cfg(not(test))]
    {
        if GUARD_ACTIVE.swap(true, Ordering::AcqRel) {
            return;
        }
        let Ok(exe) = std::env::current_exe() else {
            GUARD_ACTIVE.store(false, Ordering::Release);
            return;
        };
        let pid = std::process::id().to_string();
        let record = own_veil_record_path();
        if std::thread::Builder::new()
            .name("explorer-veil-guard-watch".into())
            .spawn(move || {
                use std::os::windows::process::CommandExt;
                let mut child = None;
                for flags in [CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW] {
                    if let Ok(c) = std::process::Command::new(&exe)
                        .arg(GUARD_ARG)
                        .arg(&pid)
                        .arg(&record)
                        .current_dir(std::env::temp_dir())
                        .creation_flags(flags)
                        .spawn()
                    {
                        child = Some(c);
                        break;
                    }
                }
                if let Some(mut c) = child {
                    let _ = c.wait();
                }
                GUARD_ACTIVE.store(false, Ordering::Release);
                // If another window became veiled right as the guard exited, spin up a fresh guard.
                let still_veiled = !VEILED.lock().unwrap_or_else(|e| e.into_inner()).is_empty();
                if still_veiled {
                    ensure_guard_running();
                }
            })
            .is_err()
        {
            GUARD_ACTIVE.store(false, Ordering::Release);
        }
    }
}

/// Entry point for `--explorer-veil-guard <parent_pid> <record_path>`.
/// Watches `parent_pid` and restores any veiled `CabinetWClass` windows in `record_path` if the parent terminates unexpectedly.
pub fn guard_main(args: &[String]) -> i32 {
    let Some(parent_pid) = args.first().and_then(|s| s.parse::<u32>().ok()) else { return 2 };
    let Some(record_path) = args.get(1).map(PathBuf::from) else { return 2 };

    let parent = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, parent_pid) };
    let Ok(parent) = parent else {
        // Parent already exited before the guard opened it: recover immediately.
        restore_from_record_file(&record_path);
        return 0;
    };

    let mut idle_ticks = 0u32;
    loop {
        let waited = unsafe { WaitForSingleObject(parent, 250) };
        if waited == WAIT_OBJECT_0 {
            restore_from_record_file(&record_path);
            break;
        }
        if waited != WAIT_TIMEOUT {
            break;
        }
        let empty = match std::fs::read_to_string(&record_path) {
            Ok(text) => text.trim().is_empty(),
            Err(_) => true,
        };
        if empty {
            idle_ticks += 1;
            if idle_ticks >= 4 {
                break;
            }
        } else {
            idle_ticks = 0;
        }
    }
    let _ = unsafe { CloseHandle(parent) };
    0
}

fn process_alive(pid: u32) -> bool {
    let Ok(h) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }) else {
        return false;
    };
    let alive = unsafe { WaitForSingleObject(h, 0) } == WAIT_TIMEOUT;
    let _ = unsafe { CloseHandle(h) };
    alive
}

/// Restores veiled `CabinetWClass` windows recorded in `path` (validating class & veiled state first to guard against HWND reuse)
/// and removes the record file.
fn restore_from_record_file(path: &Path) {
    let Ok(text) = std::fs::read_to_string(path) else { return };
    for entry in decode_veiled_records(&text) {
        restore_cabinet_if_still_veiled(HWND(entry.key as *mut _), entry.original_ex);
    }
    let _ = std::fs::remove_file(path);
}

fn restore_cabinet_if_still_veiled(hwnd: HWND, original_ex: Option<isize>) {
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() || crate::look::target::class_of(hwnd) != "CabinetWClass" {
        return;
    }
    match original_ex {
        Some(ex) => {
            let cur_ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
            let mut alpha: u8 = 255;
            let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
            let layered_zero = cur_ex & WS_EX_LAYERED.0 as isize != 0
                && unsafe { GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags)) }.is_ok()
                && flags.0 & LWA_ALPHA.0 != 0
                && alpha == 0;
            if layered_zero {
                restore_window(hwnd, Some(ex));
            }
        }
        None => {
            if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
                restore_window(hwnd, None);
            }
        }
    }
}

/// Sweeps any leftover veil records from dead RustyFiles processes on startup (handles kill-on-close job objects where the guard
/// was terminated alongside the host).
fn recover_stale_veiled_records() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else { return };
    let own = std::process::id();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(parse_record_pid) else { continue };
        if pid != own && !process_alive(pid) {
            restore_from_record_file(&entry.path());
        }
    }
}

thread_local! {
    /// Top-level `CabinetWClass` HWNDs already seen (either caught or intentionally left alone).
    static SEEN: std::cell::RefCell<HashSet<isize>> = std::cell::RefCell::new(HashSet::new());
    /// Windows currently veiled and waiting to be read.
    static WAITING: std::cell::RefCell<Vec<WaitingWindow>> = const { std::cell::RefCell::new(Vec::new()) };
    static LAST_INSPECT: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    static SWEEP_TICKS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// True for the low-volume WinEvent notifications we subscribe to (`EVENT_SYSTEM_FOREGROUND` and `EVENT_OBJECT_SHOW`).
fn is_relevant_event(event: u32, id_object: i32, id_child: i32) -> bool {
    id_child == 0 && id_object == OBJID_WINDOW.0 && (event == EVENT_SYSTEM_FOREGROUND || event == EVENT_OBJECT_SHOW)
}

/// Pure decision for an unseen `CabinetWClass` window: veil it if it is still hidden (before `ShowWindow`), or on its own
/// `EVENT_OBJECT_SHOW`. An already-visible window seen via foreground/sweep is pre-existing and left alone.
fn should_catch_new(already_seen: bool, is_visible: bool, is_root_show: bool, quiet: bool) -> bool {
    if already_seen || quiet {
        return false;
    }
    !is_visible || is_root_show
}

/// Pure decision for whether a waiting veiled window is ready to inspect (or has timed out waiting to show).
fn is_due_to_inspect(veiled_elapsed: Duration, shown_elapsed: Option<Duration>) -> bool {
    match shown_elapsed {
        Some(shown) => shown >= SETTLE,
        None => veiled_elapsed >= PRE_SHOW_GIVE_UP,
    }
}

/// Inspects a top-level `CabinetWClass` window and veils it if unseen and eligible.
fn handle_cabinet(hwnd: HWND, is_root_show: bool) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    let key = hwnd.0 as isize;
    let now = Instant::now();
    let is_visible = unsafe { IsWindowVisible(hwnd) }.as_bool();

    let mut was_waiting = false;
    WAITING.with(|w| {
        if let Some(entry) = w.borrow_mut().iter_mut().find(|e| e.key == key) {
            was_waiting = true;
            if entry.shown_at.is_none() && (is_visible || is_root_show) {
                entry.shown_at = Some(now);
            }
        }
    });
    if was_waiting {
        keep_veiled(hwnd, key);
        return;
    }

    let already_seen = SEEN.with(|s| s.borrow().contains(&key));
    if already_seen {
        return;
    }
    if is_visible && !is_root_show {
        // Pre-existing Explorer window (e.g. opened while catching was off): remember and leave it alone.
        SEEN.with(|s| s.borrow_mut().insert(key));
        return;
    }
    SEEN.with(|s| s.borrow_mut().insert(key));
    if !should_catch_new(false, is_visible, is_root_show, quiet_now()) {
        return;
    }
    // Out of sight before Explorer shows it (issue 781: hooking only EVENT_OBJECT_SHOW still let the first opaque frame flash).
    // Made fully see-through, not hidden: a hidden window gives the foreground away, and one that turns out not to be ours
    // (Control Panel) came back behind the window in front, after a flash (issues 4556 and 2864). Hidden only when it cannot be
    // made see-through.
    let how = veil(hwnd);
    record_veiled(key, how);
    WAITING.with(|w| {
        w.borrow_mut().push(WaitingWindow {
            key,
            veiled_at: now,
            shown_at: (is_visible || is_root_show).then_some(now),
        })
    });
}

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, event: u32, hwnd: HWND, id_object: i32, id_child: i32, _: u32, _: u32) {
    if hwnd.is_invalid() || !is_relevant_event(event, id_object, id_child) || !ON.load(Ordering::Relaxed) {
        return;
    }
    // Top-level Explorer frames only.
    if unsafe { GetAncestor(hwnd, GA_ROOT) } != hwnd || crate::look::target::class_of(hwnd) != "CabinetWClass" {
        return;
    }
    handle_cabinet(hwnd, event == EVENT_OBJECT_SHOW);
}

/// Re-applies full transparency to a window currently held in `WAITING` if Explorer cleared its layered style or alpha.
fn keep_veiled(hwnd: HWND, key: isize) {
    if !is_layered_veiled(key) {
        return;
    }
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let mut alpha: u8 = 255;
        let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
        let ok = GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags)).is_ok();
        if ex & WS_EX_LAYERED.0 as isize == 0 || !ok || flags.0 & LWA_ALPHA.0 == 0 || alpha != 0 {
            if ex & WS_EX_LAYERED.0 as isize == 0 {
                let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_LAYERED.0 as isize);
            }
            let _ = SetLayeredWindowAttributes(hwnd, windows::Win32::Foundation::COLORREF(0), 0, LWA_ALPHA);
        }
    }
}

/// Makes an Explorer window fully see-through (it stays shown, active and in its place); its extended style before, or `None`
/// when that did not work and it was hidden instead.
fn veil(hwnd: HWND) -> Option<isize> {
    unsafe {
        let one: u32 = 1;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, &one as *const u32 as *const _, std::mem::size_of::<u32>() as u32);
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if ex & WS_EX_LAYERED.0 as isize == 0 {
            let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_LAYERED.0 as isize);
        }
        if SetLayeredWindowAttributes(hwnd, windows::Win32::Foundation::COLORREF(0), 0, LWA_ALPHA).is_ok() {
            return Some(ex);
        }
        let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
        let _ = ShowWindow(hwnd, SW_HIDE);
        None
    }
}

fn restore_window(hwnd: HWND, original_ex: Option<isize>) {
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        return;
    }
    unsafe {
        match original_ex {
            Some(ex) => {
                let _ = SetLayeredWindowAttributes(hwnd, windows::Win32::Foundation::COLORREF(0), 255, LWA_ALPHA);
                if ex & WS_EX_LAYERED.0 as isize == 0 {
                    let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
                }
            }
            None => {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
        }
        let zero: u32 = 0;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, &zero as *const u32 as *const _, std::mem::size_of::<u32>() as u32);
    }
}

/// Brings back a window that was put out of sight while it was read and is not taken over.
fn give_back(key: isize) {
    let hwnd = HWND(key as *mut _);
    if let Some(how) = take_veiled(key) {
        restore_window(hwnd, how);
    }
}

/// Walks every top-level `CabinetWClass` window via the kernel class-atom lookup (no heap allocation when none exist).
fn for_each_cabinet(mut f: impl FnMut(HWND)) {
    let mut after: Option<HWND> = None;
    loop {
        let Ok(hwnd) = (unsafe { FindWindowExW(None, after, w!("CabinetWClass"), PCWSTR::null()) }) else {
            break;
        };
        if hwnd.0.is_null() {
            break;
        }
        f(hwnd);
        after = Some(hwnd);
    }
}

fn seed_existing_cabinets() {
    for_each_cabinet(|hwnd| {
        if unsafe { IsWindowVisible(hwnd) }.as_bool() {
            SEEN.with(|s| s.borrow_mut().insert(hwnd.0 as isize));
        }
    });
}

fn on_sweep_tick() {
    let now = Instant::now();

    if ON.load(Ordering::Relaxed) {
        for_each_cabinet(|hwnd| {
            let key = hwnd.0 as isize;
            if !SEEN.with(|s| s.borrow().contains(&key)) {
                handle_cabinet(hwnd, false);
            }
        });
    } else if WAITING.with(|w| !w.borrow().is_empty()) {
        for entry in WAITING.with(|w| std::mem::take(&mut *w.borrow_mut())) {
            give_back(entry.key);
        }
    }

    // Track ShowWindow transitions and keep waiting windows veiled until look_at_waiting decides.
    let mut dead: Vec<isize> = Vec::new();
    let mut active_keep: Vec<(HWND, isize)> = Vec::new();
    WAITING.with(|w| {
        for entry in w.borrow_mut().iter_mut() {
            let hwnd = HWND(entry.key as *mut _);
            if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
                dead.push(entry.key);
                continue;
            }
            if entry.shown_at.is_none() && unsafe { IsWindowVisible(hwnd) }.as_bool() {
                entry.shown_at = Some(now);
            }
            active_keep.push((hwnd, entry.key));
        }
    });
    for key in dead {
        SEEN.with(|s| s.borrow_mut().remove(&key));
        WAITING.with(|w| w.borrow_mut().retain(|e| e.key != key));
        let _ = take_veiled(key);
    }
    for (hwnd, key) in active_keep {
        keep_veiled(hwnd, key);
    }

    let inspect_due = LAST_INSPECT.with(|c| c.get().is_none_or(|t| now.duration_since(t) >= INSPECT_EVERY));
    if inspect_due {
        LAST_INSPECT.with(|c| c.set(Some(now)));
        if WAITING.with(|w| !w.borrow().is_empty()) {
            look_at_waiting();
        }
    }

    // Periodically prune destroyed HWNDs from SEEN (~every 2 s) so recycled handles are caught cleanly.
    let ticks = SWEEP_TICKS.with(|t| {
        let next = t.get().wrapping_add(1);
        t.set(next);
        next
    });
    if ticks & 0x7F == 0 {
        SEEN.with(|s| {
            let mut set = s.borrow_mut();
            if !set.is_empty() {
                set.retain(|&k| {
                    let h = HWND(k as *mut _);
                    unsafe { IsWindow(Some(h)) }.as_bool() && crate::look::target::class_of(h) == "CabinetWClass"
                });
            }
        });
    }
}

fn run() {
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    recover_stale_veiled_records();
    seed_existing_cabinets();
    let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
    let ranges = [
        (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
        (EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW),
    ];
    let mut hooks = Vec::with_capacity(ranges.len());
    for (min, max) in ranges {
        let hook = unsafe { SetWinEventHook(min, max, None, Some(on_event), 0, 0, flags) };
        if !hook.is_invalid() {
            hooks.push(hook);
        }
    }
    if hooks.is_empty() {
        log::warn!("explorer catch: the window hook could not be set");
    }
    let timer = unsafe { SetTimer(None, 0, SWEEP_MS, None) };
    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        if msg.message == WM_TIMER {
            on_sweep_tick();
            continue;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    let _ = unsafe { KillTimer(None, timer) };
    for hook in hooks {
        let _ = unsafe { UnhookWinEvent(hook) };
    }
}

fn look_at_waiting() {
    let now = Instant::now();
    let due: Vec<WaitingWindow> = WAITING.with(|w| {
        w.borrow()
            .iter()
            .copied()
            .filter(|e| is_due_to_inspect(now.duration_since(e.veiled_at), e.shown_at.map(|s| now.duration_since(s))))
            .collect()
    });
    for entry in due {
        let key = entry.key;
        if !ON.load(Ordering::Relaxed) {
            // switched off meanwhile: every window still waiting is shown again
            for e in WAITING.with(|w| std::mem::take(&mut *w.borrow_mut())) {
                give_back(e.key);
            }
            return;
        }
        let hwnd = HWND(key as *mut _);
        if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            SEEN.with(|s| s.borrow_mut().remove(&key));
            let _ = take_veiled(key);
            WAITING.with(|w| w.borrow_mut().retain(|e| e.key != key));
            continue;
        }
        // A hidden window that timed out without ever showing: restore and stop tracking it.
        if entry.shown_at.is_none() {
            give_back(key);
            WAITING.with(|w| w.borrow_mut().retain(|e| e.key != key));
            continue;
        }
        use crate::look::target::ExplorerPlace;
        let done = match crate::look::target::explorer_place_now(key) {
            ExplorerPlace::Folder(c) => {
                let _ = take_veiled(key);
                let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                log::info!("explorer catch: took over {:?}", c.folder);
                if let Ok(h) = HANDLER.lock()
                    && let Some(f) = h.as_ref()
                {
                    f(c);
                }
                true
            }
            // no file-system folder (This PC, Control Panel): left alone, and seen again at once
            ExplorerPlace::Elsewhere => {
                give_back(key);
                true
            }
            // not ready yet: tried again for a while, then left alone (and shown)
            ExplorerPlace::NotReady => {
                let over = entry.shown_at.is_some_and(|s| now.duration_since(s) >= GIVE_UP);
                if over {
                    give_back(key);
                }
                over
            }
        };
        if done {
            WAITING.with(|w| w.borrow_mut().retain(|e| e.key != key));
        }
    }
}

/// The command line that shows a caught place in rustyfiles: the selected item in its folder, or the folder.
pub fn args_for(c: &Caught) -> Vec<std::ffi::OsString> {
    match &c.selected {
        Some(item) if item.parent() == Some(c.folder.as_path()) => {
            let mut a = std::ffi::OsString::from("/select,");
            a.push(item.as_os_str());
            vec![a]
        }
        _ => vec![c.folder.clone().into_os_string()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue 4557: the quiet moment crosses from the process that ends to the resident process through the shared note.
    #[test]
    fn the_shared_quiet_note_reads_back() {
        assert_eq!(quiet_until_in("1797838378000"), 1797838378000);
        assert_eq!(quiet_until_in(" 1797838378000\n"), 1797838378000);
        assert_eq!(quiet_until_in(""), 0);
        assert_eq!(quiet_until_in("soon"), 0);
    }

    #[test]
    fn a_selected_item_of_the_folder_is_selected_and_anything_else_opens_the_folder() {
        let c = |f: &str, s: Option<&str>| Caught { folder: PathBuf::from(f), selected: s.map(PathBuf::from) };
        assert_eq!(args_for(&c(r"C:\Downloads", Some(r"C:\Downloads\a.zip"))), vec![std::ffi::OsString::from(r"/select,C:\Downloads\a.zip")]);
        assert_eq!(args_for(&c(r"C:\Downloads", None)), vec![std::ffi::OsString::from(r"C:\Downloads")]);
        // (a selection outside the folder, as a search's would be: the folder)
        assert_eq!(args_for(&c(r"C:\Downloads", Some(r"D:\x\a.zip"))), vec![std::ffi::OsString::from(r"C:\Downloads")]);
    }

    #[test]
    fn only_low_volume_window_events_are_relevant() {
        assert!(is_relevant_event(EVENT_OBJECT_SHOW, OBJID_WINDOW.0, 0));
        assert!(is_relevant_event(EVENT_SYSTEM_FOREGROUND, OBJID_WINDOW.0, 0));
        assert!(!is_relevant_event(EVENT_OBJECT_SHOW, -4, 0));
        assert!(!is_relevant_event(EVENT_OBJECT_SHOW, OBJID_WINDOW.0, 1));
    }

    #[test]
    fn pre_show_windows_are_veiled_and_pre_existing_visible_ones_are_left_alone() {
        assert!(should_catch_new(false, false, false, false), "hidden frame caught before ShowWindow");
        assert!(should_catch_new(false, true, true, false), "frame first seen at root SHOW is caught");
        assert!(!should_catch_new(false, true, false, false), "already-visible window seen via sweep/foreground is left alone");
        assert!(!should_catch_new(true, false, true, false), "already seen window is not caught again");
        assert!(!should_catch_new(false, false, false, true), "quiet window opened by rustyfiles is left alone");
    }

    #[test]
    fn settle_waits_for_shown_window_and_pre_show_timeout_protects_hidden_windows() {
        assert!(!is_due_to_inspect(Duration::from_millis(800), None), "hidden window does not settle before ShowWindow");
        assert!(is_due_to_inspect(PRE_SHOW_GIVE_UP, None), "hidden window eventually times out safely");
        assert!(!is_due_to_inspect(Duration::from_secs(1), Some(Duration::from_millis(200))), "waits SETTLE after ShowWindow");
        assert!(is_due_to_inspect(Duration::from_secs(1), Some(SETTLE)), "inspects once SETTLE elapsed after ShowWindow");
    }

    #[test]
    fn veiled_records_round_trip_and_ignore_malformed_lines() {
        let entries = vec![
            VeiledEntry { key: 0x12345, original_ex: Some(0x200100) },
            VeiledEntry { key: 0x67890, original_ex: None },
        ];
        let encoded = encode_veiled_records(&entries);
        let decoded = decode_veiled_records(&format!("bad line\n{encoded}123 notanumber\n"));
        assert_eq!(decoded, entries);
        assert_eq!(parse_record_pid("rustyfiles-explorer-veiled-4219.txt"), Some(4219));
        assert_eq!(parse_record_pid("rustyfiles-explorer-quiet.txt"), None);
    }

    #[test]
    fn restore_window_clears_added_layered_style_and_restores_alpha() {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW};
        let class = crate::wide::wide("STATIC");
        let title = crate::wide::wide("rf explorer_catch unveil test");
        let h = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPEDWINDOW,
                -4000,
                -4000,
                200,
                100,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        };
        let how = veil(h);
        assert!(how.is_some(), "expected layered veil to succeed on test window");
        let veiled_ex = unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) };
        assert_ne!(veiled_ex & WS_EX_LAYERED.0 as isize, 0, "layered bit added while veiled");
        let mut alpha: u8 = 255;
        let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
        assert!(unsafe { GetLayeredWindowAttributes(h, None, Some(&mut alpha), Some(&mut flags)) }.is_ok());
        assert_eq!(alpha, 0, "alpha held at zero while veiled");

        restore_window(h, how);
        let restored_ex = unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) };
        assert_eq!(restored_ex & WS_EX_LAYERED.0 as isize, 0, "added layered bit removed on restore");
        let _ = unsafe { DestroyWindow(h) };
    }

    #[test]
    fn shutdown_restores_recorded_windows_and_blocks_late_veils() {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW};
        let class = crate::wide::wide("STATIC");
        let title = crate::wide::wide("rf explorer_catch shutdown test");
        let h = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPEDWINDOW,
                -4000,
                -4000,
                200,
                100,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        };
        ON.store(true, Ordering::SeqCst);
        let how = veil(h);
        record_veiled(h.0 as isize, how);
        assert!(own_veil_record_path().exists(), "record file written while veiled");

        shutdown();
        assert!(!own_veil_record_path().exists(), "record file removed on shutdown");
        let restored_ex = unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) };
        assert_eq!(restored_ex & WS_EX_LAYERED.0 as isize, 0, "shutdown restored veiled window");

        // A concurrent veil racing right after shutdown must immediately restore itself.
        let late_how = veil(h);
        record_veiled(h.0 as isize, late_how);
        let after_late = unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) };
        assert_eq!(after_late & WS_EX_LAYERED.0 as isize, 0, "late record_veiled after shutdown immediately restores window");
        assert!(!own_veil_record_path().exists(), "late record_veiled does not leave stale record file");
        let _ = unsafe { DestroyWindow(h) };
    }
}
