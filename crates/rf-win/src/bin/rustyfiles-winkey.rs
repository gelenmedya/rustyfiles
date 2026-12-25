//! Optional, manually elevated Windows-key companion for a single running Dock (4972).
//! No settings, commands, file operations or app launches run at the higher privilege.
#![windows_subsystem = "windows"]

use rf_win::dock::start_handoff::tap_event;
use rf_win::switcher::hook::{KeyFeed, LLKHF_ALTDOWN, LowLevelHook, RawKey};
use rf_win::winkey::{MaskSender, SendInputMask, WinMachine, machine::WinOutcome};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Foundation::{HANDLE, WAIT_TIMEOUT};
use windows::Win32::System::Threading::{EVENT_MODIFY_STATE, OpenEventW, OpenProcess, PROCESS_SYNCHRONIZE, SetEvent, WaitForSingleObject};
use windows::core::PCWSTR;

fn event(pid: u32, game: isize) -> Option<OwnedHandle> {
    let name = tap_event(pid, game);
    let h = unsafe { OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(name.as_ptr())) }.ok()?;
    Some(unsafe { OwnedHandle::from_raw_handle(h.0) })
}

fn tap(machine: &mut WinMachine, k: &RawKey) -> bool {
    if k.late {
        machine.observe_unseen(k.vk, k.down, k.injected());
        return false;
    }
    let modified = k.mods.ctrl() || k.mods.shift() || k.flags & LLKHF_ALTDOWN != 0;
    matches!(machine.feed(k.vk, k.down, k.injected(), modified), WinOutcome::Tap)
}

fn main() {
    let Some(pid) = std::env::args().nth(1).and_then(|s| s.parse::<u32>().ok()) else { return };
    if !unsafe { windows::Win32::UI::Shell::IsUserAnAdmin() }.as_bool() { return; }
    let Ok(process) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }) else { return };
    let process = unsafe { OwnedHandle::from_raw_handle(process.0) };
    let Ok(me) = std::env::current_exe() else { return };
    if rf_win::tasklist::process_exe_path(pid).as_ref() != Some(&me.with_file_name("rustyfiles.exe")) { return; }
    let Some(_unique) = rf_win::single_instance::announce(&format!("rustyfiles-winkey-{pid}")) else { return };
    let mut hook = LowLevelHook::new();
    static PENDING: AtomicBool = AtomicBool::new(false);
    let mut active = 0;
    while unsafe { WaitForSingleObject(HANDLE(process.as_raw_handle()), 50) } == WAIT_TIMEOUT {
        let game = rf_win::window::foreground();
        let signal = (game != 0).then(|| event(pid, game)).flatten();
        if active != 0 && (game != active || signal.is_none() || !hook.running()) {
            hook.stop();
            PENDING.store(false, Ordering::Release);
            active = 0;
        }
        let Some(signal) = signal else { continue };
        if active != 0 {
            // Release the handle on every pass so the Dock can withdraw permission.
            if PENDING.swap(false, Ordering::AcqRel) {
                let _ = unsafe { SetEvent(HANDLE(signal.as_raw_handle())) };
            }
            continue;
        }
        let mut machine = WinMachine::new();
        if hook.start_raw(Box::new(move |k| {
            if tap(&mut machine, k) && rf_win::window::foreground() == game && SendInputMask.send() {
                PENDING.store(true, Ordering::Release);
            }
            // Both edges of every physical key pass. Only a clean Win tap gets the mask.
            false
        })).is_err() { break; }
        active = game;
    }
    hook.stop();
}

#[cfg(test)]
mod tests {
    use super::*;
    use rf_win::switcher::hook::{Mods, LLKHF_INJECTED};
    use rf_win::winkey::machine::{VK_LWIN, VK_RWIN};

    #[test]
    fn only_physical_unmodified_taps_signal_the_dock() {
        let mut m = WinMachine::new();
        let key = |vk, down| RawKey { vk, down, scan: 0, mods: Mods::default(), flags: 0, late: false };
        for win in [VK_LWIN, VK_RWIN] {
            assert!(!tap(&mut m, &key(win, true)));
            assert!(tap(&mut m, &key(win, false)));
            for k in [key(win, true), key(0x45, true), key(0x45, false), key(win, false)] {
                assert!(!tap(&mut m, &k));
            }
            for down in [true, false] {
                assert!(!tap(&mut m, &RawKey { flags: LLKHF_INJECTED, ..key(win, down) }));
            }
        }
    }
}
