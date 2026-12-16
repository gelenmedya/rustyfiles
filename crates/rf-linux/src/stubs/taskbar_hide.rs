//! Linux stub for hiding Explorer's taskbar while the dock runs.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::dock::layout::DockEdge;

/// The guard program's file name, next to the host's.
pub const GUARD_FILE: &str = "rustyfiles-shellguard.exe";

/// Everything the host decides about hiding.
#[derive(Clone, Debug)]
pub struct Config {
    /// The folder with `shell-state.json` (the guard is given the same one).
    pub state_dir: PathBuf,
    /// `rustyfiles-shellguard.exe`.
    pub guard_exe: PathBuf,
    /// The thickness of the dock's band in device px.
    pub band_px: Option<i32>,
    /// Whether the dock has already said what its band is.
    pub band_known: bool,
}

/// Where the guard is expected: next to the running program.
pub fn guard_next_to_exe() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(GUARD_FILE)))
        .unwrap_or_else(|| PathBuf::from(GUARD_FILE))
}

/// A fault that keeps a WANTED hide from being in force.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// `rustyfiles-shellguard.exe` was not found next to the program.
    GuardMissing,
    /// The guard was started and did not confirm in time.
    GuardNotConfirmed,
    /// The guard confirmed and then ended.
    GuardLost,
    /// The state file could not be written.
    RecordNotSaved,
}

/// The running feature. Dropping it stops it (the taskbar is shown again).
pub struct TaskbarHider {
    _private: (),
}

impl TaskbarHider {
    /// Starts the thread and its window. Nothing is hidden until [`TaskbarHider::set_wanted`]`(true)`.
    pub fn start(cfg: Config) -> Result<TaskbarHider, String> {
        Self::start_on(cfg, DockEdge::Bottom)
    }

    pub fn start_on(_cfg: Config, _edge: DockEdge) -> Result<TaskbarHider, String> {
        Ok(TaskbarHider { _private: () })
    }

    /// The setting. `true` starts the guard and hides; `false` shows the taskbar again.
    pub fn set_wanted(&self, _on: bool) {}

    /// The dock's band changed.
    pub fn set_band(&self, _band_px: Option<i32>) {}

    pub fn set_band_on(&self, _band_px: Option<i32>, _edge: DockEdge) {}

    /// The docks on the monitors that are not the primary one changed their bands.
    pub fn set_other_bands(&self, _bands: Vec<(String, i32)>) {}

    /// Whether the hide is confirmed and in force.
    pub fn in_force(&self) -> bool {
        false
    }

    /// The fault that keeps the wanted hide from being in force, if any.
    pub fn fault(&self) -> Option<Fault> {
        None
    }

    /// Shows the taskbar again, ends the thread and waits for it for at most `wait`.
    pub fn stop(self, _wait: Duration) {}

    /// Ends the thread without touching the taskbar.
    pub fn finish(self, _wait: Duration) {}
}

/// Is a record of hidden windows in the state file of this folder?
pub fn stale_record_present(_state_dir: &Path) -> bool {
    false
}
