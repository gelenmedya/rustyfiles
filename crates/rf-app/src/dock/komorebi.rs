//! Komorebi workspaces strip for the Dock's left island (opt-in via `Settings::dock_komorebi_workspaces`, off by default).
//!
//! Reads the live state from `komorebic.exe state` on a background executor (never on the UI thread) and lets a click switch
//! workspaces with `komorebic.exe focus-workspace <index>`. When Komorebi is not running, nothing is shown and polling backs off.

use serde_json::Value;

/// One workspace pill shown on the Dock's left island.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspacePill {
    pub index: usize,
    pub name: String,
    pub focused: bool,
    pub has_windows: bool,
}

/// Logical dock units for the workspace pills strip.
pub const PILL_H: f32 = 24.0;
pub const PILL_GAP: f32 = 3.0;
pub const START_GAP: f32 = 8.0;

/// Width of one workspace pill in logical dock units.
pub fn pill_width(name: &str) -> f32 {
    let chars = name.chars().count() as f32;
    (chars * 7.5 + 14.0).max(24.0)
}

/// Extra width (logical dock units) that `pills` add to the left island.
pub fn strip_extra(pills: &[WorkspacePill]) -> f32 {
    if pills.is_empty() {
        return 0.0;
    }
    let sum: f32 = pills.iter().map(|p| pill_width(&p.name)).sum();
    START_GAP + sum + (pills.len().saturating_sub(1) as f32) * PILL_GAP
}

/// Normalizes a Windows monitor device name (`\\.\DISPLAY1` -> `DISPLAY1`) for matching against Komorebi's `monitor.name`.
fn normalize_monitor(name: &str) -> &str {
    name.trim().strip_prefix(r"\\.\").unwrap_or(name.trim())
}

/// Parses `komorebic state` JSON and extracts the workspace pills for `monitor_name` (or the focused monitor if `None`).
pub fn parse_state(json: &str, monitor_name: Option<&str>) -> Vec<WorkspacePill> {
    let Ok(root) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    let Some(monitors) = root.get("monitors").and_then(|m| m.get("elements")).and_then(Value::as_array) else {
        return Vec::new();
    };
    if monitors.is_empty() {
        return Vec::new();
    }

    let focused_mon = root.get("monitors").and_then(|m| m.get("focused")).and_then(Value::as_u64).unwrap_or(0) as usize;
    let monitor = monitor_name
        .map(normalize_monitor)
        .filter(|n| !n.is_empty())
        .and_then(|wanted| {
            monitors.iter().find(|m| {
                m.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|n| normalize_monitor(n).eq_ignore_ascii_case(wanted))
            })
        })
        .or_else(|| monitors.get(focused_mon))
        .or_else(|| monitors.first());

    let Some(monitor) = monitor else {
        return Vec::new();
    };
    let focused_ws = monitor
        .get("workspaces")
        .and_then(|w| w.get("focused"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let Some(workspaces) = monitor
        .get("workspaces")
        .and_then(|w| w.get("elements"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };

    workspaces
        .iter()
        .enumerate()
        .map(|(index, ws)| {
            let name = ws
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| (index + 1).to_string());
            let has_tiled = ws
                .get("containers")
                .and_then(|c| c.get("elements"))
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty());
            let has_floating = ws
                .get("floating_windows")
                .and_then(|f| f.get("elements"))
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty());
            WorkspacePill {
                index,
                name,
                focused: index == focused_ws,
                has_windows: has_tiled || has_floating,
            }
        })
        .collect()
}

fn komorebic_program() -> &'static str {
    #[cfg(windows)]
    {
        const DEFAULT_PATH: &str = r"C:\Program Files\komorebi\bin\komorebic.exe";
        if std::path::Path::new(DEFAULT_PATH).is_file() {
            return DEFAULT_PATH;
        }
        "komorebic.exe"
    }
    #[cfg(not(windows))]
    {
        "komorebic"
    }
}

/// Runs `komorebic state` without flashing a console window. Returns `None` when Komorebi is not running.
pub fn fetch_state() -> Option<String> {
    let mut cmd = std::process::Command::new(komorebic_program());
    cmd.arg("state");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

/// Switches Komorebi to `index` on a background thread so the UI thread never waits.
pub fn focus_workspace(index: usize) {
    let arg = index.to_string();
    std::thread::spawn(move || {
        let mut cmd = std::process::Command::new(komorebic_program());
        cmd.args(["focus-workspace", &arg]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let _ = cmd.status();
    });
}

#[cfg(test)]
mod tests {
    use super::{WorkspacePill, parse_state, pill_width, strip_extra};

    const SAMPLE: &str = r#"{
      "monitors": {
        "focused": 1,
        "elements": [
          {
            "name": "DISPLAY2",
            "workspaces": {
              "focused": 0,
              "elements": [
                { "name": "I", "containers": { "elements": [{}] }, "floating_windows": { "elements": [] } },
                { "name": "II", "containers": { "elements": [] }, "floating_windows": { "elements": [] } }
              ]
            }
          },
          {
            "name": "DISPLAY1",
            "workspaces": {
              "focused": 1,
              "elements": [
                { "name": "I", "containers": { "elements": [] }, "floating_windows": { "elements": [{}] } },
                { "name": "II", "containers": { "elements": [{}] }, "floating_windows": { "elements": [] } },
                { "name": "III", "containers": { "elements": [] }, "floating_windows": { "elements": [] } }
              ]
            }
          }
        ]
      }
    }"#;

    #[test]
    fn parses_matching_monitor_and_strips_win32_device_prefix() {
        let pills = parse_state(SAMPLE, Some(r"\\.\DISPLAY2"));
        assert_eq!(
            pills,
            vec![
                WorkspacePill { index: 0, name: "I".into(), focused: true, has_windows: true },
                WorkspacePill { index: 1, name: "II".into(), focused: false, has_windows: false },
            ]
        );
    }

    #[test]
    fn falls_back_to_focused_monitor_when_no_name_given() {
        let pills = parse_state(SAMPLE, None);
        assert_eq!(pills.len(), 3);
        assert!(pills[0].has_windows, "floating windows count as occupied");
        assert!(pills[1].focused);
        assert!(!pills[2].has_windows);
    }

    #[test]
    fn invalid_json_returns_empty() {
        assert!(parse_state("not json", None).is_empty());
        assert_eq!(strip_extra(&[]), 0.0);
        assert!(pill_width("I") >= 24.0);
        assert!(strip_extra(&parse_state(SAMPLE, None)) > 70.0);
    }
}
