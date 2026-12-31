//! Explorer stopped between choosing rustyfiles as the next shell and signing out.
//! The guard at sign-in starts ShellAppRuntime before the desktop (issue 771). In the
//! current session Explorer still does that work. Without it even Windows Settings can hang.

use std::path::Path;
use std::time::Duration;

use windows::Win32::System::Shutdown::{EWX_LOGOFF, ExitWindowsEx, SHTDN_REASON_FLAG_PLANNED};
use windows::Win32::UI::WindowsAndMessaging::GetShellWindow;

use super::procs::wait_for_explorer_exit;
use super::session::{Names, RealSession};
use super::ui;
use crate::machine::EXPLORER_WAIT_MS;
use crate::sys::Session;
use crate::winro;

fn pending(value: Option<&str>, guard: &Path) -> bool {
    let Some(value) = value else { return false };
    let v = value.trim();
    let path = v.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(v);
    guard.as_os_str().eq_ignore_ascii_case(std::ffi::OsStr::new(path))
}

// A sign-out, a change of mind or another shell taking over while the question is open cancels the request.
fn approved(mut still_needed: impl FnMut() -> bool, ask: impl FnOnce() -> bool) -> bool {
    still_needed() && ask() && still_needed()
}

/// Only the linked beside-guard runs this thread. It exits with the guard, even with a question open.
pub fn watch_explorer() {
    let Ok(guard) = std::env::current_exe() else { return };
    let mut session = RealSession::new(Names::real());
    while wait_for_explorer_exit() {
        // Give Windows time to restart Explorer. If it does, wait on the new owner instead.
        std::thread::sleep(Duration::from_millis(EXPLORER_WAIT_MS));
        let needed = || {
            pending(winro::read_shell_value().ok().flatten().as_deref(), &guard)
                && !session.session_ending()
                // SAFETY: a plain query. Any desktop owner rules out a sign-out request.
                && unsafe { GetShellWindow().0.is_null() }
        };
        if approved(needed, ui::ask_sign_out) {
            // Starting Explorer again can leave Settings stuck. Let the next sign-in start the shell in order.
            // SAFETY: only after Yes. As in the Dock, request a normal sign-out and let programs object.
            if unsafe { ExitWindowsEx(EWX_LOGOFF, SHTDN_REASON_FLAG_PLANNED) }.is_err() {
                ui::sign_out_failed();
            }
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_copy_chosen_for_the_next_sign_in_offers_recovery() {
        let guard = Path::new(r"C:\My App\rustyfiles-shellguard.exe");
        assert!(pending(Some(r#""c:\my app\rustyfiles-shellguard.exe""#), guard));
        assert!(pending(guard.to_str(), guard));
        assert!(!pending(None, guard));
        assert!(!pending(Some("explorer.exe"), guard));
        assert!(!pending(Some(r"C:\Other\rustyfiles-shellguard.exe"), guard));
        assert!(!pending(Some(r#""C:\My App\rustyfiles-shellguard.exe" --panic"#), guard));
    }

    #[test]
    fn no_question_when_windows_has_already_restored_explorer() {
        assert!(!approved(|| false, || panic!("Explorer is back")));
    }

    #[test]
    fn signing_out_needs_yes_and_a_desktop_that_still_needs_help() {
        assert!(!approved(|| true, || false));
        let mut missing = [true, false].into_iter();
        assert!(!approved(|| missing.next().unwrap(), || true));
        assert!(approved(|| true, || true));
    }
}
