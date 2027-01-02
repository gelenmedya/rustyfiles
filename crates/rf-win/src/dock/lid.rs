//! Ignore one lid close. Windows treats closing the lid as a request to sleep even when Keep awake is on.
//! The Dock's system window follows the switch even while the control centre is closed.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::PathBuf;

use parking_lot::Mutex;
use windows::Win32::Foundation::{HLOCAL, LocalFree, WIN32_ERROR};
use windows::Win32::System::Power::{
    GetPwrCapabilities, PowerGetActiveScheme, PowerReadACValueIndex, PowerReadDCValueIndex, PowerSetActiveScheme,
    PowerWriteACValueIndex, PowerWriteDCValueIndex, SYSTEM_POWER_CAPABILITIES,
};
use windows::Win32::System::SystemServices::{GUID_LIDCLOSE_ACTION, GUID_SYSTEM_BUTTON_SUBGROUP};
use windows::core::GUID;

pub(super) fn has_lid() -> bool {
    let mut caps = SYSTEM_POWER_CAPABILITIES::default();
    unsafe { GetPwrCapabilities(&mut caps) && caps.LidPresent }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Unavailable,
    Ready,
    Armed,
    Failed,
    RestoreFailed,
}

// Only the Dock's system thread touches the plan. A posted message by itself cannot change it.
#[derive(Default)]
struct Input {
    open: bool,
    pending: Option<bool>,
}

static INPUT: Mutex<Input> = Mutex::new(Input { open: false, pending: None });
static STATUS: std::sync::LazyLock<crate::sysstatus::Hub<Status>> = std::sync::LazyLock::new(crate::sysstatus::Hub::new);
static SESSION: Mutex<Option<Session>> = Mutex::new(None);

pub fn status() -> Status {
    STATUS.latest().unwrap_or_default()
}

pub fn subscribe(f: impl Fn(&Status) + Send + Sync + 'static) -> crate::sysstatus::Subscription {
    STATUS.subscribe(f)
}

impl Input {
    fn changed(&mut self, value: u32) {
        match value {
            0 => {
                self.open = false;
                if self.pending == Some(true) { self.pending = None; }
            }
            1 if !self.open => {
                self.open = true;
                self.pending = Some(false);
            }
            _ => {}
        }
    }

    fn request(&mut self, on: bool) {
        if !on || self.open {
            self.pending = Some(on);
        }
    }
}

pub fn set(on: bool) {
    // A click from an old frame must not replace the restore queued by a reopen.
    if on && !matches!(status(), Status::Ready | Status::Failed) { return; }
    let mut input = INPUT.lock();
    input.request(on);
    if !super::system::wake_lid() && input.pending == Some(true) {
        input.pending = None;
    }
}

pub(super) fn changed(value: Option<u32>) {
    if let Some(value @ (0 | 1)) = value {
        INPUT.lock().changed(value);
        super::system::wake_lid();
    }
}

pub(super) fn apply_pending() {
    let (pending, open) = {
        let mut input = INPUT.lock();
        (input.pending.take(), input.open)
    };
    let mut session = SESSION.lock();
    if pending == Some(true) && open && session.is_none() {
        if let Err(e) = arm(&mut session) {
            log::warn!("lid: couldn't change the lid action: {e}");
            finish(&mut session, Status::Failed);
            return;
        }
        STATUS.publish(Status::Armed);
    } else if pending == Some(false) {
        finish(&mut session, if open { Status::Ready } else { Status::Unavailable });
    } else if !open && session.is_none() {
        STATUS.publish(Status::Unavailable);
    }
}

pub(super) fn stop() {
    *INPUT.lock() = Input::default();
    if let Some(mut session) = SESSION.try_lock() {
        finish(&mut session, Status::Unavailable);
    }
}

struct Session {
    file: File,
    saved: Saved,
}

// Each plan has separate lid actions on mains and battery. Unplugging while closed can trigger sleep.
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Saved {
    scheme: u128,
    ac: u32,
    dc: u32,
}

fn active() -> io::Result<GUID> {
    let mut ptr = std::ptr::null_mut();
    unsafe {
        check(PowerGetActiveScheme(None, &mut ptr))?;
        let plan = *ptr.as_ref().ok_or_else(|| io::Error::other("no power plan"))?;
        let _ = LocalFree(Some(HLOCAL(ptr.cast())));
        Ok(plan)
    }
}

fn check(code: WIN32_ERROR) -> io::Result<()> {
    if code.0 == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(code.0 as i32)) }
}

impl Saved {
    fn read(plan: GUID) -> io::Result<Self> {
        let mut s = Self { scheme: plan.to_u128(), ac: 0, dc: 0 };
        unsafe {
            check(PowerReadACValueIndex(None, Some(&plan), Some(&GUID_SYSTEM_BUTTON_SUBGROUP), Some(&GUID_LIDCLOSE_ACTION), &mut s.ac))?;
            check(WIN32_ERROR(PowerReadDCValueIndex(None, Some(&plan), Some(&GUID_SYSTEM_BUTTON_SUBGROUP), Some(&GUID_LIDCLOSE_ACTION), &mut s.dc)))?;
        }
        Ok(s)
    }

    fn write(self, from: Self) -> io::Result<()> {
        let plan = GUID::from_u128(self.scheme);
        let (group, key) = (&GUID_SYSTEM_BUTTON_SUBGROUP, &GUID_LIDCLOSE_ACTION);
        // Even when one write fails, try the other and apply what did succeed.
        unsafe {
            let ac = if self.ac == from.ac { Ok(()) } else { check(PowerWriteACValueIndex(None, &plan, Some(group), Some(key), self.ac)) };
            let dc = if self.dc == from.dc { Ok(()) } else { check(WIN32_ERROR(PowerWriteDCValueIndex(None, &plan, Some(group), Some(key), self.dc))) };
            if active()? == plan {
                check(PowerSetActiveScheme(None, Some(&plan)))?;
            }
            ac.and(dc)?;
        }
        if Self::read(plan)? != self { return Err(io::Error::other("lid action changed")); }
        Ok(())
    }

    // Only undo our own changes. The user can change either value in Windows while the lid is closed.
    fn restore_over(self, now: Self) -> Self {
        Self {
            ac: if now.ac == 0 { self.ac } else { now.ac },
            dc: if now.dc == 0 { self.dc } else { now.dc },
            ..now
        }
    }
}

fn record(create: bool) -> io::Result<File> {
    // The change belongs to this PC even if the portable copy moves to a different one.
    let dir = std::env::var_os("RUSTYFILES_CONFIG_DIR").filter(|s| !s.is_empty()).map(PathBuf::from)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("rustyfiles")))
        .ok_or_else(|| io::Error::other("no local data folder"))?;
    if create { std::fs::create_dir_all(&dir)?; }
    // An exclusive handle keeps a second Dock from undoing a live session.
    OpenOptions::new().read(true).write(true).create(create).share_mode(0).open(dir.join("lid-once.json"))
}

fn arm(session: &mut Option<Session>) -> io::Result<()> {
    let mut file = record(true)?;
    if file.metadata()?.len() != 0 { return Err(io::Error::other("previous lid action not restored")); }
    let plan = active()?;
    let saved = Saved::read(plan)?;
    if saved.ac > 3 || saved.dc > 3 { return Err(io::Error::other("unknown lid action")); }
    // Write first. A crash between the two Windows calls must still leave both original values.
    let bytes = serde_json::to_vec(&saved)?;
    if let Err(e) = file.write_all(&bytes).and_then(|_| file.sync_all()) {
        file.set_len(0)?;
        return Err(e);
    }
    if active().ok() != Some(plan) || Saved::read(plan).ok() != Some(saved) {
        file.set_len(0)?;
        file.sync_all()?;
        return Err(io::Error::other("power plan changed"));
    }
    *session = Some(Session { file, saved });
    Saved { ac: 0, dc: 0, ..saved }.write(saved)?;
    if active()? != plan { return Err(io::Error::other("power plan changed")); }
    Ok(())
}

impl Session {
    fn restore(&self) -> io::Result<()> {
        let now = Saved::read(GUID::from_u128(self.saved.scheme))?;
        self.saved.restore_over(now).write(now)?;
        self.file.set_len(0)?;
        self.file.sync_all()
    }
}

fn finish(session: &mut Option<Session>, status: Status) {
    if let Some(s) = session && let Err(e) = s.restore() {
        log::warn!("lid: couldn't restore the lid action: {e}");
        STATUS.publish(Status::RestoreFailed);
        return;
    }
    *session = None;
    STATUS.publish(status);
}

/// A crash can leave the power plan changed. Restore it before accepting a new request.
pub(super) fn recover() {
    let Ok(file) = record(false) else { return };
    if file.metadata().is_ok_and(|m| m.len() == 0) { return; }
    let mut session = SESSION.lock();
    let Ok(saved) = serde_json::from_reader::<_, Saved>((&file).take(512)) else {
        log::warn!("lid: unreadable lid-once.json");
        return;
    };
    if saved.ac > 3 || saved.dc > 3 { return; }
    *session = Some(Session { file, saved });
    finish(&mut session, Status::Unavailable);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lid_must_report_open_before_it_can_be_armed() {
        let mut input = Input::default();
        input.request(true);
        assert_eq!(input.pending, None);
        input.changed(0);
        input.request(true);
        assert_eq!(input.pending, None);
        input.changed(1);
        input.request(true);
        assert_eq!(input.pending.take(), Some(true));
        input.request(false);
        assert_eq!(input.pending.take(), Some(false));
    }

    #[test]
    fn only_reopening_the_lid_cancels_the_request() {
        let mut input = Input::default();
        input.changed(1);
        input.request(true);
        input.changed(1);
        assert_eq!(input.pending.take(), Some(true));
        for value in [1, 0, 0, 2] {
            input.changed(value);
            assert_eq!(input.pending, None);
        }
        input.changed(1);
        assert_eq!(input.pending.take(), Some(false));
        input.changed(1);
        assert_eq!(input.pending, None);
    }

    #[test]
    fn a_late_click_cannot_arm_the_next_lid_close() {
        let mut input = Input::default();
        input.changed(1);
        input.request(true);
        input.changed(0);
        assert_eq!(input.pending, None);
        input.changed(1);
        assert_eq!(input.pending, Some(false));
    }

    #[test]
    fn restore_keeps_manual_changes_to_either_power_source() {
        let saved = Saved { scheme: u128::MAX, ac: 1, dc: 2 };
        let bytes = serde_json::to_vec(&saved).unwrap();
        let read: Saved = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(read.scheme, saved.scheme);
        for (ac, dc, expected) in [(0, 0, (1, 2)), (2, 0, (2, 2)), (0, 3, (1, 3)), (3, 1, (3, 1))] {
            let result = read.restore_over(Saved { ac, dc, ..read });
            assert_eq!((result.ac, result.dc), expected);
        }
    }
}
