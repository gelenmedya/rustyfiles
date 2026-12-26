//! Optional, Dock-managed Windows-key companion for a single running Dock (4972).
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

fn trace(pid: u32, stage: &str) {
    let name = rf_win::dock::start_handoff::trace_name(pid, stage);
    if let Ok(h) = unsafe { OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(name.as_ptr())) } {
        let handle = unsafe { OwnedHandle::from_raw_handle(h.0) };
        let _ = unsafe { SetEvent(HANDLE(handle.as_raw_handle())) };
    }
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
    use std::sync::atomic::AtomicU32;
    use rf_win::dock::start_handoff::{edge, EDGES};
    static MARKS: AtomicU32 = AtomicU32::new(0);
    trace(pid, "ready");
    let mut active = 0;
    while unsafe { WaitForSingleObject(HANDLE(process.as_raw_handle()), 50) } == WAIT_TIMEOUT && rf_win::dock::start_handoff::requested(pid) {
        // Drain on the worker even if native Start already took focus.
        let bits = MARKS.swap(0, Ordering::AcqRel);
        for (bit, stage) in EDGES.into_iter().chain(["clean-tap", "mask-ok", "mask-failed"]).enumerate() {
            if bits & (1 << bit) != 0 { trace(pid, stage); }
        }
        let game = rf_win::window::foreground();
        let signal = (game != 0).then(|| event(pid, game)).flatten();
        if active != 0 && (game != active || signal.is_none() || !hook.running()) {
            hook.stop();
            trace(pid, "hook-off");
            PENDING.store(false, Ordering::Release);
            active = 0;
        }
        let Some(signal) = signal else { continue };
        if active != 0 {
            // Release the handle on every pass so the Dock can withdraw permission.
            if PENDING.swap(false, Ordering::AcqRel) {
                if unsafe { SetEvent(HANDLE(signal.as_raw_handle())) }.is_ok() { trace(pid, "signal-sent"); }
            }
            continue;
        }
        let mut machine = WinMachine::new();
        if hook.start_raw(Box::new(move |k| {
            let bit = edge(k);
            if bit != 0 { MARKS.fetch_or(bit, Ordering::Relaxed); }
            if tap(&mut machine, k) && rf_win::window::foreground() == game {
                let sent = SendInputMask.send();
                MARKS.fetch_or(16 | if sent { 32 } else { 64 }, Ordering::Relaxed);
                if sent { PENDING.store(true, Ordering::Release); }
            }
            // Both edges of every physical key pass. Only a clean Win tap gets the mask.
            false
        })).is_err() { trace(pid, "hook-error"); break; }
        trace(pid, "hook-on");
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
    fn trace_distinguishes_injection_and_ignores_other_keys() {
        use rf_win::dock::start_handoff::edge;
        let key = |vk, down, flags| RawKey { vk, down, flags, scan: 0, mods: Mods::default(), late: false };
        for win in [VK_LWIN, VK_RWIN] {
            assert_eq!(edge(&key(win, true, 0)), 1);
            assert_eq!(edge(&key(win, false, 0)), 2);
            assert_eq!(edge(&key(win, true, LLKHF_INJECTED)), 4);
            assert_eq!(edge(&key(win, false, LLKHF_INJECTED)), 8);
        }
        assert_eq!(edge(&key(0x45, true, 0)), 0);
        assert_eq!(edge(&key(0x45, false, LLKHF_INJECTED)), 0);
    }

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
