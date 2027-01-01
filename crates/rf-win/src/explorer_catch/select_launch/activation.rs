//! A /select launcher and its folder can belong to different Explorer processes.
//! An activation callback on just the new folder thread can decline activation before SHOW.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{FreeLibrary, HANDLE, HMODULE, HWND};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GetAncestor, GetPropW, GetShellWindow, GetWindowThreadProcessId, HHOOK, HOOKPROC, IsWindowVisible,
    RemovePropW, SetPropW, SetWindowsHookExW, UnhookWindowsHookEx, WH_CBT,
};
use windows::core::{PCWSTR, s, w};

use super::{ON, Ordering, new_explorer, our_folder, owner, quiet_now};

struct Guard {
    frame: HWND,
    folder: HWND,
    library: HMODULE,
    hook: Option<HHOOK>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        unsafe {
            if GetPropW(self.folder, w!("rustyfiles.SelectFrame")).0 == self.frame.0 {
                let _ = RemovePropW(self.folder, w!("rustyfiles.SelectFrame"));
            }
            if GetPropW(self.frame, w!("rustyfiles.SelectFolder")).0 == self.folder.0 {
                let _ = RemovePropW(self.frame, w!("rustyfiles.SelectFolder"));
                let _ = RemovePropW(self.frame, w!("rustyfiles.SelectSince"));
                let _ = RemovePropW(self.frame, w!("rustyfiles.SelectFront"));
                let _ = RemovePropW(self.frame, w!("rustyfiles.SelectReturn"));
            }
            if let Some(hook) = self.hook.take() {
                let _ = UnhookWindowsHookEx(hook);
            }
            let _ = FreeLibrary(self.library);
        }
    }
}

fn new_frame(frame: HWND, thread: u32, pid: u32) -> bool {
    thread != 0 && pid != 0 && unsafe { GetWindowThreadProcessId(frame, None) } == thread && owner(frame) == pid
        && unsafe { GetAncestor(frame, GA_ROOT) } == frame && !unsafe { IsWindowVisible(frame) }.as_bool()
        && crate::look::target::class_of(frame) == "CabinetWClass"
}

fn install(frame: HWND, folder: HWND, thread: u32, pid: u32) -> Option<Guard> {
    // Only the DLL shipped beside this exe. Older and single-file builds keep the SHOW fallback.
    let path = std::env::current_exe().ok()?.with_file_name(crate::dialog_reg::DLL_NAME);
    let path = crate::wide::wide(path);
    unsafe {
        if !GetPropW(frame, w!("rustyfiles.SelectFolder")).is_invalid() {
            return None;
        }
        let library = LoadLibraryExW(PCWSTR(path.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        let mut guard = Guard { frame, folder, library, hook: None };
        let proc = GetProcAddress(library, s!("RustyFilesSelectActivation"))?;
        // SAFETY: the export in rf-dialog has the HOOKPROC signature. Guard keeps the module
        // loaded until unhook. A zero thread id would install a desktop hook and is rejected.
        let callback: HOOKPROC = Some(std::mem::transmute(proc));
        if !new_frame(frame, thread, pid) || !crate::window::is_foreground(folder.0 as isize) || !ON.load(Ordering::Relaxed) {
            return None;
        }
        SetPropW(frame, w!("rustyfiles.SelectFolder"), Some(HANDLE(folder.0))).ok()?;
        SetPropW(frame, w!("rustyfiles.SelectSince"), Some(HANDLE(GetTickCount() as *mut _))).ok()?;
        SetPropW(frame, w!("rustyfiles.SelectFront"), Some(HANDLE(folder.0))).ok()?;
        SetPropW(folder, w!("rustyfiles.SelectFrame"), Some(HANDLE(frame.0))).ok()?;
        guard.hook = Some(SetWindowsHookExW(WH_CBT, callback, Some(library.into()), thread).ok()?);
        Some(guard)
    }
}

fn watch(rx: Receiver<()>, frame: HWND, thread: u32, pid: u32) {
    let start = Instant::now();
    // The new file manager may still be painting its first frame.
    let cancelled = || !ON.load(Ordering::Relaxed) || !matches!(rx.recv_timeout(Duration::from_millis(8)), Err(RecvTimeoutError::Timeout));
    while start.elapsed() < Duration::from_millis(300) && ON.load(Ordering::Relaxed) {
        let ours = crate::window::foreground();
        if !our_folder(ours) {
            if cancelled() {
                return;
            }
            continue;
        }
        if quiet_now() {
            return;
        }
        let Some(_guard) = install(frame, HWND(ours as *mut _), thread, pid) else { return };
        log::debug!("explorer catch: keeping the keyboard in the selected folder");
        let mut previous = ours;
        while start.elapsed() < Duration::from_secs(2) && !cancelled() {
            if owner(frame) != pid || !crate::window::is_file_manager(ours) {
                break;
            }
            // If the user switches away, only the transparent frame must stay in the background.
            let front = crate::window::foreground();
            if front != 0 && front != previous && front != frame.0 as isize {
                if unsafe { SetPropW(frame, w!("rustyfiles.SelectFront"), Some(HANDLE(front as *mut _))) }.is_err() {
                    break;
                }
                previous = front;
            }
        }
        return;
    }
}

pub(super) fn start(key: isize, thread: u32, launched: u64) -> Option<Sender<()>> {
    let frame = HWND(key as *mut _);
    let pid = owner(frame);
    if !new_frame(frame, thread, pid) || pid == owner(unsafe { GetShellWindow() }) || new_explorer(pid)? < launched || quiet_now() {
        return None;
    }
    let (tx, rx) = channel();
    std::thread::Builder::new().name("select-activation".into()).spawn(move || watch(rx, HWND(key as *mut _), thread, pid)).ok()?;
    // If the activation is declined there is no foreground event to put the veil in place.
    super::super::veil_before_show(frame);
    Some(tx)
}
