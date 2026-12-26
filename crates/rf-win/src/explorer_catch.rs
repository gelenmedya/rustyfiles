//! Explorer windows that other programs open, taken over: the window is read (its folder and the selected item), closed, and the
//! same place is opened in rustyfiles. An option, off by default.
//!
//! WHY (issue 37: download managers such as IDM and Mister Download Manager opened File Explorer for "Open containing folder"
//! although rustyfiles is the default file manager). Such a program starts `explorer.exe /select,"<file>"` by name, so nothing
//! that decides the default is asked; the only thing rustyfiles can do is notice the window that appears.
//!
//! HOW (issue 4371). Watch CREATE only in Explorer processes, so we can make a new frame transparent before it paints.
//! SHOW also covers a new Explorer process we haven't seen yet. Only a frame waiting for its folder and selection needs
//! a timer. A shell place such as Control Panel is given back, as is any window still waiting when we stop.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, Once};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WAIT_TIMEOUT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_TRANSITIONS_FORCEDISABLED, DwmSetWindowAttribute};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{GetCurrentThreadId, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EVENT_OBJECT_CREATE, EVENT_OBJECT_SHOW, FindWindowExW, GA_ROOT, GWL_EXSTYLE, GetAncestor,
    GetClassNameW, GetLayeredWindowAttributes, GetMessageW, GetWindowLongPtrW, GetWindowThreadProcessId, IsWindow, IsWindowVisible,
    KillTimer, LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, MSG, OBJID_WINDOW, PM_NOREMOVE, PeekMessageW, PostMessageW,
    PostThreadMessageW, SW_HIDE, SW_SHOW, SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, ShowWindow, TranslateMessage,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_CLOSE, WM_QUIT, WM_TIMER, WS_EX_LAYERED,
};
use windows::core::{PCWSTR, w};

const VEIL_RECORD_PREFIX: &str = "rustyfiles-explorer-veiled-";
const VEIL_RECORD_SUFFIX: &str = ".txt";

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
    closing: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct VeiledEntry {
    key: isize,
    /// Original `GWL_EXSTYLE` before applying `WS_EX_LAYERED` + `alpha = 0`, or `None` when `SW_HIDE` fallback was used.
    original_ex: Option<isize>,
}

// A new watcher claims STARTING only after its message queue exists. An old one coming back
// from a shell call after a quick off/on must not close a window the user has already got back.
const STARTING: u32 = u32::MAX;
static WATCHER: AtomicU32 = AtomicU32::new(0);
/// Until when (milliseconds since 1970) a new Explorer window is left alone: rustyfiles is opening one itself.
static QUIET_UNTIL: AtomicU64 = AtomicU64::new(0);
static HANDLER: Mutex<Option<Box<dyn Fn(Caught) + Send>>> = Mutex::new(None);
/// Globally tracked veiled windows so shutdown, panics, or setting changes from any thread can restore them synchronously.
static VEILED: Mutex<Vec<VeiledEntry>> = Mutex::new(Vec::new());
static PANIC_HOOK_INSTALLED: Once = Once::new();

/// Explorer can reset the layered style as it shows a frame. Check only that frame while it settles.
const WAITING_TICK_MS: u32 = 15;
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

/// The callback runs on the watcher's thread, after a folder is taken over.
pub fn set(on: bool, found: impl Fn(Caught) + Send + 'static) {
    if !on {
        shutdown();
        return;
    }
    PANIC_HOOK_INSTALLED.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            stop_watcher();
            prev(info);
        }));
    });
    *HANDLER.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(found));
    if WATCHER.compare_exchange(0, STARTING, Ordering::SeqCst, Ordering::SeqCst).is_ok()
        && let Err(e) = std::thread::Builder::new().name("explorer-catch".into()).spawn(run)
    {
        let _ = WATCHER.compare_exchange(STARTING, 0, Ordering::SeqCst, Ordering::SeqCst);
        log::warn!("explorer catch: {e}");
    }
}

fn watching() -> bool {
    WATCHER.load(Ordering::SeqCst) == unsafe { GetCurrentThreadId() }
}

/// Give back every veiled window before quit, restart or update, even if the shell is busy.
pub fn shutdown() {
    stop_watcher();
    if let Ok(mut h) = HANDLER.try_lock() {
        *h = None;
    }
}

fn stop_watcher() {
    let tid = WATCHER.swap(0, Ordering::SeqCst);
    if tid != 0 && tid != STARTING && tid != unsafe { GetCurrentThreadId() } {
        let _ = unsafe { PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0)) };
    }
    if tid != 0 {
        restore_all_veiled();
    }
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

fn record_veiled(key: isize, original_ex: Option<isize>) -> bool {
    let mut v = VEILED.lock().unwrap_or_else(|e| e.into_inner());
    if !watching() {
        drop(v);
        restore_window(HWND(key as *mut _), original_ex);
        return false;
    }
    v.push(VeiledEntry { key, original_ex });
    sync_veil_record_file(&v);
    true
}

fn take_veiled(key: isize) -> Option<VeiledEntry> {
    let mut v = VEILED.lock().unwrap_or_else(|e| e.into_inner());
    if !watching() {
        return None;
    }
    let at = v.iter().position(|e| e.key == key)?;
    let entry = v.swap_remove(at);
    sync_veil_record_file(&v);
    if v.is_empty() {
        *v = Vec::new();
    }
    Some(entry)
}

fn restore_all_veiled() {
    let entries = {
        let mut v = VEILED.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *v)
    };
    if !entries.is_empty() {
        for entry in entries {
            restore_window(HWND(entry.key as *mut _), entry.original_ex);
        }
        let _ = std::fs::remove_file(own_veil_record_path());
    }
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

/// Sweeps any leftover veil records from dead RustyFiles processes on startup.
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
    static SEEN: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
    static WAITING: RefCell<Vec<WaitingWindow>> = const { RefCell::new(Vec::new()) };
    static CREATE_HOOKS: RefCell<Vec<(u32, HWINEVENTHOOK)>> = const { RefCell::new(Vec::new()) };
    static WAITING_TIMER: Cell<Option<usize>> = const { Cell::new(None) };
    static LAST_INSPECT: Cell<Option<Instant>> = const { Cell::new(None) };
}

fn is_explorer(name: &[u16]) -> bool {
    let name = name.split(|&c| c == 0).next().unwrap_or_default();
    name.len() == b"explorer.exe".len()
        && name.iter().zip(b"explorer.exe").all(|(&c, b)| c < 128 && (c as u8).eq_ignore_ascii_case(b))
}

/// A global CREATE hook would deliver every application's controls. Take a process snapshot on
/// enable and when SHOW reveals a new Explorer (a shell restart or a separate folder process).
fn sync_create_hooks() {
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else { return };
    let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    let mut live = Vec::new();
    let mut more = unsafe { Process32FirstW(snap, &mut entry) }.is_ok();
    while more {
        if entry.th32ProcessID != 0 && is_explorer(&entry.szExeFile) {
            live.push(entry.th32ProcessID);
        }
        more = unsafe { Process32NextW(snap, &mut entry) }.is_ok();
    }
    let _ = unsafe { CloseHandle(snap) };
    let mut hooks = CREATE_HOOKS.take();
    hooks.retain(|&(pid, hook)| {
        if live.contains(&pid) {
            return true;
        }
        let _ = unsafe { UnhookWinEvent(hook) };
        false
    });
    let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
    for pid in live {
        if hooks.iter().any(|&(p, _)| p == pid) {
            continue;
        }
        let hook = unsafe { SetWinEventHook(EVENT_OBJECT_CREATE, EVENT_OBJECT_CREATE, None, Some(on_event), pid, 0, flags) };
        if !hook.is_invalid() {
            hooks.push((pid, hook));
        }
    }
    CREATE_HOOKS.set(hooks);
}

fn ensure_waiting_timer() -> bool {
    if WAITING_TIMER.get().is_none() {
        let id = unsafe { SetTimer(None, 0, WAITING_TICK_MS, None) };
        if id == 0 {
            return false;
        }
        WAITING_TIMER.set(Some(id));
    }
    true
}

fn stop_waiting_timer_if_idle() {
    if WAITING.with_borrow(|w| w.is_empty()) && let Some(id) = WAITING_TIMER.take() {
        let _ = unsafe { KillTimer(None, id) };
        LAST_INSPECT.set(None);
        WAITING.take();
    }
}

fn is_relevant_event(event: u32, id_object: i32, id_child: i32) -> bool {
    id_child == 0 && id_object == OBJID_WINDOW.0 && matches!(event, EVENT_OBJECT_CREATE | EVENT_OBJECT_SHOW)
}

/// Pure decision for whether a waiting veiled window is ready to inspect (or has timed out waiting to show).
fn is_due_to_inspect(veiled_elapsed: Duration, shown_elapsed: Option<Duration>) -> bool {
    match shown_elapsed {
        Some(shown) => shown >= SETTLE,
        None => veiled_elapsed >= PRE_SHOW_GIVE_UP,
    }
}

// CREATE is delivered asynchronously. If the new frame has already become visible, it still
// belongs to us. Only the visible windows seeded before watching are pre-existing.
fn handle_cabinet(hwnd: HWND, shown: bool) {
    let key = hwnd.0 as isize;
    let now = Instant::now();
    let visible = shown || unsafe { IsWindowVisible(hwnd) }.as_bool();
    if WAITING.with_borrow_mut(|waiting| {
        let Some(entry) = waiting.iter_mut().find(|e| e.key == key) else { return false };
        if visible {
            entry.shown_at.get_or_insert(now);
        }
        true
    }) {
        keep_veiled(hwnd, key);
        return;
    }

    let new = SEEN.with_borrow_mut(|seen| {
        if seen.contains(&key) {
            return false;
        }
        seen.retain(|&k| unsafe { IsWindow(Some(HWND(k as *mut _))) }.as_bool());
        seen.push(key);
        true
    });
    // Do not hide a window we cannot revisit, even if Windows has run out of timers.
    if !new || quiet_now() || !ensure_waiting_timer() {
        return;
    }
    if record_veiled(key, veil(hwnd)) {
        WAITING.with_borrow_mut(|w| w.push(WaitingWindow {
            key,
            veiled_at: now,
            shown_at: visible.then_some(now),
            closing: false,
        }));
    } else {
        stop_waiting_timer_if_idle();
    }
}

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, event: u32, hwnd: HWND, id_object: i32, id_child: i32, _: u32, _: u32) {
    if hwnd.is_invalid() || !is_relevant_event(event, id_object, id_child) || !watching()
        || unsafe { GetAncestor(hwnd, GA_ROOT) } != hwnd
    {
        return;
    }
    // Check the class once, without allocating a String for every window shown on the desktop.
    let mut buf = [0u16; 32];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) }.max(0) as usize;
    let class_is = |name: &str| name.encode_utf16().eq(buf[..len].iter().copied());
    let shown = event == EVENT_OBJECT_SHOW;
    if class_is("CabinetWClass") {
        handle_cabinet(hwnd, shown);
    } else if !shown || !(class_is("Shell_TrayWnd") || class_is("Progman")) {
        return;
    }
    if shown {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid != 0 && !CREATE_HOOKS.with_borrow(|hooks| hooks.iter().any(|&(p, _)| p == pid)) {
            sync_create_hooks();
        }
    }
}

fn keep_veiled(hwnd: HWND, key: isize) {
    let original = VEILED.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|e| e.key == key).and_then(|e| e.original_ex);
    let Some(original) = original else { return };
    if !watching() {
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
            if !watching() {
                restore_window(hwnd, Some(original));
            }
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
    if let Some(entry) = take_veiled(key) {
        restore_window(hwnd, entry.original_ex);
    }
}

fn seed_existing_cabinets() {
    let mut after: Option<HWND> = None;
    while let Ok(hwnd) = unsafe { FindWindowExW(None, after, w!("CabinetWClass"), PCWSTR::null()) } {
        if unsafe { IsWindowVisible(hwnd) }.as_bool() {
            SEEN.with_borrow_mut(|s| s.push(hwnd.0 as isize));
        }
        after = Some(hwnd);
    }
}

fn on_waiting_tick() {
    let now = Instant::now();
    let inspect = LAST_INSPECT.get().is_none_or(|t| now.duration_since(t) >= INSPECT_EVERY);
    if inspect {
        LAST_INSPECT.set(Some(now));
    }
    // Shell calls can pump messages, including SHOW for a second frame. Keep no borrow across a
    // call. New frames are appended, so walking backwards needs no per-tick copy of the queue.
    let count = WAITING.with_borrow(Vec::len);
    for i in (0..count).rev() {
        if !watching() {
            return;
        }
        let entry = WAITING.with_borrow(|w| w[i]);
        let key = entry.key;
        let hwnd = HWND(key as *mut _);
        if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            SEEN.with_borrow_mut(|s| s.retain(|&k| k != key));
            let _ = take_veiled(key);
        } else {
            keep_veiled(hwnd, key);
            if entry.shown_at.is_none() && unsafe { IsWindowVisible(hwnd) }.as_bool() {
                WAITING.with_borrow_mut(|w| w[i].shown_at = Some(now));
                continue;
            }
            let shown = entry.shown_at.map(|t| now.duration_since(t));
            if !inspect || !is_due_to_inspect(now.duration_since(entry.veiled_at), shown) {
                continue;
            }
            match shown {
                Some(elapsed) if entry.closing && elapsed < GIVE_UP => continue,
                Some(elapsed) if !entry.closing => {
                    if !inspect_window(hwnd, key, elapsed, i) {
                        continue;
                    }
                }
                _ => give_back(key),
            }
        }
        WAITING.with_borrow_mut(|w| w.remove(i));
    }
    stop_waiting_timer_if_idle();
}

/// Keep waiting while Explorer fills its view or is closing.
fn inspect_window(hwnd: HWND, key: isize, elapsed: Duration, index: usize) -> bool {
    use crate::look::target::ExplorerPlace;
    let place = crate::look::target::explorer_place_now(key);
    if !watching() {
        return true;
    }
    match place {
        ExplorerPlace::Folder(c) => {
            if unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) }.is_err() {
                give_back(key);
            } else {
                // WM_CLOSE is asynchronous. Keep the record until the frame is gone, and
                // give it back on timeout if Explorer ignored the request. Hand it over once.
                WAITING.with_borrow_mut(|w| w[index].closing = true);
                log::info!("explorer catch: took over {:?}", c.folder);
                if let Ok(h) = HANDLER.lock() && let Some(f) = h.as_ref() {
                    f(c);
                }
                return false;
            }
        }
        ExplorerPlace::NotReady if elapsed < GIVE_UP => return false,
        ExplorerPlace::NotReady | ExplorerPlace::Elsewhere => give_back(key),
    }
    true
}

fn run() {
    let mut msg = MSG::default();
    let _ = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE) };
    let tid = unsafe { GetCurrentThreadId() };
    if WATCHER.compare_exchange(STARTING, tid, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return;
    }
    let mut com = false;
    recover_stale_veiled_records();
    seed_existing_cabinets();
    let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
    let show = unsafe { SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, None, Some(on_event), 0, 0, flags) };
    sync_create_hooks();
    if show.is_invalid() {
        log::warn!("explorer catch: the window show hook could not be set");
    }
    while watching() && unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        if msg.message == WM_TIMER && msg.hwnd.is_invalid() && WAITING_TIMER.get() == Some(msg.wParam.0) {
            // Only reading a waiting window needs the shell's COM apartment.
            if !com {
                com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
            }
            on_waiting_tick();
            if com && WAITING_TIMER.get().is_none() {
                unsafe { CoUninitialize() };
                com = false;
            }
            continue;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    if WATCHER.compare_exchange(tid, 0, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
        restore_all_veiled();
    }
    WAITING.take();
    stop_waiting_timer_if_idle();
    for (_, hook) in CREATE_HOOKS.take() {
        let _ = unsafe { UnhookWinEvent(hook) };
    }
    if !show.is_invalid() {
        let _ = unsafe { UnhookWinEvent(show) };
    }
    if com {
        unsafe { CoUninitialize() };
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
    use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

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
    fn only_create_and_show_root_window_events_are_relevant() {
        assert!(is_relevant_event(EVENT_OBJECT_CREATE, OBJID_WINDOW.0, 0));
        assert!(is_relevant_event(EVENT_OBJECT_SHOW, OBJID_WINDOW.0, 0));
        assert!(!is_relevant_event(EVENT_OBJECT_SHOW, -4, 0));
        assert!(!is_relevant_event(EVENT_OBJECT_CREATE, OBJID_WINDOW.0, 1));
    }

    #[test]
    fn only_explorer_processes_get_create_events() {
        let wide = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        assert!(is_explorer(&wide("Explorer.EXE\0unused")));
        assert!(!is_explorer(&wide("iexplore.exe")));
        assert!(!is_explorer(&wide("explorer.exe.bak")));
        assert!(!is_explorer(&wide("myexplorer.exe")));
    }

    #[test]
    fn settle_waits_for_shown_window_and_pre_show_timeout_protects_hidden_windows() {
        assert!(!is_due_to_inspect(Duration::from_millis(800), None), "hidden window does not settle before ShowWindow");
        assert!(is_due_to_inspect(PRE_SHOW_GIVE_UP, None), "hidden window eventually times out safely");
        assert!(!is_due_to_inspect(Duration::from_secs(1), Some(Duration::from_millis(200))), "waits SETTLE after ShowWindow");
        assert!(is_due_to_inspect(Duration::from_secs(1), Some(SETTLE)), "inspects once SETTLE elapsed after ShowWindow");
    }

    #[test]
    fn waiting_timer_runs_only_while_waiting_is_non_empty() {
        assert_eq!(WAITING_TIMER.get(), None, "no timer at rest");
        WAITING.with_borrow_mut(|w| w.push(WaitingWindow { key: 1, veiled_at: Instant::now(), shown_at: None, closing: false }));
        assert!(ensure_waiting_timer());
        let id = WAITING_TIMER.get();
        assert!(id.is_some());
        assert!(ensure_waiting_timer());
        assert_eq!(WAITING_TIMER.get(), id, "all waiting frames share one timer");
        stop_waiting_timer_if_idle();
        assert_eq!(WAITING_TIMER.get(), id, "still needed");
        WAITING.with_borrow_mut(Vec::clear);
        stop_waiting_timer_if_idle();
        assert_eq!(WAITING_TIMER.get(), None);
        assert_eq!(WAITING.with_borrow(Vec::capacity), 0);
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

    fn test_window() -> HWND {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW};
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0), w!("STATIC"), w!("rf explorer_catch test"), WS_OVERLAPPEDWINDOW,
                -4000, -4000, 200, 100, None, None, None, None,
            ).unwrap()
        }
    }

    #[test]
    fn restore_window_clears_added_layered_style_and_restores_alpha() {
        let h = test_window();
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
        let h = test_window();
        WATCHER.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
        let how = veil(h);
        record_veiled(h.0 as isize, how);
        assert!(own_veil_record_path().exists(), "record file written while veiled");

        shutdown();
        assert!(!watching());
        assert!(!own_veil_record_path().exists(), "record file removed on shutdown");
        assert_eq!(VEILED.lock().unwrap().capacity(), 0, "veiled buffer capacity released on shutdown");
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
