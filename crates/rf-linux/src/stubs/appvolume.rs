//! Per-app sound levels (stubbed on Linux).

use std::path::{Path, PathBuf};

/// One notch of the wheel, in hundredths of the full level.
pub const STEP: i32 = 5;
/// How far up the parents a sound's owner is looked for.
const DEPTH: usize = 24;

/// An app's level: 0.0 to 1.0, and whether it is muted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Level {
    pub volume: f32,
    pub muted: bool,
}

impl Level {
    /// The level as the number the volume mixer shows (0 to 100).
    pub fn percent(&self) -> i32 {
        (self.volume.clamp(0.0, 1.0) * 100.0).round() as i32
    }
}

/// The level after `notches` of the wheel (up is positive): to the next multiple of [`STEP`] in that direction, then a step for each
/// further notch, never below 0 or above 100. Turning up takes the mute off; turning down leaves it.
pub fn stepped(now: Level, notches: i32) -> Level {
    if notches == 0 {
        return now;
    }
    let cur = now.percent();
    let grid = if notches > 0 { cur.div_euclid(STEP) } else { (cur + STEP - 1).div_euclid(STEP) };
    let next = ((grid + notches) * STEP).clamp(0, 100);
    Level { volume: next as f32 / 100.0, muted: now.muted && notches < 0 }
}

/// One level for an app with several sessions: the loudest of them, and muted only when all are.
pub fn combined(levels: &[Level]) -> Option<Level> {
    let first = *levels.first()?;
    Some(levels.iter().skip(1).fold(first, |a, l| Level { volume: a.volume.max(l.volume), muted: a.muted && l.muted }))
}

/// The whole notches in what the wheel has turned so far.
pub fn take_notches(rest: &mut f32, turned: f32) -> i32 {
    if !turned.is_finite() {
        return 0;
    }
    *rest += turned;
    let whole = rest.trunc();
    *rest -= whole;
    whole.clamp(-20.0, 20.0) as i32
}

/// The notches in a wheel event the toolkit reports in lines.
pub fn notches_of_lines(lines: f32, lines_per_notch: u32) -> f32 {
    let per = if (1..=100).contains(&lines_per_notch) { lines_per_notch } else { 3 };
    lines / per as f32
}

/// The process a sound belongs to for the dock.
pub fn owner_of(pid: u32, parent_of: &dyn Fn(u32) -> Option<u32>, created: &dyn Fn(u32) -> u64, has_window: &dyn Fn(u32) -> bool, stop: &[u32]) -> Option<u32> {
    let mut at = pid;
    for _ in 0..DEPTH {
        if at <= 4 || stop.contains(&at) {
            return None;
        }
        if has_window(at) {
            return Some(at);
        }
        let parent = parent_of(at)?;
        if parent == at {
            return None;
        }
        let (mine, theirs) = (created(at), created(parent));
        if mine != 0 && theirs != 0 && theirs > mine {
            return None;
        }
        at = parent;
    }
    None
}

/// The system's "lines per notch" of the wheel.
pub fn wheel_lines() -> u32 {
    3
}

/// Every program's sound session, for a probe.
pub fn probe(_all_windows: &[isize]) -> Vec<(u32, Option<u32>, Option<Level>)> {
    Vec::new()
}

/// How many sessions the app has now and their level.
pub fn read(_app_windows: &[isize], _all_windows: &[isize]) -> (usize, Option<Level>) {
    (0, None)
}

/// Turns the app's level by `notches` of the wheel.
pub fn nudge(_app_windows: &[isize], _all_windows: &[isize], _notches: i32) -> Option<Level> {
    None
}

/// One program in the mixer, on the device of its section.
#[derive(Clone, Debug, PartialEq)]
pub struct MixerApp {
    pub name: String,
    pub exe: Option<PathBuf>,
    pub package: Option<String>,
    pub system: bool,
    pub level: Level,
}

/// One output device in the mixer: its section's head and master level, and the programs that play on it.
#[derive(Clone, Debug, PartialEq)]
pub struct MixerDevice {
    pub id: String,
    pub name: String,
    pub default: bool,
    pub level: Level,
    pub apps: Vec<MixerApp>,
}

/// A program's name in the mixer, from the file of the process that plays.
pub fn mixer_name(exe: Option<&Path>, pid: u32) -> String {
    exe.and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().into_owned()).filter(|s| !s.trim().is_empty()).unwrap_or_else(|| format!("#{pid}"))
}

/// The mixer's rows from the sessions as they were read, each with the id of the device it plays on.
pub fn mixer_rows(sessions: Vec<(String, MixerApp)>) -> Vec<(String, MixerApp)> {
    let mut rows: Vec<(String, MixerApp, Vec<Level>)> = Vec::new();
    for (device, app) in sessions {
        match rows.iter_mut().find(|(d, a, _)| *d == device && a.name == app.name && a.system == app.system) {
            Some((_, have, levels)) => {
                levels.push(app.level);
                if have.exe.is_none() {
                    have.exe = app.exe;
                }
                if have.package.is_none() {
                    have.package = app.package;
                }
            }
            None => {
                let level = app.level;
                rows.push((device, app, vec![level]));
            }
        }
    }
    let mut out: Vec<(String, MixerApp)> = rows
        .into_iter()
        .filter_map(|(device, mut app, levels)| {
            app.level = combined(&levels)?;
            Some((device, app))
        })
        .collect();
    out.sort_by_key(|(_, a)| (!a.system, a.name.to_lowercase()));
    out
}

/// The mixer's sections: the default device and every other device a program plays on.
pub fn mixer_devices(mut devices: Vec<MixerDevice>, rows: Vec<(String, MixerApp)>) -> Vec<MixerDevice> {
    for (device, app) in rows {
        if let Some(d) = devices.iter_mut().find(|d| d.id == device) {
            d.apps.push(app);
        }
    }
    devices.retain(|d| d.default || d.apps.iter().any(|a| !a.system));
    devices.sort_by_key(|d| (!d.default, d.name.to_lowercase()));
    devices
}

/// Every output device that is in use, with the programs that play on it now.
pub fn mixer() -> Vec<MixerDevice> {
    Vec::new()
}

/// The user dragged a program's slider in the mixer.
pub fn set_mixer_level(_device: &str, _name: &str, _volume: f32) {}

/// The user dragged a device's own slider in the mixer.
pub fn set_device_level(_device: &str, _volume: f32) {}
