//! Presets: the whole program's settings under a name, saved on this device, put on with one press and taken to another device
//! (issue 4728). The file's rules, names and reasons are `rf_core::preset`'s, shared with every system; here is what a setting is in
//! this program: which part it belongs to, what never leaves, how a picture and a theme travel, and how a preset is put on.
//!
//! A preset file (`Studio.rfpreset`, a zip: [`files`]) may come from anyone. What it can do is held in three places:
//! - a setting's part is asked of this program ([`home`]), and everything that starts a program, names a place or opens this device
//!   to others is in a part that is not taken unless the user ticks it;
//! - a picture is in the file or it is nothing: a path is never read from a file ([`resolved`]);
//! - a theme is unpacked as the Add-ons store unpacks one, and never over a theme that is there.
//!
//! WHY no `settings.toml` in it: an import replaces every setting, so an older version given a preset would have put all that the
//! preset does not name back to its default. It finds no settings in the file and says that it cannot be read.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use rf_core::preset::{self, Here, Home, Part, Plan, Preset, Read, System, Values, Why};
use serde_json::{Value, json};

use crate::look::config::LookSettings;
use crate::settings::{ActivePreset, ConflictPrimary, DeletePref, ExtractTaken, Settings};
use crate::settings_spec::Page;
use crate::theme_bundle::Appearance;

pub(crate) mod files;
pub(crate) mod page;
pub(crate) mod ready;
#[cfg(test)]
mod tests;

const THEME: &str = "theme_folder";

/// The size of the text: these are taken or left together, by a tick of their own ([`Choice::own_text`]).
const TEXT: [&str; 3] = ["text_percent", "sidebar_text_percent", "own_text_size"];
const BACKGROUND: &str = "background_image";

/// Settings that hold the path of a picture: the most it may take, and the kinds it may be. The preset carries the picture, never
/// the path. (An icon taken out of a program has no picture file of its own and stays behind.)
const PICTURES: &[(&str, u64, &[&str])] = &[
    (BACKGROUND, 32 << 20, &["png", "jpg", "jpeg", "webp", "gif", "bmp"]),
    ("app_icon", 4 << 20, &["ico"]),
    ("dock_start_icon", 4 << 20, &["png", "svg", "ico", "jpg", "jpeg", "webp", "gif", "bmp"]),
];

fn is_picture(name: &str) -> bool {
    PICTURES.iter().any(|p| p.0 == name)
}

/// The part the settings of a page belong to. Every page is named, so that a new page does not compile until it has one.
fn part_of(page: Page) -> Part {
    use Page::*;
    match page {
        AppearanceTheme | AppearanceGlass | AppearanceText | AppearanceWindow | AppearanceBars | AppearanceSidebar | AppearanceHome | AppearanceDecorations => Part::Look,
        FilesView | FilesLayout | FilesBehaviour | FilesDelete | FilesCopy | FilesArchives | FilesSizes | FilesTags | FilesAliases | FilesTypes | PreviewPane | DirectLook | DirectLookContent => Part::Files,
        TabsOpening | Tabs | DualPane => Part::Tabs,
        Dock | DockLook | DockStart | DockApps | DockTray | DockAltTab | DockDesktop => Part::Dock,
        ContextMenu | Shortcuts | ShortcutsGlobal | Mouse | HyperMouse | HyperSearch | SearchFiles => Part::Keys,
        Overview | Presets | WindowsExplorer | WindowsStartup | WindowsDialogs | AddonStore | AddonHyperDownload | AddonHyperTask | AddonInalterm | AddonHypersnip | AddonHyperdrive | Ferry
        | Organizer | Language | Updates | Backup | Performance | Permissions | Tools | Diagnostics | Privacy | About | Help => Part::Computer,
    }
}

/// Settings that are in another part than their page says. First what `settings_transfer` asks about at an import, for the same
/// reason; then the drives, folders and programs of one device that stand on pages of looks and keys.
const ELSEWHERE: &[(Part, &[&str])] = &[
    (
        Part::Personal,
        &[
            "git_path", "ide_path", "terminal_path", "terminal_profile", "terminal_arguments", "text_editor_path", "docx_template", "quicklook_path", "open_rules", "toolbar_commands",
            "dock_task_manager_program", "ferry_enabled", "ferry_visibility", "ferry_auto_accept_trusted", "state_api",
            "pinned", "startup_pages", "new_tab_folder", "folder_aliases", "drive_order", "drive_places", "sidebar_groups", "projects", "projects_outside_pinned", "projects_outside_groups", "index_let_in",
            "index_drives",
            "pinned_names", "project_open", "recycle_pin_position", "drive_place_icons", "hidden_drives", "hidden_places", "history_excluded", "index_excluded", "index_clouds",
            // (what someone hides tells about them, and a stranger's "*" would hide every file)
            "hide_names", "hide_name_list",
            "copy_disk_kinds", "hyperdrive_letters", "dialog_windows_apps", "dialog_windows_off", "dock_ignored_apps", "dock_fullscreen_ignored_apps",
        ],
    ),
    // (what the index costs depends on the disks; DirectLook in the whole system starts it with Windows)
    (Part::Computer, &["name_index", "index_hard_drives", "look_system_wide"]),
];

/// Settings no preset holds, beside the bookkeeping and what an export leaves out: where windows were left on this device's
/// monitors, the monitors that keep their Dock shown (the same name is another screen, or none, on another device), and the fields
/// an older version wrote that `Settings::migrate` reads once (a preset holds what they became).
const NEVER: &[&str] = &[
    "dock_autohide_shown_on",
    "picker_place", "picker_preview_open", "picker_search_everywhere", "picker_size", "props_size", "sidebar_folded", "quick_search_bar_moved", "window_display",
    "restore_session", "dock_hide_places", "sidebar_bin_in_list", "seasonal_snow_density",
    "look_topmost_settled", "look_volume",
];

/// Settings that name one program or folder, by its whole path or a program's bare name.
const PATHS: &[&str] = &["git_path", "ide_path", "terminal_path", "text_editor_path", "docx_template", "quicklook_path", "dock_task_manager_program", "new_tab_folder"];

/// The least and the most a number in these settings may be to be taken from a preset; of a setting made of several numbers, each of
/// them. WHY: the pages offer a few sizes, and not every place that uses one cuts it. A file can say anything, and a window drawn with a
/// 255 px bar or a 65,000 px column is one the user may not find the way back from. Where the program cuts a value itself the range here
/// is only wide enough to hold what a settings file has ever held.
const RANGES: &[(f64, f64, &[&str])] = &[
    (0.0, 1.0, &["background_opacity", "dual_pane_split"]),
    (0.5, 1.5, &["dock_size"]),
    (0.0, 10.0, &["tile_name_lines"]),
    (0.0, 16.0, &["dock_edge_gap", "dock_window_title_size"]),
    (0.0, 32.0, &["dock_corner_radius", "dock_icon_gap"]),
    (0.0, 48.0, &["command_bar_height"]),
    (0.0, 64.0, &["convert_defaults", "default_grid_size", "default_row_size", "desktop_corner_radius", "dock_left_centre_space", "list_item_width", "sidebar_icon_px", "sidebar_recent"]),
    (
        0.0,
        100.0,
        &[
            "dock_autohide_delay", "dock_opacity", "dock_reveal_delay", "dock_scroll_volume_step", "hg_frost", "hg_refraction", "hg_saturation", "hg_surface", "hg_tint", "look_text_font_size",
            "selection_accent",
        ],
    ),
    (35.0, 80.0, &["cursor_shake_size"]),
    (0.0, 125.0, &["sidebar_text_percent"]),
    (75.0, 125.0, &["text_percent"]),
    (0.0, 200.0, &["dock_animation_speed", "dock_other_size", "dock_preview_size", "dock_side_size", "dock_start_size", "folder_animation_speed"]),
    (0.0, 255.0, &["cursor_blur_length", "cursor_blur_opacity", "cursor_blur_speed"]),
    (0.0, 320.0, &["seasonal_snow_amount", "seasonal_snow_size", "seasonal_snow_speed", "seasonal_snow_sway"]),
    (0.0, 1000.0, &["dock_preview_close_ms", "quick_search_file_limit", "recycle_pin_position", "selection_fade_ms"]),
    (0.0, 5000.0, &["columns", "dock_left_width", "explorer_sidebar_width", "preview_height", "preview_picture_height", "preview_width", "sidebar_width", "vertical_tabs_width"]),
    (0.0, 1e7, &["close_unused_tabs_hours", "copy_speed_limit", "duplicates_min_mb", "search_max_results", "status_clear_hours", "thumb_cache_mb", "thumb_disk_mb"]),
    (0.0, 16_777_215.0, &["look_backdrop_color", "projects", "tint"]),
    (0.0, 1e15, &["archive_choices"]),
];

/// Whether every number in the value is one the setting may have ([`RANGES`]).
fn fits(name: &str, value: &Value) -> bool {
    fn all(v: &Value, f: &dyn Fn(f64) -> bool) -> bool {
        match v {
            Value::Number(n) => n.as_f64().is_some_and(f),
            Value::Array(a) => a.iter().all(|x| all(x, f)),
            Value::Object(o) => o.values().all(|x| all(x, f)),
            _ => true,
        }
    }
    let Some((least, most, _)) = RANGES.iter().find(|r| r.2.contains(&name)) else { return true };
    // (0 is the look's own height; between it and the smallest the page offers the buttons do not fit in the bar)
    let no_bar = |n: f64| name == "command_bar_height" && n > 0.0 && n < 36.0;
    all(value, &|n| (*least..=*most).contains(&n) && !no_bar(n))
}

/// Settings that stand between a slip of the hand and lost files or unsaved work, and how much each protects: more is safer.
const GUARDS: &[(&str, fn(&Settings) -> u8)] = &[
    ("confirm_delete", |s| match s.confirm_delete {
        DeletePref::Never => 0,
        DeletePref::PermanentOnly => 1,
        DeletePref::Always => 2,
    }),
    ("delete_to_bin", |s| s.delete_to_bin.into()),
    ("warn_extension_change", |s| s.warn_extension_change.into()),
    ("tc_confirm_ops", |s| s.tc_confirm_ops.into()),
    ("recycle_after_extract", |s| (!s.recycle_after_extract).into()),
    ("extract_taken", |s| (!matches!(s.extract_taken, ExtractTaken::Replace)).into()),
    ("conflict_primary", |s| (!matches!(s.conflict_primary, ConflictPrimary::Replace)).into()),
    ("copy_verify", |s| s.copy_verify as u8),
    ("dock_power_skip_confirmation", |s| (!s.dock_power_skip_confirmation).into()),
    ("dock_middle_click_end_task", |s| (!s.dock_middle_click_end_task).into()),
    ("usb_stop_hotkey", |s| (!s.usb_stop_hotkey).into()),
];

/// The settings of [`GUARDS`] that would protect less after the plan's changes.
fn weaker(plan: &Plan, s: &Settings, look: &LookSettings) -> Vec<&'static str> {
    let changed: Vec<(String, Value)> = plan.changes.iter().filter(|c| GUARDS.iter().any(|g| g.0 == c.name)).map(|c| (c.name.clone(), c.to.clone())).collect();
    let Ok((after, _)) = with_values(s, look, &changed) else { return Vec::new() };
    GUARDS.iter().filter(|(_, protects)| protects(&after) < protects(s)).map(|g| g.0).collect()
}

/// The settings that are many in one, taken entry by entry: the right-click menu's switches and the Details columns. An entry the file
/// says nothing about (left out of a preset made for someone else, or newer than the preset) stays as it is here instead of going to
/// its default.
const BY_ENTRY: [&str; 2] = ["menu", "columns"];

/// The entries of `columns` a settings file leaves out while they are empty. A preset writes them, or "no such columns" would read as
/// nothing said ([`BY_ENTRY`]).
fn columns_in_full(columns: &mut Value) {
    if let Some(columns) = columns.as_object_mut() {
        for (name, none) in [("properties", json!([])), ("name_width", json!(0)), ("location_width", json!(0))] {
            columns.entry(name).or_insert(none);
        }
    }
}

/// The preset with this device's own entries (`mine`, as a preset writes them) where the file has none of them ([`BY_ENTRY`]).
fn with_own_entries(p: &mut Preset, mine: &Values) {
    for name in BY_ENTRY {
        let Some(mine) = mine.get(name).and_then(Value::as_object) else { continue };
        for value in p.parts.values_mut().filter_map(|values| values.get_mut(name)?.as_object_mut()) {
            for (entry, own) in mine {
                if !value.contains_key(entry) {
                    value.insert(entry.clone(), own.clone());
                }
            }
        }
    }
}

/// What a setting's name is in this program: `Settings` and DirectLook's own file together, whose names are all different.
pub(crate) fn home(name: &str) -> Home {
    if NEVER.contains(&name) || crate::settings_transfer::PRIVATE_KEYS.contains(&name) {
        return Home::Never;
    }
    if let Some((part, _)) = ELSEWHERE.iter().find(|(_, names)| names.contains(&name)) {
        return Home::Part(*part);
    }
    match crate::settings_spec::place_of(name) {
        Some(p) => p.page.map_or(Home::Never, |page| Home::Part(part_of(page))),
        None if is_look(name) => Home::Part(Part::Files),
        None => Home::Unknown,
    }
}

fn part_named(name: &str) -> Option<Part> {
    match home(name) {
        Home::Part(p) => Some(p),
        _ => None,
    }
}

/// Whether the setting is one of DirectLook's file.
fn is_look(name: &str) -> bool {
    crate::settings_reset::LOOK_FIELDS_ON.iter().any(|(_, names)| names.contains(&name))
}

/// Every setting a preset can hold.
fn names() -> impl Iterator<Item = &'static str> {
    let settings = crate::settings_spec::PLACEMENT.iter().map(|p| p.field);
    let look = crate::settings_reset::LOOK_FIELDS_ON.iter().flat_map(|(_, names)| names.iter().copied());
    settings.chain(look).filter(|n| part_named(n).is_some())
}

/// The folders of this device a preset touches. A value, so that a test never reads the user's own.
#[derive(Debug, Clone)]
pub(crate) struct Places {
    pub themes: PathBuf,
    pub icon_packs: PathBuf,
    /// `<settings folder>\presets`: the presets, `before\` in it for the ones made by themselves, `pictures\` for the pictures taken
    /// out of presets.
    pub presets: PathBuf,
    /// The user's profile folder, written as `%USERPROFILE%` in a preset.
    pub profile: String,
}

impl Places {
    pub(crate) fn here() -> Option<Places> {
        let dir = crate::settings::app_dir()?;
        Some(Places { themes: dir.join("themes"), icon_packs: dir.join("icon-themes"), presets: dir.join("presets"), profile: crate::settings_transfer::profile() })
    }

    pub(crate) fn before(&self) -> PathBuf {
        self.presets.join("before")
    }

    fn pictures(&self) -> PathBuf {
        self.presets.join("pictures")
    }
}

/// A picture on its way into a preset: its name in the zip and what is in it.
pub(crate) type Picture = (String, Vec<u8>);

/// The settings as a preset writes them.
#[derive(Default)]
struct Written {
    values: Values,
    /// The look under the theme (`Settings::before_bundle`).
    under: Option<Values>,
    pictures: Vec<Picture>,
    /// Settings whose picture could not be taken along: too large, no picture, or gone.
    left_out: Vec<&'static str>,
}

/// How the pictures are written: along with the preset, or as the paths they are. Paths only for the presets this program makes by
/// itself before putting one on: they never leave this device, and going back must give the very same settings.
#[derive(Clone, Copy, PartialEq)]
enum Pictures {
    Carried,
    Paths,
}

fn to_json(v: &toml::Value) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

/// `None` for what no settings file can hold (a `null` in a list, a number over 64 bits).
fn to_toml(v: &Value) -> Option<toml::Value> {
    Some(match v {
        Value::Null => return None,
        Value::Bool(b) => (*b).into(),
        Value::Number(n) => match n.as_i64() {
            Some(i) => i.into(),
            None if n.is_f64() => n.as_f64()?.into(),
            None => return None,
        },
        Value::String(s) => s.as_str().into(),
        Value::Array(a) => toml::Value::Array(a.iter().map(to_toml).collect::<Option<_>>()?),
        Value::Object(o) => toml::Value::Table(o.iter().map(|(k, v)| Some((k.clone(), to_toml(v)?))).collect::<Option<_>>()?),
    })
}

/// Every text in `v` passed through `f`; the names of a table's entries are left alone.
fn map_texts(v: &mut Value, f: &dyn Fn(&str) -> String) {
    match v {
        Value::String(s) => *s = f(s),
        Value::Array(a) => a.iter_mut().for_each(|x| map_texts(x, f)),
        Value::Object(o) => o.values_mut().for_each(|x| map_texts(x, f)),
        _ => {}
    }
}

/// The settings `s` and DirectLook's `look` as a preset writes them. Reads the pictures: not on the interface thread.
fn written(s: &Settings, look: &LookSettings, places: &Places, how: Pictures) -> Written {
    let table = toml::Table::try_from(s).unwrap_or_default();
    let look = toml::Table::try_from(look).unwrap_or_default();
    let mut out = Written::default();
    for name in names() {
        let mut value = table.get(name).or_else(|| look.get(name)).map_or(Value::Null, to_json);
        if is_picture(name) {
            match picture(name, "", value, &s.theme_folder, places, how, &mut out.pictures) {
                Some(v) => value = v,
                None => {
                    out.left_out.push(name);
                    continue;
                }
            }
        } else {
            map_texts(&mut value, &|t| crate::settings_transfer::to_portable(t, &places.profile));
            if name == "columns" {
                columns_in_full(&mut value);
            }
        }
        out.values.insert(name.into(), value);
    }
    if let Some(under) = &s.before_bundle {
        let mut under: Values = serde_json::to_value(under).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default();
        if let Some(v) = under.remove(BACKGROUND)
            && let Some(v) = picture(BACKGROUND, "under_", v, &s.theme_folder, places, how, &mut out.pictures)
        {
            under.insert(BACKGROUND.into(), v);
        }
        out.under = Some(under);
    }
    out
}

/// A picture setting's value as a preset writes it: nothing, a file of the preset's theme, a picture in the preset, or (`Paths`) the
/// path. `None` when there is a picture and it cannot be taken along.
fn picture(name: &str, prefix: &str, value: Value, theme: &str, places: &Places, how: Pictures, pictures: &mut Vec<Picture>) -> Option<Value> {
    let path = match value.as_str() {
        None | Some("") => return Some(value),
        Some(p) => Path::new(p),
    };
    if how == Pictures::Paths {
        return Some(json!({ "path": path }));
    }
    if !theme.is_empty()
        && let Ok(inside) = path.strip_prefix(places.themes.join(theme))
        && let Some(inside) = inside.to_str().map(|p| p.replace('\\', "/"))
        && crate::theme_bundle::member_limit(&inside).is_some()
    {
        return Some(json!({ "theme": inside }));
    }
    let (_, limit, kinds) = PICTURES.iter().find(|p| p.0 == name)?;
    let kind = path.extension()?.to_str()?.to_ascii_lowercase();
    if !kinds.contains(&kind.as_str()) {
        return None;
    }
    let bytes = files::read_up_to(path, *limit).ok()?;
    files::check_picture(&kind, &bytes).ok()?;
    let member = format!("{prefix}{name}.{kind}");
    let value = json!({ "picture": member, "sha256": files::sum(&bytes) });
    pictures.push((member, bytes));
    Some(value)
}

/// A preset as it is about to be written, with its pictures. [`files::write`] adds the theme.
pub(crate) struct Draft {
    pub preset: Preset,
    pub pictures: Vec<Picture>,
    /// Settings whose picture could not be taken along.
    pub left_out: Vec<&'static str>,
}

/// What a preset is called and where it is saved.
pub(crate) struct Label {
    pub name: String,
    /// This device's name; empty in a preset made to be shared.
    pub device: String,
    /// See [`Preset::colors`].
    pub colors: Vec<String>,
}

fn stamped(label: &Label, w: &Written, s: &Settings, places: &Places) -> Preset {
    let theme = (!s.theme_folder.is_empty())
        .then(|| files::theme_sum(&places.themes, &s.theme_folder).ok())
        .flatten()
        .map(|sha256| preset::Theme { id: s.theme_folder.clone(), name: s.theme_folder.clone(), sha256 });
    Preset {
        format: preset::FORMAT,
        reads_from: preset::READS_FROM,
        name: label.name.clone(),
        saved: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        made_with: env!("CARGO_PKG_VERSION").into(),
        made_on: System::here().key().into(),
        device: label.device.clone(),
        colors: label.colors.clone(),
        theme,
        under_theme: w.under.clone(),
        ..Default::default()
    }
}

fn by_part(values: Values) -> impl Iterator<Item = (Part, String, Value)> {
    values.into_iter().filter_map(|(n, v)| Some((part_named(&n)?, n, v)))
}

/// The settings as a new preset with the parts `parts`. Not on the interface thread.
pub(crate) fn draft(label: &Label, parts: &[Part], s: &Settings, look: &LookSettings, places: &Places) -> Draft {
    draft_as(label, parts, s, look, places, Pictures::Carried)
}

fn draft_as(label: &Label, parts: &[Part], s: &Settings, look: &LookSettings, places: &Places, how: Pictures) -> Draft {
    let mut w = written(s, look, places, how);
    let mut p = stamped(label, &w, s, places);
    p.id = files::new_id();
    p.parts = parts.iter().map(|part| (part.key().to_string(), Values::new())).collect();
    p.fill(by_part(std::mem::take(&mut w.values)), &BTreeSet::new());
    if !parts.contains(&Part::Look) {
        (p.theme, p.under_theme) = (None, None);
    }
    finished(p, w)
}

/// The preset `old` with the settings as they are now. What `plan` (`old` looked at on this device) could not take stays as it was in
/// the file, with its picture: it means something on another device. `old_picture` reads one from the old file.
pub(crate) fn redraft(old: &Preset, plan: &Plan, label: &Label, s: &Settings, look: &LookSettings, places: &Places, old_picture: impl Fn(&str) -> Option<Vec<u8>>) -> Draft {
    let mut w = written(s, look, places, Pictures::Carried);
    let new = stamped(label, &w, s, places);
    let keep = plan.left_names();
    let mut p = old.clone();
    p.fill(by_part(std::mem::take(&mut w.values)), &keep);
    // (a later version's file stays one: what it added is still in it)
    p.format = p.format.max(new.format);
    (p.name, p.saved, p.made_with, p.device, p.colors) = (new.name, new.saved, new.made_with, new.device, new.colors);
    if p.parts.contains_key(Part::Look.key()) && !keep.contains(THEME) {
        (p.theme, p.under_theme) = (new.theme, new.under_theme);
    }
    let kept: Vec<Picture> = pictures_in(&p).filter(|m| !w.pictures.iter().any(|(n, _)| n == m)).filter_map(|m| Some((m.to_string(), old_picture(m)?))).collect();
    w.pictures.extend(kept);
    finished(p, w)
}

/// Leaves out the pictures and the complaints of settings the preset does not hold.
fn finished(preset: Preset, w: Written) -> Draft {
    let named: BTreeSet<String> = pictures_in(&preset).map(str::to_string).collect();
    let pictures = w.pictures.into_iter().filter(|(n, _)| named.contains(n)).collect();
    let left_out = w.left_out.into_iter().filter(|n| part_named(n).is_some_and(|p| preset.parts.contains_key(p.key()))).collect();
    Draft { preset, pictures, left_out }
}

/// The names of the pictures the preset speaks of.
pub(crate) fn pictures_in(p: &Preset) -> impl Iterator<Item = &str> {
    p.parts.values().chain(&p.under_theme).flat_map(|values| values.values()).filter_map(|v| v.get("picture")?.as_str())
}

/// What the preset's theme is on this device.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ThemeHere {
    /// The preset has no theme.
    None,
    /// The same theme is here, in the folder named (perhaps under another name).
    Same(String),
    /// A theme of that name is here with something else in it: the preset's goes beside it unless the user keeps this one.
    Differs,
    /// Not here: it comes out of the preset.
    New,
    /// Neither here nor in the preset.
    Absent,
}

/// A preset looked at on this device: what it would change, what it could not, and why.
pub(crate) struct Review {
    pub preset: Preset,
    pub plan: Plan,
    pub theme: ThemeHere,
    /// Settings among the changes that protect against losing files or unsaved work and would do so less: the summary names them first,
    /// with a tick of their own ([`Choice::weaken`]).
    pub weaker: Vec<&'static str>,
    file: PathBuf,
    /// One of `before\`, made by this program on this device: its paths are taken as they are.
    ours: bool,
}

impl Review {
    /// Whether it is one of the user's saved presets, and not a file opened from elsewhere.
    pub(crate) fn saved_here(&self, places: &Places) -> bool {
        self.file.parent() == Some(places.presets.as_path())
    }

    /// The size of the windows' text and of the sidebar's with the preset on, as they are seen: a theme's size goes before the
    /// setting's. `keep_theme` as in [`Choice`]. Reads the theme: not on the interface thread.
    pub(crate) fn text_sizes(&self, s: &Settings, keep_theme: bool, places: &Places) -> (u16, u16) {
        let left = self.plan.left_names();
        let values = self.preset.values().into_iter().filter(|(n, _)| !left.contains(n)).filter_map(|(n, v)| if let Read::Value(v) = v { Some((n, v)) } else { None });
        let (theme, text): (Vec<_>, Vec<_>) = values.filter(|(n, _)| n == THEME || TEXT.contains(&n.as_str())).partition(|(n, _)| n == THEME);
        let theme = theme.first().map(|(_, v)| v.as_str().unwrap_or_default());
        let mut start = s.clone();
        // (as `put` does)
        start.own_text_size &= theme.is_none();
        let after = with_values(&start, &LookSettings::default(), &text).map_or(start, |x| x.0);
        let here = |folder: &str| files::read_up_to(&places.themes.join(folder).join(files::THEME_TOML), crate::theme_bundle::member_limit(files::THEME_TOML)?).ok();
        let theme_size = match (&self.theme, theme) {
            // (the theme on now stays)
            (_, None) => crate::themes::text_percent(),
            (_, Some("")) | (ThemeHere::None | ThemeHere::Absent, _) => None,
            (ThemeHere::Same(folder), _) => here(folder).and_then(|t| crate::themes::text_percent_in(&t)),
            (ThemeHere::Differs, Some(name)) if keep_theme => here(name).and_then(|t| crate::themes::text_percent_in(&t)),
            (ThemeHere::New | ThemeHere::Differs, Some(name)) => files::theme_toml(&self.file, name).and_then(|t| crate::themes::text_percent_in(&t)),
        };
        (crate::settings::text_size(&after, theme_size), after.sidebar_text_percent)
    }
}

/// Looks at the preset file `file` as it would be put on here. Nothing is changed. Reads the preset, the theme and the pictures:
/// not on the interface thread.
pub(crate) fn review(file: &Path, s: &Settings, look: &LookSettings, places: &Places) -> Result<Review, files::Trouble> {
    review_on(System::here(), file, s, look, places)
}

fn review_on(system: System, file: &Path, s: &Settings, look: &LookSettings, places: &Places) -> Result<Review, files::Trouble> {
    let mut preset = files::read(file)?;
    let ours = file.parent() == Some(places.before().as_path());
    let mut mine = written(s, look, places, if ours { Pictures::Paths } else { Pictures::Carried }).values;
    with_own_entries(&mut preset, &mine);
    let wanted = preset.values().into_iter().find(|(n, _)| n == THEME).and_then(|(_, r)| if let Read::Value(v) = r { Some(v) } else { None });
    let theme = match wanted.as_ref().and_then(Value::as_str) {
        None | Some("") => ThemeHere::None,
        Some(name) => theme_here(name, &preset, file, places),
    };
    // (the theme on here is the preset's, whatever its folder is called)
    if let Some(v) = wanted
        && theme == ThemeHere::Same(s.theme_folder.clone())
    {
        mine.insert(THEME.into(), v);
    }
    let mut plan = preset::plan(&preset, &Here { system, home: &home, now: &|n| mine.get(n).cloned().unwrap_or(Value::Null) });
    let looked_at = Looked { made_on: &preset.made_on, system, theme: &theme, places, file, ours };
    let mut refused: Vec<(String, Why)> = plan.changes.iter().filter_map(|c| Some((c.name.clone(), looked_at.refuses(c)?))).collect();
    // (the terminal's profile and arguments are nothing without the terminal they are for)
    if refused.iter().any(|(n, _)| n == "terminal_path") {
        refused.extend(["terminal_profile", "terminal_arguments"].map(|n| (n.to_string(), Why::Missing)));
    }
    for (name, why) in refused {
        plan.refuse(&name, why);
    }
    for name in unreadable(&plan, s, look) {
        plan.refuse(&name, Why::BadValue);
    }
    let nothing = no_change(&plan, s, look);
    plan.changes.retain(|c| !nothing.contains(&c.name));
    // (going back to what was asks nothing)
    let weaker = if ours { Vec::new() } else { weaker(&plan, s, look) };
    Ok(Review { preset, plan, theme, weaker, file: file.into(), ours })
}

fn theme_here(name: &str, preset: &Preset, file: &Path, places: &Places) -> ThemeHere {
    if !crate::settings_bundle::theme_name(name) {
        return ThemeHere::Absent;
    }
    let size = files::theme_size(file, name);
    let here = places.themes.join(name).is_dir();
    match preset.theme.as_ref().filter(|t| t.id == name && !t.sha256.is_empty()) {
        // (written by hand, without the theme's files: the name is all there is)
        None if size.is_none() => return if here { ThemeHere::Same(name.into()) } else { ThemeHere::Absent },
        None => {}
        Some(t) => {
            if let Some(same) = files::theme_with_sum(&places.themes, name, &t.sha256, size) {
                return ThemeHere::Same(same);
            }
        }
    }
    match (size.is_some(), here) {
        (true, true) => ThemeHere::Differs,
        (true, false) => ThemeHere::New,
        (false, _) => ThemeHere::Absent,
    }
}

/// What decides whether a change can be made on this device.
struct Looked<'a> {
    made_on: &'a str,
    system: System,
    theme: &'a ThemeHere,
    places: &'a Places,
    file: &'a Path,
    ours: bool,
}

impl Looked<'_> {
    fn refuses(&self, c: &preset::Change) -> Option<Why> {
        if self.ours {
            return None;
        }
        if c.name == THEME {
            return (*self.theme == ThemeHere::Absent).then_some(Why::Missing);
        }
        if is_picture(&c.name) {
            return self.refuses_picture(&c.name, &c.to);
        }
        if !fits(&c.name, &c.to) {
            return Some(Why::BadValue);
        }
        // (a folder of Windows is no folder of Linux, and the other way round; a pattern of names is the same in both)
        if c.part == Part::Personal && !matches!(c.name.as_str(), "hide_names" | "hide_name_list") && (self.made_on == System::Windows.key()) != (self.system == System::Windows) {
            return Some(Why::OtherSystem);
        }
        let network = to_toml(&c.to).is_some_and(|v| !crate::settings_transfer::network_addresses(&v).is_empty());
        // (no setting outside "folders and programs" has a use for an address, and looking at one makes Windows sign in there)
        if c.part.by_default() && network {
            return Some(Why::BadValue);
        }
        let text = c.to.as_str().unwrap_or_default();
        if c.name == "icon_theme_pack" {
            let here = text.is_empty() || (crate::settings_bundle::theme_name(text) && self.places.icon_packs.join(text).is_dir());
            return (!here).then_some(Why::Missing);
        }
        // (an address on the network is not touched before the user says yes)
        if PATHS.contains(&c.name.as_str()) && !network {
            let path = PathBuf::from(crate::settings_transfer::from_portable(text, &self.places.profile));
            return (path.is_absolute() && !path.exists()).then_some(Why::Missing);
        }
        None
    }

    fn refuses_picture(&self, name: &str, value: &Value) -> Option<Why> {
        if value.is_null() || value.as_str() == Some("") {
            return None;
        }
        if let Some(inside) = value.get("theme").and_then(Value::as_str) {
            return match self.theme {
                _ if crate::theme_bundle::member_limit(inside).is_none() => Some(Why::BadValue),
                ThemeHere::None | ThemeHere::Absent => Some(Why::Missing),
                ThemeHere::Same(folder) => (!self.places.themes.join(folder).join(inside).is_file()).then_some(Why::Missing),
                ThemeHere::Differs | ThemeHere::New => None,
            };
        }
        match value.get("picture").and_then(Value::as_str) {
            // (a path in a stranger's file)
            None => Some(Why::BadValue),
            Some(member) => match files::picture(self.file, name, member) {
                Ok(_) => None,
                Err(files::PictureError::Missing) => Some(Why::Missing),
                Err(files::PictureError::Bad) => Some(Why::BadValue),
            },
        }
    }
}

/// The changes whose value this version cannot read. All at once first: nearly every preset is whole, and one try costs a read of
/// every setting.
fn unreadable(plan: &Plan, s: &Settings, look: &LookSettings) -> Vec<String> {
    // (a picture is a path by the time it is set)
    let value = |c: &preset::Change| if is_picture(&c.name) && c.to.is_object() { json!("x") } else { c.to.clone() };
    let all: Vec<(String, Value)> = plan.changes.iter().map(|c| (c.name.clone(), value(c))).collect();
    if with_values(s, look, &all).is_ok() {
        return Vec::new();
    }
    all.into_iter().filter(|one| with_values(s, look, std::slice::from_ref(one)).is_err()).map(|(n, _)| n).collect()
}

/// The changes that leave their setting as it is. A settings file leaves some values out at their default, so such a value named in
/// a preset, as in one written by hand, is not the text that is here and yet the same.
fn no_change(plan: &Plan, s: &Settings, look: &LookSettings) -> BTreeSet<String> {
    // (a picture and a theme are more than their value: what is the same of them was found before)
    let values: Vec<(String, Value)> = plan.changes.iter().filter(|c| c.name != THEME && !is_picture(&c.name)).map(|c| (c.name.clone(), c.to.clone())).collect();
    let tables = |s: &Settings, look: &LookSettings| Some((toml::Table::try_from(s).ok()?, toml::Table::try_from(look).ok()?));
    let after = with_values(s, look, &values).ok().and_then(|(s, look)| tables(&s, &look));
    let (Some(now), Some(after)) = (tables(s, look), after) else { return BTreeSet::new() };
    let same = |n: &str| if is_look(n) { now.1.get(n) == after.1.get(n) } else { now.0.get(n) == after.0.get(n) };
    values.into_iter().map(|(n, _)| n).filter(|n| same(n)).collect()
}

/// `s` and `look` with `values` in them and everything else as it is.
fn with_values(s: &Settings, look: &LookSettings, values: &[(String, Value)]) -> Result<(Settings, LookSettings)> {
    let mut settings = toml::Table::try_from(s)?;
    let mut look = toml::Table::try_from(look)?;
    for (name, value) in values {
        let table = if is_look(name) { &mut look } else { &mut settings };
        if value.is_null() {
            // (no value of its own: the key goes)
            table.remove(name);
        } else {
            table.insert(name.clone(), to_toml(value).with_context(|| format!("{name}: no value a settings file can hold"))?);
        }
    }
    Ok((toml::Value::Table(settings).try_into()?, toml::Value::Table(look).try_into()?))
}

/// What the user chose on the summary page.
pub(crate) struct Choice {
    pub parts: Vec<Part>,
    /// Keep this device's theme where the preset's has the same name and is another ([`ThemeHere::Differs`]).
    pub keep_theme: bool,
    /// Take [`Review::weaker`] too.
    pub weaken: bool,
    /// The size the windows' text has now, where the text is to stay as it is: the preset's size and its theme's are left out.
    pub own_text: Option<u16>,
}

/// A preset ready to be put on: its theme and pictures are on this device.
#[derive(Debug)]
pub(crate) struct Ready {
    values: Vec<(String, Value)>,
    /// `Some` when the theme is one of the values: the look under it, if it sets one.
    under: Option<Option<Appearance>>,
    active: Option<ActivePreset>,
}

/// Brings what the preset needs onto this device (its theme, its pictures) and works out the values to set. No setting changes yet.
/// Not on the interface thread.
pub(crate) fn prepare(r: &Review, choice: &Choice, places: &Places) -> Result<Ready> {
    let left = r.plan.left_names();
    let guarded: &[&str] = if choice.weaken { &[] } else { &r.weaker };
    let mut values: Vec<(String, Value)> = r
        .preset
        .values()
        .into_iter()
        .filter(|(n, _)| !left.contains(n) && !guarded.contains(&n.as_str()) && part_named(n).is_some_and(|p| choice.parts.contains(&p)))
        .filter_map(|(n, v)| if let Read::Value(v) = v { Some((n, v)) } else { None })
        .collect();
    let own_text = choice.own_text.filter(|_| choice.parts.contains(&Part::Look));
    if let Some(size) = own_text {
        values.retain(|(n, _)| !TEXT.contains(&n.as_str()));
        values.extend([("text_percent".to_string(), json!(size)), ("own_text_size".to_string(), json!(true))]);
    }
    let named = values.iter().find(|(n, _)| n == THEME).map(|(_, v)| v.as_str().unwrap_or_default().to_string());
    let keeps = choice.keep_theme && r.theme == ThemeHere::Differs;
    let folder = match (&r.theme, named.clone().unwrap_or_default()) {
        (_, name) if name.is_empty() => name,
        // (what this program wrote down here is what was: the folder's name as it stood)
        (_, name) if r.ours || keeps => name,
        (ThemeHere::Same(folder), _) => folder.clone(),
        (ThemeHere::Differs | ThemeHere::New, name) => files::install_theme(&r.file, &places.themes, &name)?,
        (ThemeHere::None | ThemeHere::Absent, _) => String::new(),
    };
    for (name, value) in &mut values {
        *value = if name == THEME { folder.clone().into() } else { resolved(name, value.take(), &folder, r, places)? };
    }
    let under = named.map(|_| under_theme(&r.preset, &|v| resolved(BACKGROUND, v, &folder, r, places)));
    let active = if r.ours {
        r.preset.more.get("active").and_then(|v| serde_json::from_value(v.clone()).ok())
    } else {
        let not_taken = Part::ALL.iter().filter(|p| r.preset.parts.contains_key(p.key()) && !choice.parts.contains(p)).map(|p| p.key());
        let without = not_taken.chain(keeps.then_some(THEME)).chain(guarded.iter().copied()).chain(own_text.iter().flat_map(|_| TEXT)).map(str::to_string).collect();
        Some(ActivePreset { id: r.preset.id.clone(), since: chrono::Utc::now().timestamp_millis(), without })
    };
    Ok(Ready { values, under, active })
}

/// A value as the settings hold it: pictures as the paths they have on this device, folders under this device's profile.
fn resolved(name: &str, mut value: Value, theme: &str, r: &Review, places: &Places) -> Result<Value> {
    if !is_picture(name) {
        map_texts(&mut value, &|s| crate::settings_transfer::from_portable(s, &places.profile));
        return Ok(value);
    }
    let path = if let Some(p) = value.get("path").filter(|_| r.ours) {
        return Ok(p.clone());
    } else if let Some(inside) = value.get("theme").and_then(Value::as_str) {
        // (the theme kept in the place of the preset's may have no such picture)
        Some(places.themes.join(theme).join(inside)).filter(|p| !theme.is_empty() && crate::theme_bundle::member_limit(inside).is_some() && p.is_file())
    } else if let Some(member) = value.get("picture").and_then(Value::as_str) {
        let bytes = files::picture(&r.file, name, member).map_err(|_| anyhow::anyhow!("{name}: the picture cannot be read"))?;
        Some(files::keep_picture(&places.pictures(), member, &bytes)?)
    } else if value.as_str().is_some_and(|s| !s.is_empty()) {
        anyhow::bail!("{name}: a path in a preset");
    } else {
        return Ok(value);
    };
    Ok(match path {
        Some(p) => p.to_string_lossy().into_owned().into(),
        // (each setting writes "none" its own way)
        None if name == "dock_start_icon" => json!(""),
        None => Value::Null,
    })
}

/// The look the preset's theme had put away. One field that cannot be read, or that a later version added, costs that field.
fn under_theme(p: &Preset, picture: &dyn Fn(Value) -> Result<Value>) -> Option<Appearance> {
    let read = |values: Values| serde_json::from_value::<Appearance>(Value::Object(values)).ok();
    let mut good = Values::new();
    for (name, value) in p.under_theme.as_ref()? {
        // (a picture that is not there leaves none: it is not seen before the theme is taken off)
        let value = if name == BACKGROUND { picture(value.clone()).unwrap_or(Value::Null) } else { value.clone() };
        if fits(name, &value) && read([(name.clone(), value.clone())].into_iter().collect()).is_some() {
            good.insert(name.clone(), value);
        }
    }
    read(good)
}

/// Puts a prepared preset into the settings: all of it, or nothing and the reason.
pub(crate) fn put(ready: &Ready, s: &mut Settings, look: &mut LookSettings) -> Result<()> {
    let mut start = s.clone();
    if ready.under.is_some() {
        // the theme on now gives back what it put away, so that nothing of it is left where the preset says nothing
        crate::theme_bundle::switch(&mut start, String::new(), None);
    }
    let (mut next, next_look) = with_values(&start, look, &ready.values)?;
    if let Some(under) = &ready.under {
        next.before_bundle = under.clone();
    }
    next.preset_active = ready.active.clone();
    (*s, *look) = (next, next_look);
    Ok(())
}

/// A preset that was written, and what of it could not be taken along: the settings whose picture stayed behind, and the theme's
/// files that no theme can hold.
pub(crate) struct Saved {
    pub file: PathBuf,
    pub id: String,
    pub settings_left_out: Vec<&'static str>,
    pub theme_files_left_out: Vec<String>,
}

fn saved(d: Draft, file: PathBuf, theme: files::ThemeFrom) -> Result<Saved> {
    let theme_files_left_out = files::write(&file, &d.preset, &d.pictures, theme)?;
    Ok(Saved { file, id: d.preset.id, settings_left_out: d.left_out, theme_files_left_out })
}

/// Saves the settings as they are as a new preset in the folder `dir`. Not on the interface thread.
pub(crate) fn save_new(dir: &Path, label: &Label, parts: &[Part], s: &Settings, look: &LookSettings, places: &Places) -> Result<Saved> {
    std::fs::create_dir_all(dir)?;
    let d = draft(label, parts, s, look, places);
    let file = files::place(dir, &label.name, &d.preset.id);
    saved(d, file, files::ThemeFrom::Folder(&places.themes))
}

/// Saves the settings as they are over the preset that was looked at, in its file. Not on the interface thread.
pub(crate) fn save_again(r: &Review, label: &Label, s: &Settings, look: &LookSettings, places: &Places) -> Result<Saved> {
    let picture = |member: &str| {
        let setting = PICTURES.iter().map(|p| p.0).find(|p| member.strip_prefix("under_").unwrap_or(member).starts_with(p))?;
        files::picture(&r.file, setting, member).ok()
    };
    let d = redraft(&r.preset, &r.plan, label, s, look, places, picture);
    // (a theme this device could not take is still the preset's: its files go from the old file into the new one)
    let kept = !r.preset.parts.contains_key(Part::Look.key()) || r.plan.left_names().contains(THEME);
    saved(d, r.file.clone(), if kept { files::ThemeFrom::File(&r.file) } else { files::ThemeFrom::Folder(&places.themes) })
}

/// Keeps a preset that was opened from elsewhere among the user's own, and says under which id `ready` leaves it on. One the user
/// has is never written over: someone given a copy may send it back changed, and that is another preset. Not on the interface thread.
pub(crate) fn adopt(r: &Review, ready: &mut Ready, places: &Places) -> Result<()> {
    if r.ours || r.saved_here(places) {
        return Ok(());
    }
    // (as it is in the file: `r.preset` has this device's own entries where the file says nothing)
    let mut mine = files::read(&r.file).map_err(|t| anyhow::anyhow!("{t:?}"))?;
    let had = files::list(&places.presets)?.into_iter().find_map(|(_, p)| p.ok().filter(|p| p.id == mine.id));
    if had.as_ref() == Some(&mine) {
        return Ok(());
    }
    if had.is_some() || mine.id.is_empty() {
        mine.id = files::new_id();
    }
    std::fs::create_dir_all(&places.presets)?;
    files::copy(&r.file, &files::place(&places.presets, &mine.name, &mine.id), &mine)?;
    if let Some(active) = &mut ready.active {
        active.id = mine.id;
    }
    Ok(())
}

/// Writes the preset `file` to `to` for someone else: only `parts`, and without this device's name. Not on the interface thread.
pub(crate) fn share(file: &Path, to: &Path, parts: &[Part]) -> Result<()> {
    let preset = files::read(file).map_err(|t| anyhow::anyhow!("{t:?}"))?;
    let without: Vec<Part> = Part::ALL.into_iter().filter(|p| !parts.contains(p)).collect();
    files::copy(file, to, &preset.to_share(&without))
}

/// How many of the presets made by themselves before another was put on are kept, the newest: as many as Settings keeps of its last
/// changes (`settings_overview`). Someone who goes between two presets every day would fill the folder without end.
const BEFORE_KEPT: usize = 20;

/// Removes the oldest of `before\` over [`BEFORE_KEPT`]. Only files this program named: anything else in the folder is the user's.
fn forget_old(dir: &Path, new: &Path) {
    let ours = |p: &Path| p.extension().is_some_and(|e| e == files::EXT) && p.file_stem().and_then(|n| n.to_str()).is_some_and(|n| n.len() == 32 && n.bytes().all(|b| b.is_ascii_hexdigit()));
    let mut old: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| ours(&e.path()) && e.path() != new).collect();
    old.sort_by_key(|e| std::cmp::Reverse(e.metadata().and_then(|m| m.modified()).ok()));
    for e in old.into_iter().skip(BEFORE_KEPT - 1) {
        if let Err(err) = std::fs::remove_file(e.path()) {
            log::warn!("presets: {} could not be removed: {err}", e.path().display());
        }
    }
}

/// Saves the settings as they are, to go back to ("Before: Studio"), and says where. The oldest of these go ([`BEFORE_KEPT`]). Not on
/// the interface thread.
pub(crate) fn save_before(name: String, colors: Vec<String>, s: &Settings, look: &LookSettings, places: &Places) -> Result<PathBuf> {
    let mut d = draft_as(&Label { name, device: String::new(), colors }, &Part::ALL, s, look, places, Pictures::Paths);
    // (which preset was on is a part of what was)
    d.preset.more.insert("active".into(), serde_json::to_value(&s.preset_active)?);
    let dir = places.before();
    std::fs::create_dir_all(&dir)?;
    let file = dir.join(format!("{}.{}", d.preset.id, files::EXT));
    files::write(&file, &d.preset, &d.pictures, files::ThemeFrom::Nowhere)?;
    forget_old(&dir, &file);
    Ok(file)
}

/// The settings of the preset that is on (`r`, looked at now) that were changed since. What was not taken from it on purpose is no
/// change.
pub(crate) fn changed_since(r: &Review, active: &ActivePreset) -> Vec<String> {
    let kept_out = |c: &preset::Change| active.without.iter().any(|w| *w == c.name || w == c.part.key());
    r.plan.changes.iter().filter(|c| !kept_out(c)).map(|c| c.name.clone()).collect()
}
