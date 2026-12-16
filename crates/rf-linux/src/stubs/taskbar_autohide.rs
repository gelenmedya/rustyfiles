//! Linux stub for Explorer's taskbar auto-hide.

use std::path::Path;

/// The note of the user's own value, in the settings folder.
pub const NOTE_FILE: &str = "taskbar-autohide-before";

/// Whether Explorer's auto-hide is on now (`None` without Explorer's taskbar or if Explorer did not answer in time).
pub fn get() -> Option<bool> {
    None
}

/// Turns Explorer's auto-hide on or off.
pub fn set(_on: bool) -> bool {
    false
}

/// What the note says the user's own value was (`None`: no note).
pub fn noted(_dir: &Path) -> Option<bool> {
    None
}

/// The hide is wanted: note the user's value and turn auto-hide on.
pub fn engage(_dir: &Path) {}

/// The hide is no longer wanted: put the noted value back and remove the note.
pub fn release(_dir: &Path) {}
