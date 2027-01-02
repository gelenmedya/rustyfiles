//! Ask Windows' immersive shell to show its input panel without changing the foreground app.

use std::sync::Mutex;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_HANDLER, CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, IServiceProvider};
use windows::core::{GUID, HRESULT, IUnknown_Vtbl, Interface, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Emoji = 1,
    /// Voice typing (Win+H, issue 8314): the view between emoji and clipboard, as Explorer asks for it.
    Dictation = 2,
    Clipboard = 3,
}

impl View {
    pub const fn shortcut(self) -> &'static str {
        match self {
            Self::Emoji => "win+.",
            Self::Dictation => "win+h",
            Self::Clipboard => "win+v",
        }
    }
}

const IMMERSIVE_SHELL: GUID = GUID::from_u128(0xc2f03a33_21f5_47fa_b4bb_156362a2f239);

windows_core::imp::define_interface!(ITouchKeyboardExperienceManager, ITouchKeyboardExperienceManager_Vtbl, 0x9516d866_ca0f_40ca_8997_efa618b50f99);

#[repr(C)]
pub struct ITouchKeyboardExperienceManager_Vtbl {
    base__: IUnknown_Vtbl,
    unused: usize,
    on_shell_hotkey: unsafe extern "system" fn(*mut std::ffi::c_void, i32) -> HRESULT,
}

/// Local to this logon session. Creating a named object never waits for another
/// host to release it. Only the creator keeps a handle, even across a crash.
pub fn try_claim() -> Option<crate::single_instance::InstanceGuard> {
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::core::w;
    unsafe {
        let handle = CreateMutexW(None, false, w!("Local\\rustyfiles-input-panel")).ok()?;
        let exists = GetLastError() == ERROR_ALREADY_EXISTS;
        let guard = crate::single_instance::InstanceGuard::owned(handle);
        (!exists).then_some(guard)
    }
}

/// May wait on Windows. Call on a background thread, never in the keyboard hook or on the UI thread.
pub fn show(view: View) -> Result<()> {
    show_if(view, || true)
}

/// Resolving the shell service can outlast the foreground window or a second press.
pub fn show_if(view: View, still_wanted: impl FnOnce() -> bool) -> Result<()> {
    if super::mode::detect() != super::ShellMode::Shell {
        return Ok(());
    }
    show_after_capture(view, still_wanted)
}

/// Only for a press already consumed by our hook. Explorer cannot answer it now.
pub fn show_after_capture(view: View, still_wanted: impl FnOnce() -> bool) -> Result<()> {
    // A stalled shell request must not tie up more workers or queue up requests for a later foreground window.
    static REQUEST: Mutex<()> = Mutex::new(());
    let _request = REQUEST.try_lock().map_err(|_| windows::core::Error::from_hresult(HRESULT::from_win32(windows::Win32::Foundation::ERROR_BUSY.0)))?;

    // Issue 1097: Explorer's hotkey handling calls this immersive-shell service. ShellAppRuntime is already
    // started by the replacement shell, so ask its service to open the view for the app that still has focus.
    // SAFETY: this thread owns the COM initialization and drops its interfaces before uninitializing it.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = (|| {
            let shell: IServiceProvider = CoCreateInstance(&IMMERSIVE_SHELL, None, CLSCTX_LOCAL_SERVER)?;
            let manager: ITouchKeyboardExperienceManager = shell.QueryService(&ITouchKeyboardExperienceManager::IID)?;
            if still_wanted() {
                (manager.vtable().on_shell_hotkey)(manager.as_raw(), view as i32).ok()?;
            }
            Ok(())
        })();
        CoUninitialize();
        result
    }
}

/// Win+Space with no Explorer: asks the window in front to switch to the next keyboard layout, as Windows 10's own input
/// switcher (part of Explorer) does. False when no window is in front. Posted, not sent: a program that hangs holds nothing up.
///
/// Some programs keep the message and never switch (REAPER, issue 8190). When the layout is still the same a moment later, a standard
/// control of the same thread is asked: its window procedure is Windows' own, and the layout belongs to the whole thread.
pub fn next_keyboard_layout() -> bool {
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows::Win32::System::SystemInformation::GetTickCount64;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardLayout, GetKeyboardLayoutList};
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    static LAST: AtomicU64 = AtomicU64::new(0);
    unsafe {
        let front = GetForegroundWindow();
        if front.0.is_null() {
            return false;
        }
        let (target, thread) = foreground_target(front);
        let before = GetKeyboardLayout(thread).0 as isize;
        let now = GetTickCount64();
        let since_last = now.saturating_sub(LAST.swap(now, Ordering::Relaxed));
        if !ask_next_layout(target) {
            return false;
        }
        if may_look_again(before, GetKeyboardLayoutList(None), since_last) {
            let front = front.0 as isize;
            let target = target.0 as isize;
            let _ = std::thread::Builder::new().name("rf-layout".into()).spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(LAYOUT_LOOK_MS));
                let front = HWND(front as *mut _);
                let target = HWND(target as *mut _);
                if GetForegroundWindow() != front || LAST.load(Ordering::Relaxed) != now || GetKeyboardLayout(thread).0 as isize != before {
                    return;
                }
                if target != front && answers(front) {
                    ask_next_layout(front);
                    return;
                }
                if !answers(target) {
                    return;
                }
                if let Some(control) = standard_control_of(thread) {
                    ask_next_layout(control);
                }
            });
        }
        true
    }
}

/// The focused child window (and its thread) when Windows reports one for the foreground window, else the foreground window itself.
/// Matches how `rf_win::inputlang::of_foreground` finds the window that actually holds the keyboard layout.
unsafe fn foreground_target(front: HWND) -> (HWND, u32) {
    use windows::Win32::UI::WindowsAndMessaging::{GUITHREADINFO, GetGUIThreadInfo, GetWindowThreadProcessId};
    unsafe {
        let fg_tid = GetWindowThreadProcessId(front, None);
        if fg_tid == 0 {
            return (front, 0);
        }
        let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        let focus = if GetGUIThreadInfo(fg_tid, &mut info).is_ok() && !info.hwndFocus.0.is_null() { info.hwndFocus } else { front };
        let tid = match GetWindowThreadProcessId(focus, None) {
            0 => fg_tid,
            t => t,
        };
        (focus, tid)
    }
}

/// How long the window in front has to switch by itself.
const LAYOUT_LOOK_MS: u64 = 250;

/// Whether the layout is looked at again after the request. Not when the thread's layout is unknown (a console window), when there is
/// only one, or right after another press: `before` may then be from ahead of that one, and a layout switched twice looks unswitched.
fn may_look_again(before: isize, layouts: i32, since_last_ms: u64) -> bool {
    before != 0 && layouts > 1 && since_last_ms > 2 * LAYOUT_LOOK_MS
}

fn ask_next_layout(hwnd: HWND) -> bool {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_INPUTLANGCHANGEREQUEST};
    // INPUTLANGCHANGE_FORWARD with HKL_NEXT: "the next layout in the list", whichever one is active now
    const INPUTLANGCHANGE_FORWARD: usize = 0x0002;
    const HKL_NEXT: isize = 1;
    unsafe { PostMessageW(Some(hwnd), WM_INPUTLANGCHANGEREQUEST, WPARAM(INPUTLANGCHANGE_FORWARD), LPARAM(HKL_NEXT)).is_ok() }
}

/// The program takes messages: one that is only busy still has the first request waiting, and would switch twice.
fn answers(hwnd: HWND) -> bool {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_NULL};
    unsafe { SendMessageTimeoutW(hwnd, WM_NULL, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 100, None).0 != 0 }
}

/// Classes of Windows' own controls that hand the request on to `DefWindowProc`.
fn is_standard_control(class: &str) -> bool {
    ["Static", "Button", "Edit", "ComboBox", "ListBox", "ScrollBar"].iter().any(|c| c.eq_ignore_ascii_case(class))
}

/// A standard control among the windows of `thread`.
fn standard_control_of(thread: u32) -> Option<HWND> {
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::UI::WindowsAndMessaging::{EnumChildWindows, EnumThreadWindows, GetClassNameW, GetWindowThreadProcessId};
    use windows::core::BOOL;
    struct Look {
        thread: u32,
        found: Option<HWND>,
    }
    unsafe extern "system" fn child(hwnd: HWND, l: LPARAM) -> BOOL {
        unsafe {
            let look = &mut *(l.0 as *mut Look);
            let mut name = [0u16; 32];
            let n = GetClassNameW(hwnd, &mut name).max(0) as usize;
            // (a child may live on another thread, with a layout of its own)
            if is_standard_control(&String::from_utf16_lossy(&name[..n])) && GetWindowThreadProcessId(hwnd, None) == look.thread {
                look.found = Some(hwnd);
            }
            look.found.is_none().into()
        }
    }
    unsafe extern "system" fn top(hwnd: HWND, l: LPARAM) -> BOOL {
        unsafe {
            let _ = EnumChildWindows(Some(hwnd), Some(child), l);
            (*(l.0 as *const Look)).found.is_none().into()
        }
    }
    let mut look = Look { thread, found: None };
    unsafe {
        let _ = EnumThreadWindows(thread, Some(top), LPARAM(&mut look as *mut Look as isize));
    }
    look.found
}

windows_core::imp::define_interface!(ITipInvocation, ITipInvocation_Vtbl, 0x37c994e7_432b_4834_a2f7_dce1f13b834b);

#[repr(C)]
pub struct ITipInvocation_Vtbl {
    base__: IUnknown_Vtbl,
    toggle: unsafe extern "system" fn(*mut std::ffi::c_void, HWND) -> HRESULT,
}

/// `UIHostNoLaunch`: the touch keyboard's own object, which exists only while its program (`TabTip.exe`) runs.
const TOUCH_KEYBOARD: GUID = GUID::from_u128(0x4ce576fa_83dc_4f88_951c_9d0782b4e376);

/// The PC has a screen that answers to touch.
pub fn has_touch_screen() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_MAXIMUMTOUCHES};
    unsafe { GetSystemMetrics(SM_MAXIMUMTOUCHES) > 0 }
}

/// Opens Windows' touch keyboard, or closes it when it is open: what the button on Windows' own taskbar does (issue 2418).
/// Waits on Windows, up to some seconds when the keyboard's program has to be started. Call on a thread of its own.
pub fn toggle_touch_keyboard() -> Result<()> {
    // SAFETY: this thread owns the COM initialization and drops its interfaces before uninitializing it.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = toggle_or_start();
        CoUninitialize();
        result
    }
}

unsafe fn toggle_or_start() -> Result<()> {
    use std::time::Duration;
    use windows::Win32::Foundation::REGDB_E_CLASSNOTREG;
    use windows::Win32::UI::WindowsAndMessaging::GetDesktopWindow;
    let find = || unsafe { CoCreateInstance::<_, ITipInvocation>(&TOUCH_KEYBOARD, None, CLSCTX_INPROC_HANDLER | CLSCTX_LOCAL_SERVER) };
    let toggle = |tip: ITipInvocation| unsafe { (tip.vtable().toggle)(tip.as_raw(), GetDesktopWindow()).ok() };
    match find() {
        Ok(tip) => return toggle(tip),
        Err(e) if e.code() != REGDB_E_CLASSNOTREG => return Err(e),
        Err(_) => {}
    }
    // Windows starts the program with the first touch on a text box, so after a sign-in it may not run yet.
    unsafe { start_touch_keyboard()? };
    let mut tip = find();
    for _ in 0..30 {
        if tip.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
        tip = find();
    }
    // (some versions of Windows show the keyboard when its program starts: another toggle would close it again)
    std::thread::sleep(Duration::from_millis(400));
    if unsafe { touch_keyboard_open() } { Ok(()) } else { toggle(tip?) }
}

unsafe fn touch_keyboard_open() -> bool {
    use windows::Win32::UI::Shell::{FrameworkInputPane, IFrameworkInputPane};
    let place = unsafe { CoCreateInstance::<_, IFrameworkInputPane>(&FrameworkInputPane, None, CLSCTX_INPROC_SERVER).and_then(|p| p.Location()) };
    place.is_ok_and(|r| r.right > r.left && r.bottom > r.top)
}

/// Through the shell: the program asks for rights (`uiAccess`) a plain process start is refused.
unsafe fn start_touch_keyboard() -> Result<()> {
    use windows::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::PCWSTR;
    // (rustyfiles is 64-bit, as this folder is)
    let common = std::env::var_os("CommonProgramFiles").unwrap_or_else(|| r"C:\Program Files\Common Files".into());
    let file = crate::wide::wide(std::path::Path::new(&common).join(r"microsoft shared\ink\TabTip.exe").as_os_str());
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpFile: PCWSTR(file.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_layout_is_looked_at_again_only_when_that_says_something() {
        assert!(may_look_again(0x0409_0409, 2, 5_000));
        assert!(!may_look_again(0, 2, 5_000), "a console's layout is not known");
        assert!(!may_look_again(0x0409_0409, 1, 5_000));
        assert!(!may_look_again(0x0409_0409, 2, 300), "two quick presses");
    }

    #[test]
    fn a_control_of_windows_is_found_on_its_thread() {
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_CHILD, WS_POPUP};
        use windows::core::w;
        // (hidden windows on a thread of their own)
        std::thread::spawn(|| unsafe {
            let thread = GetCurrentThreadId();
            assert!(standard_control_of(thread).is_none());
            let parent = CreateWindowExW(WINDOW_EX_STYLE(0), w!("Static"), w!(""), WS_POPUP, 0, 0, 0, 0, None, None, None, None).unwrap();
            let control = CreateWindowExW(WINDOW_EX_STYLE(0), w!("Button"), w!(""), WS_CHILD, 0, 0, 0, 0, Some(parent), None, None, None).unwrap();
            assert_eq!(standard_control_of(thread), Some(control));
            let _ = DestroyWindow(parent);
        })
        .join()
        .unwrap();
    }
}
