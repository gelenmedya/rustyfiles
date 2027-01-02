//! Explorer windows that other programs open, taken over: the window is read (its folder and the selected item), closed, and the
//! same place is opened in rustyfiles. An option, off by default.
//!
//! WHY (issue 37: download managers such as IDM and Mister Download Manager opened File Explorer for "Open containing folder"
//! although rustyfiles is the default file manager). Such a program starts `explorer.exe /select,"<file>"` by name, so nothing
//! that decides the default is asked; the only thing rustyfiles can do is notice the window that appears.
//!
//! HOW. A new system Explorer can name its file or folder before it creates the frame. Open that place early
//! and keep the transparent frame from taking the keyboard. Only the first
//! SHOW starts the wait for its folder and selection, which Explorer fills in later. A window whose
//! folder is no file-system folder (This PC, Control Panel) is left alone, and so is every window shown while rustyfiles itself
//! is opening Explorer ([`quiet_for`]).

mod select_launch;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EVENT_OBJECT_SHOW, EVENT_SYSTEM_FOREGROUND, GA_ROOT, GWL_EXSTYLE, GetAncestor, GetMessageW, GetWindowLongPtrW, IsWindowVisible, KillTimer, LWA_ALPHA, MSG, OBJID_WINDOW,
    PostMessageW, PostThreadMessageW, SW_HIDE, SW_SHOW, SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, ShowWindow, TranslateMessage, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS, WM_CLOSE, WM_TIMER, WS_EX_LAYERED,
};

/// GetTickCount and the time of the last input both wrap after about 49 days.
fn no_input_since(since: u32, now: u32, last: u32) -> bool {
    since != 0 && now.wrapping_sub(since) < 2000 && since.wrapping_sub(last) < (1 << 31)
}

/// Windows can send the deactivation before the other thread's activation callback or deliver
/// it late. Across processes the next window handle can be null. Always let the user switch.
fn stale_deactivation(folder: HWND, next: LPARAM) -> bool {
    use windows::Win32::System::SystemInformation::GetTickCount;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetPropW, IsIconic};
    use windows::core::w;

    unsafe {
        let frame = HWND(GetPropW(folder, w!("rustyfiles.SelectFrame")).0);
        if frame.is_invalid() || (next.0 != 0 && next.0 != frame.0 as isize) || IsIconic(folder).as_bool()
            || GetPropW(frame, w!("rustyfiles.SelectFolder")).0 != folder.0 || !select_launch::transparent(frame.0 as isize) {
            return false;
        }
        let front = GetForegroundWindow();
        if (!front.is_invalid() && front != folder) || GetPropW(frame, w!("rustyfiles.SelectFront")).0 != folder.0 {
            return false;
        }
        let now = GetTickCount();
        let returned = GetPropW(frame, w!("rustyfiles.SelectReturn")).0 as u32;
        if returned != 0 && now.wrapping_sub(returned) <= 32 {
            return true;
        }
        // Before the return mark exists, only decline a change at SHOW with no intervening user input.
        let since = GetPropW(frame, w!("rustyfiles.SelectSince")).0 as u32;
        let mut input = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, ..Default::default() };
        IsWindowVisible(frame).as_bool() && GetLastInputInfo(&mut input).as_bool() && no_input_since(since, now, input.dwTime)
    }
}

unsafe extern "system" fn folder_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{WM_NCACTIVATE, WM_NCDESTROY};

    if msg == WM_NCACTIVATE && w.0 == 0 && ON.load(Ordering::Relaxed) && stale_deactivation(hwnd, l) {
        return LRESULT(0);
    }
    if msg == WM_NCDESTROY {
        let _ = unsafe { RemoveWindowSubclass(hwnd, Some(folder_proc), 1) };
    }
    unsafe { DefSubclassProc(hwnd, msg, w, l) }
}

pub(crate) fn watch_folder(key: isize) {
    let _ = unsafe { windows::Win32::UI::Shell::SetWindowSubclass(HWND(key as *mut _), Some(folder_proc), 1, 0) };
}

/// Where an Explorer window was: its folder, and the item selected in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caught {
    pub folder: PathBuf,
    pub selected: Option<PathBuf>,
}

impl Caught {
    /// A search can select an item from a different folder. Opening that item would take us to the wrong place.
    pub fn selected_child(&self) -> Option<&std::path::Path> {
        self.selected.as_deref().filter(|item| item.parent() == Some(self.folder.as_path()))
    }
}

static ON: AtomicBool = AtomicBool::new(false);
static STARTED: AtomicBool = AtomicBool::new(false);
/// Until when (milliseconds since 1970) a new Explorer window is left alone: rustyfiles is opening one itself.
static QUIET_UNTIL: AtomicU64 = AtomicU64::new(0);
static HANDLER: Mutex<Option<Box<dyn Fn(Caught) + Send>>> = Mutex::new(None);

/// Give Explorer time to fill its view unless the selected item is already there.
const SETTLE: Duration = Duration::from_millis(600);
/// The first check runs as soon as SHOW returns. Retry briefly if Explorer has not selected the file yet.
const WM_LOOK: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 1;
const RETRY_MS: u32 = 40;
const RETRY_FOR: Duration = Duration::from_millis(180);
/// How long a window that is not ready yet is tried again.
const GIVE_UP: Duration = Duration::from_secs(4);
/// How many consecutive `look_at_waiting` checks (every 200 ms after [`SETTLE`]) a window must stay on Home before it is taken over,
/// so an Explorer window that briefly passes through Home on its way to a target folder is not closed before reaching that folder.
const HOME_CONFIRM_LOOKS: u8 = 4;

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
/// every window taken over, after it was closed.
pub fn set(on: bool, found: impl Fn(Caught) + Send + 'static) {
    ON.store(on, Ordering::Relaxed);
    if !on {
        return;
    }
    if let Ok(mut h) = HANDLER.lock() {
        *h = Some(Box::new(found));
    }
    if STARTED.swap(true, Ordering::Relaxed) {
        return;
    }
    std::thread::Builder::new().name("explorer-catch".into()).spawn(run).ok();
}

thread_local! {
    /// Windows seen (shown at least once), and those waiting to be read: (window, first seen, consecutive Home looks).
    static SEEN: std::cell::RefCell<HashSet<isize>> = std::cell::RefCell::new(HashSet::new());
    static WAITING: std::cell::RefCell<Vec<(isize, Instant, u8)>> = const { std::cell::RefCell::new(Vec::new()) };
    static VEILED: std::cell::RefCell<HashMap<isize, Veil>> = std::cell::RefCell::new(HashMap::new());
}

enum Veil {
    /// We added WS_EX_LAYERED before SHOW. Only SHOW can start the wait for the selection.
    BeforeShow(Instant),
    Transparent { added_layer: bool },
    Hidden,
}

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, event: u32, hwnd: HWND, id_object: i32, id_child: i32, _: u32, _: u32) {
    if id_object != OBJID_WINDOW.0 || id_child != 0 || hwnd.is_invalid() || !ON.load(Ordering::Relaxed) {
        return;
    }
    // top-level Explorer frames only
    if unsafe { GetAncestor(hwnd, GA_ROOT) } != hwnd || crate::look::target::class_of(hwnd) != "CabinetWClass" {
        return;
    }
    if handle_frame(hwnd, event, quiet_now) {
        // Asking Explorer about its view can pump messages. Do it outside the WinEvent callback.
        let _ = unsafe { PostThreadMessageW(GetCurrentThreadId(), WM_LOOK, WPARAM(0), LPARAM(hwnd.0 as isize)) };
    }
}

/// True only for a newly queued window.
fn handle_frame(hwnd: HWND, event: u32, quiet: impl FnOnce() -> bool) -> bool {
    let key = hwnd.0 as isize;
    if event == EVENT_SYSTEM_FOREGROUND {
        // A program can start a fresh Explorer process for /select. On Windows 10 it can activate the frame hundreds of milliseconds
        // before SHOW (issue 4371). Switching to an existing window must never start a takeover.
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() && !quiet() {
            veil_before_show(hwnd);
        }
        return false;
    }
    if event != EVENT_OBJECT_SHOW || !SEEN.with_borrow_mut(|s| s.insert(key)) {
        return false;
    }
    if quiet() {
        give_back(key);
        return false;
    }
    // Explorer can reset the style as it shows the frame. Remember who added the layer even after a second attempt.
    let veil = if let Some(added) = make_transparent(hwnd, false) {
        Veil::Transparent { added_layer: added || VEILED.with_borrow(|v| v.contains_key(&key)) }
    } else {
        // A hidden window loses the foreground (issues 4556 and 2864). Hide only as a last resort after SHOW.
        give_back(key);
        let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
        Veil::Hidden
    };
    VEILED.with_borrow_mut(|v| v.insert(key, veil));
    WAITING.with(|w| w.borrow_mut().push((key, Instant::now(), 0)));
    true
}

fn veil_before_show(hwnd: HWND) {
    let key = hwnd.0 as isize;
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() && !SEEN.with_borrow(|s| s.contains(&key))
        && !VEILED.with_borrow(|v| v.contains_key(&key)) && make_transparent(hwnd, true).is_some() {
        VEILED.with_borrow_mut(|v| v.insert(key, Veil::BeforeShow(Instant::now())));
    }
}

/// Return whether we added the layer. Leave an existing layer alone until SHOW.
fn make_transparent(hwnd: HWND, before_show: bool) -> Option<bool> {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let added = ex & WS_EX_LAYERED.0 as isize == 0;
        if added {
            let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_LAYERED.0 as isize);
        } else if before_show {
            return None;
        }
        if SetLayeredWindowAttributes(hwnd, windows::Win32::Foundation::COLORREF(0), 0, LWA_ALPHA).is_ok() {
            return Some(added);
        }
        if added {
            remove_layer(hwnd);
        }
        None
    }
}

fn remove_layer(hwnd: HWND) {
    // Keep any other changes Explorer made while setting up the frame.
    unsafe {
        let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, current & !(WS_EX_LAYERED.0 as isize));
    }
}

/// Brings back a window that was put out of sight while it was read and is not taken over.
fn give_back(key: isize) {
    let hwnd = HWND(key as *mut _);
    let Some(how) = VEILED.with_borrow_mut(|v| v.remove(&key)) else { return };
    unsafe {
        match how {
            Veil::BeforeShow(_) | Veil::Transparent { .. } => {
                let _ = SetLayeredWindowAttributes(hwnd, windows::Win32::Foundation::COLORREF(0), 255, LWA_ALPHA);
                if !matches!(how, Veil::Transparent { added_layer: false }) {
                    remove_layer(hwnd);
                }
            }
            Veil::Hidden => {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
        }
    }
}

fn run() {
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let hook = unsafe {
        SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, None, Some(on_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS)
    };
    if hook.is_invalid() {
        log::warn!("explorer catch: the window hook could not be set");
        return;
    }
    // a look at the waiting windows five times a second
    let timer = unsafe { SetTimer(None, 0, 200, None) };
    if timer == 0 {
        return;
    }
    let foreground = unsafe {
        SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(on_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS)
    };
    if foreground.is_invalid() {
        log::warn!("explorer catch: only SHOW events are available");
    }
    let mut launches = select_launch::Watch::default();
    launches.refresh();
    let mut retry = 0;
    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        let look = match msg.message {
            select_launch::LAUNCH if msg.hwnd.is_invalid() => {
                launches.launch(msg.wParam.0 as u32);
                continue;
            }
            select_launch::FRAME if msg.hwnd.is_invalid() => {
                launches.frame(msg.lParam.0, msg.wParam.0 as u32);
                continue;
            }
            WM_LOOK if msg.hwnd.is_invalid() => Some(Look::Shown(msg.lParam.0)),
            WM_TIMER if msg.hwnd.is_invalid() && msg.wParam.0 == timer => Some(Look::Regular),
            WM_TIMER if msg.hwnd.is_invalid() && retry != 0 && msg.wParam.0 == retry => Some(Look::Retry),
            _ => None,
        };
        if let Some(look) = look {
            if matches!(look, Look::Regular) {
                launches.refresh();
            }
            look_at_waiting(look, &mut launches);
            let early = WAITING.with_borrow(|w| w.iter().any(|(_, first, _)| first.elapsed() < RETRY_FOR));
            if early && retry == 0 {
                retry = unsafe { SetTimer(None, 0, RETRY_MS, None) };
            } else if !early && retry != 0 {
                let _ = unsafe { KillTimer(None, retry) };
                retry = 0;
            }
            continue;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    release_unshown(false, Instant::now());
    if retry != 0 {
        let _ = unsafe { KillTimer(None, retry) };
    }
    let _ = unsafe { KillTimer(None, timer) };
}

/// Advances the consecutive-Home confirmation count. Returns `(new_count, confirmed)`.
fn confirm_home(hits: u8) -> (u8, bool) {
    let next = hits.saturating_add(1);
    (next, next >= HOME_CONFIRM_LOOKS)
}

/// An activation without SHOW must never cause a hidden frame to be shown or closed.
fn release_unshown(enabled: bool, now: Instant) {
    let expired = VEILED.with_borrow(|v| v.iter().filter_map(|(&key, veil)| match veil {
        Veil::BeforeShow(at) if !enabled || now.duration_since(*at) >= GIVE_UP => Some(key),
        _ => None,
    }).collect::<Vec<_>>());
    for key in expired {
        give_back(key);
    }
}

/// A /select request can be ready on the first look. A folder alone can still be waiting for its selection (issue 37).
fn ready_to_take(place: &crate::look::target::ExplorerPlace, elapsed: Duration) -> bool {
    elapsed >= SETTLE || matches!(place, crate::look::target::ExplorerPlace::Folder(c) if c.selected_child().is_some())
}

#[derive(Clone, Copy)]
enum Look {
    Shown(isize),
    Retry,
    Regular,
}

impl Look {
    // A delayed message or a second window opening must never count as another confirmation of Home.
    fn due(self, key: isize, elapsed: Duration) -> bool {
        match self {
            Self::Shown(window) => window == key && elapsed < RETRY_FOR,
            Self::Retry => elapsed < RETRY_FOR,
            Self::Regular => true,
        }
    }
}

fn look_at_waiting(look: Look, launches: &mut select_launch::Watch) {
    release_unshown(ON.load(Ordering::Relaxed), Instant::now());
    let due = WAITING.with_borrow(Clone::clone);
    for (key, first, home_hits) in due {
        if !ON.load(Ordering::Relaxed) {
            // switched off meanwhile: every window still waiting is shown again
            for (k, _, _) in WAITING.with(|w| std::mem::take(&mut *w.borrow_mut())) {
                give_back(k);
            }
            return;
        }
        let hwnd = HWND(key as *mut _);
        use crate::look::target::ExplorerPlace;
        let elapsed = first.elapsed();
        if !look.due(key, elapsed) {
            continue;
        }
        // A late Explorer frame can still take the keyboard while the shell answers this call.
        let focus = if matches!(look, Look::Shown(_)) { launches.keep_focus(key) } else { None };
        let place = crate::look::target::explorer_place_now(key);
        drop(focus);
        log::debug!("explorer catch: checked after {elapsed:?}, query took {:?}", first.elapsed().saturating_sub(elapsed));
        if !ready_to_take(&place, elapsed) && !matches!(&place, ExplorerPlace::Folder(c) if launches.known_folder(key, c)) {
            continue;
        }
        let done = match place {
            ExplorerPlace::Folder(c) => {
                VEILED.with_borrow_mut(|v| v.remove(&key));
                let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                log::info!("explorer catch: took over {:?}", c.folder);
                if launches.already_opened(&c) {
                    log::debug!("explorer catch: early selection confirmed");
                } else if let Ok(h) = HANDLER.lock()
                    && let Some(f) = h.as_ref()
                {
                    f(c);
                }
                true
            }
            // wait until the window stays on Home for several consecutive looks so windows passing through Home to a folder are not stolen
            ExplorerPlace::Home => {
                let (next, confirmed) = confirm_home(home_hits);
                if confirmed {
                    VEILED.with_borrow_mut(|v| v.remove(&key));
                    let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                    log::info!("explorer catch: took over Home");
                    if let Ok(h) = HANDLER.lock()
                        && let Some(f) = h.as_ref()
                    {
                        f(Caught { folder: PathBuf::from("::{f874310e-b6b7-47dc-bc84-b9e6b38f5903}"), selected: None });
                    }
                    true
                } else {
                    WAITING.with(|w| {
                        if let Some(entry) = w.borrow_mut().iter_mut().find(|(k, _, _)| *k == key) {
                            entry.2 = next;
                        }
                    });
                    false
                }
            }
            // no file-system folder (This PC, Control Panel): left alone, and seen again at once
            ExplorerPlace::Elsewhere => {
                give_back(key);
                true
            }
            // not ready yet: tried again for a while, then left alone (and shown)
            ExplorerPlace::NotReady => {
                if home_hits != 0 {
                    WAITING.with(|w| {
                        if let Some(entry) = w.borrow_mut().iter_mut().find(|(k, _, _)| *k == key) {
                            entry.2 = 0;
                        }
                    });
                }
                let over = first.elapsed() >= GIVE_UP;
                if over {
                    give_back(key);
                }
                over
            }
        };
        if done {
            launches.finished(key);
            WAITING.with(|w| w.borrow_mut().retain(|(k, _, _)| *k != key));
        }
    }
}

/// The command line that shows a caught place in rustyfiles: the selected item in its folder, or the folder.
pub fn args_for(c: &Caught) -> Vec<std::ffi::OsString> {
    match c.selected_child() {
        Some(item) => {
            let mut a = std::ffi::OsString::from("/select,");
            a.push(item.as_os_str());
            vec![a]
        }
        None => vec![c.folder.clone().into_os_string()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GetLayeredWindowAttributes, WINDOW_STYLE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };
    use windows::core::w;

    /// Use a hidden window owned by this test. No hooks or real Explorer windows are needed.
    fn with_frame(test: impl FnOnce(HWND, isize)) {
        let hwnd = unsafe {
            CreateWindowExW(WS_EX_TOOLWINDOW, w!("STATIC"), w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, None, None, None, None).unwrap()
        };
        let key = hwnd.0 as isize;
        test(hwnd, key);
        give_back(key);
        WAITING.with_borrow_mut(|w| w.retain(|e| e.0 != key));
        SEEN.with_borrow_mut(|s| s.remove(&key));
        unsafe { DestroyWindow(hwnd).unwrap() };
    }

    fn alpha(hwnd: HWND) -> Option<u8> {
        let mut a = 255;
        unsafe { GetLayeredWindowAttributes(hwnd, None, Some(&mut a), None) }.ok().map(|_| a)
    }

    #[test]
    fn a_new_user_action_or_an_expired_watch_allows_the_switch() {
        assert!(no_input_since(80, 700, 60));
        assert!(!no_input_since(80, 700, 500));
        assert!(!no_input_since(80, 700, 701));
        assert!(!no_input_since(80, 2080, 60));
        assert!(!no_input_since(0, 50, 0));
        assert!(no_input_since(u32::MAX - 70, 15, u32::MAX - 100));
        assert!(!no_input_since(u32::MAX - 70, 15, 12));
    }

    #[test]
    fn the_frame_is_transparent_before_show_but_the_selection_wait_starts_at_show() {
        with_frame(|hwnd, key| {
            let style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
            assert!(!handle_frame(hwnd, EVENT_SYSTEM_FOREGROUND, || false));
            assert!(!handle_frame(hwnd, EVENT_SYSTEM_FOREGROUND, || false));
            assert_eq!(alpha(hwnd), Some(0));
            assert!(WAITING.with_borrow(|w| w.is_empty()));
            // Explorer adds another style and resets the opacity before SHOW.
            unsafe {
                let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, current | WS_EX_NOACTIVATE.0 as isize);
                SetLayeredWindowAttributes(hwnd, windows::Win32::Foundation::COLORREF(0), 255, LWA_ALPHA).unwrap();
            }
            assert!(handle_frame(hwnd, EVENT_OBJECT_SHOW, || false));
            assert!(!handle_frame(hwnd, EVENT_OBJECT_SHOW, || false));
            assert_eq!(alpha(hwnd), Some(0));
            assert_eq!(WAITING.with_borrow(|w| w.len()), 1);
            give_back(key);
            assert_eq!(unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) }, style | WS_EX_NOACTIVATE.0 as isize);
            handle_frame(hwnd, EVENT_SYSTEM_FOREGROUND, || false);
            assert_eq!(alpha(hwnd), None, "returning to a known window leaves it alone");
        });
    }

    #[test]
    fn a_frame_that_never_shows_gets_its_style_back_and_stays_hidden() {
        with_frame(|hwnd, _| {
            for enabled in [false, true] {
                handle_frame(hwnd, EVENT_SYSTEM_FOREGROUND, || false);
                assert_eq!(alpha(hwnd), Some(0));
                release_unshown(enabled, Instant::now() + if enabled { GIVE_UP } else { Duration::ZERO });
                assert_eq!(alpha(hwnd), None);
                assert!(!unsafe { IsWindowVisible(hwnd) }.as_bool());
            }
            handle_frame(hwnd, EVENT_OBJECT_SHOW, || false);
            assert_eq!(alpha(hwnd), Some(0), "SHOW still works on its own");
            assert_eq!(WAITING.with_borrow(|w| w.len()), 1);
        });
    }

    #[test]
    fn a_request_to_leave_explorer_open_also_applies_between_activation_and_show() {
        with_frame(|hwnd, _| {
            handle_frame(hwnd, EVENT_SYSTEM_FOREGROUND, || true);
            assert_eq!(alpha(hwnd), None);
            handle_frame(hwnd, EVENT_SYSTEM_FOREGROUND, || false);
            assert_eq!(alpha(hwnd), Some(0));
            handle_frame(hwnd, EVENT_OBJECT_SHOW, || true);
            assert_eq!(alpha(hwnd), None);
            assert!(WAITING.with_borrow(|w| w.is_empty()));
        });
    }

    #[test]
    fn only_a_fully_transparent_frame_can_hand_the_keyboard_back() {
        with_frame(|hwnd, key| {
            assert!(!select_launch::transparent(key));
            assert!(handle_frame(hwnd, EVENT_OBJECT_SHOW, || false));
            assert!(select_launch::transparent(key));
            unsafe { SetLayeredWindowAttributes(hwnd, windows::Win32::Foundation::COLORREF(0), 1, LWA_ALPHA).unwrap() };
            assert!(!select_launch::transparent(key));
            give_back(key);
            assert!(!select_launch::transparent(key));
        });
    }

    #[test]
    fn extra_looks_only_check_new_windows_and_leave_home_on_its_normal_timer() {
        assert!(Look::Shown(1).due(1, Duration::ZERO));
        assert!(!Look::Shown(2).due(1, Duration::ZERO));
        assert!(Look::Retry.due(1, Duration::from_millis(RETRY_MS.into())));
        for age in [RETRY_FOR, SETTLE, GIVE_UP] {
            assert!(!Look::Shown(1).due(1, age));
            assert!(!Look::Retry.due(1, age));
            assert!(Look::Regular.due(1, age));
        }
    }

    #[test]
    fn only_a_selection_in_the_open_folder_can_skip_the_wait() {
        use crate::look::target::ExplorerPlace;
        let folder = |selected: Option<&str>| ExplorerPlace::Folder(Caught {
            folder: PathBuf::from(r"C:\Downloads"),
            selected: selected.map(PathBuf::from),
        });
        assert!(ready_to_take(&folder(Some(r"C:\Downloads\report.v2.txt")), Duration::from_millis(45)));
        for place in [folder(None), folder(Some(r"D:\other\report.v2.txt")), ExplorerPlace::NotReady, ExplorerPlace::Home, ExplorerPlace::Elsewhere] {
            assert!(!ready_to_take(&place, SETTLE - Duration::from_millis(1)));
            assert!(ready_to_take(&place, SETTLE));
        }
    }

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
    fn home_requires_consecutive_looks_before_takeover() {
        let mut hits = 0;
        for step in 1..HOME_CONFIRM_LOOKS {
            let (next, confirmed) = confirm_home(hits);
            assert_eq!(next, step);
            assert!(!confirmed);
            hits = next;
        }
        let (next, confirmed) = confirm_home(hits);
        assert_eq!(next, HOME_CONFIRM_LOOKS);
        assert!(confirmed);
    }
}
