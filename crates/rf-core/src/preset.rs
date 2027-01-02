//! A preset: the whole program's settings under one name, made to be taken to another device (issue 4728). This is the part every
//! system shares: the text of `preset.json`, the rules by which a preset from another version or another system is read, and the
//! list of what will not carry over, with the reason. It knows the settings by name only; what a name is on this device is asked
//! through [`Here`].
//!
//! The rules that keep an old preset working in a later version, and a new one in an older:
//! - A setting is told by its name, never by its place in the file. Which part it belongs to is asked of the running version, so a
//!   setting that moved to another page, or a file that puts one under a wrong part, changes nothing.
//! - A preset changes only what it names. It names every setting of its parts, also the ones that stood at their defaults, so a
//!   default changed later moves nothing. `null` is a setting with no value of its own.
//! - A name this version does not know is left out, listed, and kept in the file when the preset is saved again.
//! - A renamed setting goes in [`RENAMED`], a removed one in [`GONE`]. `preset_names.txt` holds every name a preset ever carried, and
//!   a test in rf-app fails when one of them is neither a setting nor in one of the two tables. A new setting that is not in the list
//!   yet fails nothing: the test only prints the command that adds it.
//! - One value that cannot be read costs that value only.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Settings by name.
pub type Values = serde_json::Map<String, Value>;

/// The version of the file this program writes, and the oldest program that can read such a file. `reads_from` goes up only when
/// an older program would do harm with the file: a new setting or a new field of the file is no reason.
pub const FORMAT: u32 = 1;
pub const READS_FROM: u32 = 1;

/// The most `preset.json` may hold: a file of someone else is read whole.
pub const MAX_JSON: usize = 4 << 20;

/// One name per line, in order. Names are only added.
const NAMES: &str = include_str!("preset_names.txt");

/// Every name a preset ever carried. A setting added since the list was last brought up may not be there yet.
pub fn names_ever() -> impl Iterator<Item = &'static str> {
    NAMES.lines()
}

/// A setting that got another name: the old name, the new one, and the new value for an old one (`None`: it has none).
pub struct Renamed {
    pub from: &'static str,
    pub to: &'static str,
    pub value: fn(&Value) -> Option<Value>,
}

/// Settings that got another name or another meaning since a preset could first hold them.
pub const RENAMED: &[Renamed] = &[];

/// Settings that were removed since a preset could first hold them, and the version that removed them.
pub const GONE: &[(&str, &str)] = &[];

/// What a preset made for someone else leaves out of a setting it holds: the setting, and the entry that tells what programs its owner
/// has. An entry that is not in the file changes nothing on the device the preset is put on.
const NOT_SHARED: &[(&str, &str)] = &[("menu", "hidden_commands")];

/// The parts of a preset, each taken or left as one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Part {
    Look,
    Files,
    Tabs,
    Dock,
    Keys,
    /// What depends on the device: speed, language, updates, starting with the system.
    Computer,
    /// Folders, drives and programs, and what opens this device to others.
    Personal,
}

impl Part {
    pub const ALL: [Part; 7] = [Part::Look, Part::Files, Part::Tabs, Part::Dock, Part::Keys, Part::Computer, Part::Personal];

    /// The part's name in the file. Never changed: files hold it.
    pub fn key(self) -> &'static str {
        match self {
            Part::Look => "look",
            Part::Files => "files",
            Part::Tabs => "tabs",
            Part::Dock => "dock",
            Part::Keys => "keys",
            Part::Computer => "computer",
            Part::Personal => "personal",
        }
    }

    /// Whether the part is taken unless the user says otherwise. The last two describe a device or a person rather than a taste,
    /// and hold every setting that starts a program or names a place, which nobody's file may change unasked.
    pub fn by_default(self) -> bool {
        !matches!(self, Part::Computer | Part::Personal)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum System {
    Windows,
    Linux,
    Mac,
}

impl System {
    pub const fn here() -> System {
        if cfg!(windows) {
            System::Windows
        } else if cfg!(target_os = "macos") {
            System::Mac
        } else {
            System::Linux
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            System::Windows => "windows",
            System::Linux => "linux",
            System::Mac => "mac",
        }
    }
}

/// The theme a preset was saved with. Its files are always in the preset (`themes/<id>/`), so nothing is ever downloaded.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Theme {
    /// The name of its folder.
    pub id: String,
    pub name: String,
    /// The sum of what is in the folder: the same theme under another name is the same, and another theme under the same name is not.
    pub sha256: String,
}

/// What `preset.json` holds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preset {
    pub format: u32,
    pub reads_from: u32,
    /// Stays the same when the preset is renamed or saved again.
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub about: String,
    /// When it was saved, as RFC 3339 in UTC.
    pub saved: String,
    pub made_with: String,
    pub made_on: String,
    /// The device's name: only in the user's own presets, left out of a file made to be shared.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub device: String,
    /// Four colours for the small picture in the list ("#rrggbb"): the window, the sidebar, the text, the accent.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub colors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<Theme>,
    /// The look that stood before the theme set its own, so that taking the theme off later goes back to it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub under_theme: Option<Values>,
    pub parts: BTreeMap<String, Values>,
    /// Fields a later version added: kept when the preset is saved again.
    #[serde(flatten)]
    pub more: Values,
}

#[derive(Debug, PartialEq, thiserror::Error)]
pub enum ReadError {
    #[error("not a preset")]
    NotAPreset,
    #[error("saved by a newer version ({0})")]
    TooNew(String),
}

impl Preset {
    pub fn parse(text: &str) -> Result<Preset, ReadError> {
        if text.len() > MAX_JSON {
            return Err(ReadError::NotAPreset);
        }
        let v: Value = serde_json::from_str(text).map_err(|_| ReadError::NotAPreset)?;
        // (before the rest: a file of a later kind need not look like this one anywhere else)
        let from = v.get("reads_from").and_then(Value::as_u64).ok_or(ReadError::NotAPreset)?;
        if from > u64::from(FORMAT) {
            return Err(ReadError::TooNew(v.get("made_with").and_then(Value::as_str).unwrap_or_default().chars().take(32).collect()));
        }
        serde_json::from_value(v).map_err(|_| ReadError::NotAPreset)
    }

    pub fn text(&self) -> serde_json::Result<String> {
        serde_json::to_string_pretty(self)
    }

    /// Every setting it holds, under the names of this version. A name found twice counts once, the first time.
    pub fn values(&self) -> Vec<(String, Read)> {
        self.values_with(RENAMED, GONE)
    }

    fn values_with(&self, renamed: &[Renamed], gone: &[(&'static str, &'static str)]) -> Vec<(String, Read)> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        let named = |name: &str| self.parts.values().any(|p| p.contains_key(name));
        for (name, value) in self.parts.values().flatten() {
            let (now, read) = match renamed.iter().find(|r| r.from == name) {
                // (a preset saved again by a later version may hold both: the new name is the later word)
                Some(r) if named(r.to) => continue,
                Some(r) => (r.to, (r.value)(value).map_or(Read::Bad, Read::Value)),
                None => match gone.iter().find(|(n, _)| n == name) {
                    Some((_, version)) => (name.as_str(), Read::Gone(version)),
                    None => (name.as_str(), Read::Value(value.clone())),
                },
            };
            if seen.insert(now.to_string()) {
                out.push((now.to_string(), read));
            }
        }
        out
    }

    /// Puts `new` in the place of what the preset held. What is in `keep` stays as it was in the file: the names in a plan's
    /// [`Plan::left`], which mean something on another device or to a later version and nothing here. Only the preset's own parts
    /// are filled, and a new preset has all of `parts`.
    pub fn fill(&mut self, new: impl IntoIterator<Item = (Part, String, Value)>, keep: &BTreeSet<String>) {
        for values in self.parts.values_mut() {
            values.retain(|name, _| keep.contains(name) || RENAMED.iter().any(|r| r.from == name && keep.contains(r.to)));
        }
        // (by today's names: a value kept under its old name is not to be answered by a new one beside it)
        let held: BTreeSet<String> = self.values().into_iter().map(|(name, _)| name).collect();
        for (part, name, value) in new {
            if !held.contains(&name) && let Some(values) = self.parts.get_mut(part.key()) {
                values.insert(name, value);
            }
        }
    }

    /// The preset as it leaves the user's own devices: without the device's name, `without`'s parts and [`NOT_SHARED`].
    pub fn to_share(&self, without: &[Part]) -> Preset {
        let mut p = self.clone();
        p.device.clear();
        for part in without {
            p.parts.remove(part.key());
        }
        if without.contains(&Part::Look) {
            (p.theme, p.under_theme) = (None, None);
        }
        for (name, inside) in NOT_SHARED {
            for value in p.parts.values_mut().filter_map(|values| values.get_mut(*name)?.as_object_mut()) {
                value.remove(*inside);
            }
        }
        p
    }
}

/// A value read from a preset.
#[derive(Debug, Clone, PartialEq)]
pub enum Read {
    Value(Value),
    /// The old value has no counterpart under the new name.
    Bad,
    /// Removed in the version named.
    Gone(&'static str),
}

/// What a setting's name is on this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Home {
    Part(Part),
    /// This device's own business (its history, its window, a location): no preset holds it, and one that does is not listened to.
    Never,
    Unknown,
}

/// The device a preset is looked at from. `system` is a value of its own, so that a test here can ask what Linux would say.
pub struct Here<'a> {
    pub system: System,
    pub home: &'a dyn Fn(&str) -> Home,
    /// The setting's value now, [`Value::Null`] when it has none.
    pub now: &'a dyn Fn(&str) -> Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub name: String,
    pub part: Part,
    pub from: Value,
    pub to: Value,
}

/// Why a setting of the preset will not be set here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Why {
    /// This system has no such thing.
    OtherSystem,
    /// This version does not know the name.
    Unknown,
    /// Removed in the version named.
    Gone(&'static str),
    BadValue,
    /// It names a file, a folder or a program that is not here.
    Missing,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Left {
    pub name: String,
    /// `None` for a name this version does not know.
    pub part: Option<Part>,
    pub why: Why,
}

/// What applying a preset would do here.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plan {
    pub changes: Vec<Change>,
    pub left: Vec<Left>,
}

impl Plan {
    /// Takes a change out, for a reason only the caller could see (the value cannot be read, its program is not here).
    pub fn refuse(&mut self, name: &str, why: Why) {
        if let Some(i) = self.changes.iter().position(|c| c.name == name) {
            let c = self.changes.remove(i);
            self.left.push(Left { name: c.name, part: Some(c.part), why });
        }
    }

    /// The names a save on this device must not write over.
    pub fn left_names(&self) -> BTreeSet<String> {
        self.left.iter().map(|l| l.name.clone()).collect()
    }
}

/// Whether two values are the same setting. Numbers by their size: a Mac writes 1 where this program writes 1.0.
pub fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x == y || x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(x, y)),
        (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, x)| y.get(k).is_some_and(|y| same(x, y))),
        _ => a == b,
    }
}

/// What the preset would change here, and what of it cannot be taken.
pub fn plan(preset: &Preset, here: &Here) -> Plan {
    let mut plan = Plan::default();
    for (name, read) in preset.values() {
        let part = match (here.home)(&name) {
            Home::Part(p) => Some(p),
            Home::Never => continue,
            Home::Unknown => None,
        };
        let left = |why| Left { name: name.clone(), part, why };
        match (read, part) {
            (Read::Gone(version), _) => plan.left.push(left(Why::Gone(version))),
            (_, None) => plan.left.push(left(Why::Unknown)),
            (_, Some(_)) if !exists_on(here.system, &name) => plan.left.push(left(Why::OtherSystem)),
            (Read::Bad, _) => plan.left.push(left(Why::BadValue)),
            (Read::Value(to), Some(part)) => {
                let from = (here.now)(&name);
                if !same(&from, &to) {
                    plan.changes.push(Change { name, part, from, to });
                }
            }
        }
    }
    plan
}

/// Whether the setting `name` does anything on `system`.
pub fn exists_on(system: System, name: &str) -> bool {
    match system {
        System::Windows => true,
        System::Linux => !windows_only(name),
        System::Mac => MAC.contains(&name),
    }
}

/// Settings of what only the Windows program has: the Dock and the shell around it, the rustyfiles desktop, the Open / Save windows,
/// and what reads the keyboard or the pointer of the whole system. WHY a list: the pages leave these rows out by `cfg`, in many
/// places, and a `cfg` cannot be asked on Windows what Linux would say.
fn windows_only(name: &str) -> bool {
    const BEGINNINGS: &[&str] = &["dock_", "desktop_", "shell_", "dialog_", "picker_", "cursor_blur", "clip_", "snip_", "hyperdrive_", "usb_stop_hotkey", "emoji_panel"];
    const NAMES: &[&str] = &[
        "app_icon",
        "catch_explorer_windows",
        "cursor_shake",
        "hide_folder_thumbnails",
        "hypersnip_snip",
        "hypertask_key",
        "look_f3d",
        "menu_programs_no_open_with",
        "mount_disk_images_on_open",
        "quick_search_win_key",
        "seasonal_decor_no_dock",
        "seasonal_desktop_snow",
        "space_seer",
        "start_search_history",
        "teracopy_in_drop_menu",
    ];
    BEGINNINGS.iter().any(|b| name.starts_with(b)) || NAMES.contains(&name)
}

/// The settings the Mac program has too (`macos/Sources/RustyFiles/Settings*.swift`).
/// Only those whose values mean the same in both, word for word; the rest is not carried until someone has compared it.
pub const MAC: &[&str] = &[
    "accent_color",
    "column_view_start_at_folder",
    "compact_items",
    "compact_window",
    "ctrl_wheel_layouts",
    "decimal_sizes",
    "folders_first",
    "new_tabs_beside",
    "notify_long_ops",
    "open_folders_in_new_tab",
    "show_hidden",
    "show_perf_info",
    "show_system_files",
    "show_thumbnails",
    "sidebar_text_percent",
    "sidebar_tree",
    "sidebar_tree_follow",
    "sync_layout",
    "text_percent",
    "theme",
    "tile_name_lines",
    "video_badge",
];

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn preset(parts: Value) -> Preset {
        Preset::parse(&json!({ "format": 1, "reads_from": 1, "name": "Studio", "parts": parts }).to_string()).unwrap()
    }

    fn home(name: &str) -> Home {
        match name {
            "show_hidden" | "text_percent" | "background_opacity" => Home::Part(Part::Look),
            "dock_size" => Home::Part(Part::Dock),
            "git_path" => Home::Part(Part::Personal),
            "session_tabs" => Home::Never,
            _ => Home::Unknown,
        }
    }

    fn on(system: System, p: &Preset) -> Plan {
        plan(p, &Here { system, home: &home, now: &|n| if n == "text_percent" { json!(100) } else { Value::Null } })
    }

    #[test]
    fn a_part_is_asked_of_this_version_and_not_of_the_file() {
        // a stranger's file that hides a program among the colours
        let p = preset(json!({ "look": { "git_path": "x.exe", "text_percent": 112 } }));
        let plan = on(System::Windows, &p);
        assert_eq!(plan.changes.iter().map(|c| (c.name.as_str(), c.part)).collect::<Vec<_>>(), [("git_path", Part::Personal), ("text_percent", Part::Look)]);
        assert!(!Part::Personal.by_default() && !Part::Computer.by_default());
    }

    #[test]
    fn what_cannot_be_taken_is_listed_with_its_reason() {
        let p = preset(json!({ "look": { "text_percent": 100.0, "from_1_9": true, "session_tabs": ["x"] }, "dock": { "dock_size": 3 } }));
        let windows = on(System::Windows, &p);
        assert_eq!(windows.changes.len(), 1, "100.0 is 100, and what is private is not listened to: {windows:?}");
        assert_eq!(windows.left, [Left { name: "from_1_9".into(), part: None, why: Why::Unknown }]);
        // the same question asked here for another system
        let linux = on(System::Linux, &p);
        assert!(linux.changes.is_empty());
        assert!(linux.left.contains(&Left { name: "dock_size".into(), part: Some(Part::Dock), why: Why::OtherSystem }));
        assert!(on(System::Mac, &preset(json!({ "look": { "show_hidden": true } }))).left.is_empty());
        assert_eq!(on(System::Mac, &preset(json!({ "look": { "background_opacity": 0.5 } }))).left.len(), 1);
    }

    #[test]
    fn a_renamed_and_a_removed_setting_are_still_read() {
        let renamed = [
            Renamed { from: "old", to: "new", value: |v| v.as_bool().map(|b| json!(!b)) },
            Renamed { from: "older", to: "newer", value: |v| Some(v.clone()) },
        ];
        let gone = [("dropped", "1.4.0")];
        let read = |parts| preset(parts).values_with(&renamed, &gone);
        assert_eq!(read(json!({ "look": { "old": true } })), [("new".to_string(), Read::Value(json!(false)))]);
        assert_eq!(read(json!({ "look": { "old": "x" } })), [("new".to_string(), Read::Bad)]);
        assert_eq!(read(json!({ "look": { "dropped": 1 } })), [("dropped".to_string(), Read::Gone("1.4.0"))]);
        // both names, in either order of the parts: the new one is the later word
        assert_eq!(read(json!({ "files": { "older": 1 }, "tabs": { "newer": 2 } })), [("newer".to_string(), Read::Value(json!(2)))]);
    }

    #[test]
    fn what_this_version_does_not_know_outlives_a_save() {
        let text = json!({
            "format": 7, "reads_from": 1, "name": "Studio", "later": { "a": [1] },
            "parts": { "look": { "text_percent": 112, "from_1_9": { "b": 1 } }, "dock": { "dock_size": 3 }, "sounds": { "loud": true } },
        });
        let mut p = Preset::parse(&text.to_string()).unwrap();
        // saved again on Linux, where the Dock's size is only the default nobody set
        let keep = on(System::Linux, &p).left_names();
        p.fill([(Part::Look, "text_percent".into(), json!(100)), (Part::Dock, "dock_size".into(), json!(1)), (Part::Keys, "keybindings".into(), json!({}))], &keep);
        let back = serde_json::to_value(Preset::parse(&p.text().unwrap()).unwrap()).unwrap();
        assert_eq!(back["later"], text["later"]);
        assert_eq!(back["parts"], json!({ "look": { "text_percent": 100, "from_1_9": { "b": 1 } }, "dock": { "dock_size": 3 }, "sounds": { "loud": true } }));
    }

    #[test]
    fn a_file_of_a_later_kind_is_refused_and_a_later_version_is_not() {
        assert!(Preset::parse(r#"{ "format": 99, "reads_from": 1, "parts": {} }"#).is_ok());
        assert_eq!(Preset::parse(r#"{ "format": 99, "reads_from": 2, "made_with": "3.0", "parts": [] }"#), Err(ReadError::TooNew("3.0".into())));
        for bad in ["", "[]", "{}", "show_hidden = true", r#"{ "reads_from": "1" }"#, r#"{ "reads_from": 1, "parts": 3 }"#] {
            assert_eq!(Preset::parse(bad), Err(ReadError::NotAPreset), "{bad}");
        }
        assert_eq!(Preset::parse(&" ".repeat(MAX_JSON + 1)), Err(ReadError::NotAPreset));
        // (a file nested deeper than any setting must not take the stack)
        assert_eq!(Preset::parse(&"[".repeat(200_000)), Err(ReadError::NotAPreset));
    }

    #[test]
    fn a_shared_file_does_not_name_the_device() {
        let mut p = preset(json!({ "look": {}, "keys": { "menu": { "copy_path": false, "hidden_commands": ["my program"] } }, "personal": { "git_path": "x" } }));
        p.device = "STUDIO".into();
        assert!(p.text().unwrap().contains("STUDIO"));
        let shared = p.to_share(&[Part::Computer, Part::Personal]);
        assert!(!shared.text().unwrap().contains("STUDIO"));
        assert_eq!(serde_json::to_value(&shared.parts).unwrap(), json!({ "look": {}, "keys": { "menu": { "copy_path": false } } }));
    }

    #[test]
    fn the_tables_name_each_setting_once() {
        let mut names = BTreeSet::new();
        for n in names_ever() {
            assert!(names.insert(n), "{n} is twice in preset_names.txt");
        }
        for old in RENAMED.iter().map(|r| r.from).chain(GONE.iter().map(|g| g.0)) {
            assert!(names.contains(old), "{old} is not in preset_names.txt");
        }
        for ours in MAC {
            assert!(names.contains(*ours), "{ours} is no name a preset holds");
            assert!(!windows_only(ours), "{ours} is on the Mac and only on Windows");
        }
    }
}
