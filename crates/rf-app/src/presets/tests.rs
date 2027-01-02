use super::files::{ThemeFrom, Trouble};
use super::*;
use rf_core::preset::{GONE, RENAMED, names_ever};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;

/// A device of its own in the temp folder: nothing here reads the user's settings, themes or presets.
fn device(name: &str) -> (PathBuf, Places) {
    let d = std::env::temp_dir().join(format!("rf-presets-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    let at = |n: &str| d.join(n);
    let places = Places { themes: at("themes"), icon_packs: at("icon-themes"), presets: at("presets"), profile: at("profile").to_string_lossy().into_owned() };
    (d, places)
}

fn label(name: &str) -> Label {
    Label { name: name.into(), device: "STUDIO".into(), colors: Vec::new() }
}

fn png() -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(3, 2).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn theme(places: &Places, name: &str, text: &str) {
    let dir = places.themes.join(name);
    fs::create_dir_all(dir.join("icons")).unwrap();
    fs::write(dir.join("theme.toml"), text).unwrap();
    fs::write(dir.join("LICENSE"), "CC BY 4.0, someone").unwrap();
    fs::write(dir.join("background.png"), png()).unwrap();
}

/// Every setting a preset can hold, as the settings hold it.
fn held(s: &Settings, look: &LookSettings) -> BTreeMap<&'static str, Option<toml::Value>> {
    let (s, look) = (toml::Table::try_from(s).unwrap(), toml::Table::try_from(look).unwrap());
    names().map(|n| (n, s.get(n).or_else(|| look.get(n)).cloned())).collect()
}

/// Settings with every switch the other way round, and a value where the default has none.
fn all_changed() -> (Settings, LookSettings) {
    let flipped = |t: toml::Table| -> toml::Table { t.into_iter().map(|(k, v)| (k, if let toml::Value::Boolean(b) = v { (!b).into() } else { v })).collect() };
    let mut s: Settings = toml::Value::Table(flipped(toml::Table::try_from(Settings::default()).unwrap())).try_into().unwrap();
    let mut look: LookSettings = toml::Value::Table(flipped(toml::Table::try_from(LookSettings::default()).unwrap())).try_into().unwrap();
    s.text_percent = 112;
    s.tint = Some(0x102030);
    s.font = Some("Inter".into());
    s.background_opacity = 0.35;
    s.pinned = Some(vec![r"C:\Work".into()]);
    s.sidebar_hidden = vec!["tags".into()];
    s.dock_ignored_apps = "a.exe".into();
    look.look_backdrop_color = Some(0x445566);
    look.look_text_font_size = 17.5;
    (s, look)
}

fn all(keep_theme: bool) -> Choice {
    Choice { parts: Part::ALL.to_vec(), keep_theme, weaken: true, own_text: None }
}

fn seen(file: &Path, s: &Settings, look: &LookSettings, places: &Places) -> Review {
    review(file, s, look, places).unwrap()
}

fn why(r: &Review, name: &str) -> Option<Why> {
    r.plan.left.iter().find(|l| l.name == name).map(|l| l.why)
}

/// A preset file written by hand.
fn by_hand(file: &Path, json: Value, more: &[(&str, &[u8])]) {
    let mut zip = rf_archive::ZipWriter::new(fs::File::create(file).unwrap());
    let options = rf_archive::SimpleFileOptions::default();
    zip.start_file("preset.json", options).unwrap();
    zip.write_all(json.to_string().as_bytes()).unwrap();
    for (name, bytes) in more {
        zip.start_file(*name, options).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
}

fn stranger(parts: Value) -> Value {
    json!({ "format": 1, "reads_from": 1, "id": "x", "name": "Theirs", "made_on": System::here().key(), "parts": parts })
}

#[test]
fn every_setting_has_one_part_or_none() {
    use crate::settings_reset::{KEEP_ALWAYS, KEEP_PRIVATE, LOOK_FIELDS_ON, LOOK_KEEP};
    use crate::settings_transfer::{FOLDER_KEYS, PRIVATE_KEYS, PROGRAM_KEYS};
    let fields = crate::settings_spec::struct_fields();
    let look = toml::Table::try_from(LookSettings { look_backdrop_color: Some(1), ..Default::default() }).unwrap();
    let on_pages: Vec<&str> = LOOK_FIELDS_ON.iter().flat_map(|(_, f)| f.iter().copied()).collect();
    for f in look.keys() {
        assert!(!fields.contains(&f.as_str()), "{f} is in both settings files: a preset tells settings by their names alone");
        assert!(on_pages.contains(&f.as_str()) != LOOK_KEEP.contains(&f.as_str()), "{f}");
        assert_eq!(home(f) == Home::Never, LOOK_KEEP.contains(&f.as_str()), "{f}");
    }
    for f in &fields {
        assert_ne!(home(f), Home::Unknown, "{f}");
    }
    // what an export keeps to itself, and what no reset touches, is in no preset; but the folders and projects are the user's to take
    for f in PRIVATE_KEYS.iter().chain(KEEP_ALWAYS) {
        assert_eq!(home(f), Home::Never, "{f} would leave this device in a preset");
    }
    for f in KEEP_PRIVATE {
        assert!(matches!(home(f), Home::Never | Home::Part(Part::Personal)), "{f} would leave this device in a preset");
    }
    // what an import asks about is never taken from a preset unasked
    for f in PROGRAM_KEYS.iter().chain(FOLDER_KEYS).chain(&["beta_updates"]).filter(|f| **f != THEME && !is_picture(f)) {
        assert!(matches!(home(f), Home::Part(p) if !p.by_default()), "{f} starts a program, names a place or opens this device: it belongs in a part that is not taken by default");
    }
    // the hand-written lists name settings, once each
    let listed: Vec<&str> = ELSEWHERE.iter().flat_map(|(_, f)| f.iter().copied()).chain(NEVER.iter().copied()).chain(PICTURES.iter().map(|p| p.0)).collect();
    for f in listed.iter().copied().chain(PATHS.iter().copied()) {
        assert!(fields.contains(&f) || look.contains_key(f), "{f} is no setting (renamed?)");
    }
    assert_eq!(listed.iter().collect::<BTreeSet<_>>().len(), listed.len());
}

/// The promise to old files: a name a preset ever carried still means something. A new setting is never an error: whoever adds one has
/// nothing to do here.
#[test]
fn a_setting_is_not_renamed_or_removed_without_a_word_to_old_presets() {
    let ever: BTreeSet<&str> = names_ever().collect();
    let now: BTreeSet<&str> = names().collect();
    let new: Vec<_> = now.difference(&ever).collect();
    if !new.is_empty() {
        println!("not in crates/rf-core/src/preset_names.txt yet: {new:?}. This adds them: cargo test -p rf-app --lib -- --ignored write_the_names_of_new_settings");
    }
    let lost: Vec<_> = ever.difference(&now).filter(|n| !RENAMED.iter().any(|r| r.from == **n) && !GONE.iter().any(|g| g.0 == **n)).collect();
    assert!(lost.is_empty(), "settings that saved presets hold are gone: name each in RENAMED (it has another name now) or GONE (it was removed) in crates/rf-core/src/preset.rs, and leave preset_names.txt as it is: {lost:?}");
    for r in RENAMED {
        assert!(now.contains(r.to), "{} was renamed to {}, which is no setting", r.from, r.to);
    }
}

/// No test: it adds the settings made since to `preset_names.txt`.
#[test]
#[ignore = "writes crates/rf-core/src/preset_names.txt"]
fn write_the_names_of_new_settings() {
    let all: BTreeSet<&str> = names_ever().chain(names()).collect();
    let text = all.into_iter().collect::<Vec<_>>().join("\n") + "\n";
    fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/../rf-core/src/preset_names.txt"), text).unwrap();
}

fn has_number(v: &Value) -> bool {
    match v {
        Value::Number(_) => true,
        Value::Array(a) => a.iter().any(has_number),
        Value::Object(o) => o.values().any(has_number),
        _ => false,
    }
}

/// Every number a preset can carry, set to what no page offers: it is refused, or what is set is within its range.
#[test]
fn absurd_numbers_do_not_reach_the_settings() {
    let (d, a) = device("numbers");
    let plain = (Settings::default(), LookSettings::default());
    let changed = all_changed();
    let json_of = |(s, look): &(Settings, LookSettings)| -> BTreeMap<&'static str, Value> { held(s, look).into_iter().map(|(n, v)| (n, v.as_ref().map_or(Value::Null, to_json))).collect() };
    let (defaults, others) = (json_of(&plain), json_of(&changed));
    let listed: Vec<&str> = RANGES.iter().flat_map(|r| r.2.iter().copied()).collect();
    assert_eq!(listed.iter().collect::<BTreeSet<_>>().len(), listed.len());
    let ever: BTreeSet<&str> = names_ever().collect();
    // which settings are numbers is asked of the settings: one that takes a 7 and keeps a number
    let single: Vec<&str> = names()
        .filter(|n| with_values(&plain.0, &plain.1, &[(n.to_string(), json!(7))]).is_ok_and(|now| has_number(&json_of(&now)[n])))
        .collect();
    assert!(single.len() > 50 && single.contains(&"text_percent") && single.contains(&"look_text_font_size"), "{single:?}");
    for n in names() {
        // (a setting that is not in the list of names yet fails nothing, as in the test of the names)
        if single.contains(&n) || has_number(&defaults[n]) || has_number(&others[n]) {
            assert!(listed.contains(&n) || !ever.contains(n), "{n} is a number: name it in RANGES, with the least and the most a file from someone else may set");
        }
        assert!(fits(n, &defaults[n]) && fits(n, &others[n]), "{n}: its own value is out of its range");
    }
    for n in &listed {
        assert!(part_named(n).is_some(), "{n} is in RANGES and in no preset");
    }

    let file = d.join("absurd.rfpreset");
    for x in [json!(-1), json!(0), json!(1), json!(255), json!(60_000), json!(1e6), json!(1e300), json!(i64::MAX), json!(u64::MAX)] {
        let mut look_part: Values = single.iter().map(|n| (n.to_string(), x.clone())).collect();
        look_part.insert("columns".into(), json!({ "widths": [x, x, x, x], "name_width": x }));
        look_part.insert("archive_choices".into(), json!({ "level": x, "part": x }));
        look_part.insert("convert_defaults".into(), json!({ "picture:JPEG": [x, x] }));
        look_part.insert("projects".into(), json!([{ "name": "P", "color": x }]));
        let mut whole = stranger(json!({ "look": look_part }));
        whole["under_theme"] = json!({ "background_opacity": x });
        by_hand(&file, whole, &[]);
        let r = seen(&file, &plain.0, &plain.1, &a);
        let (mut s, mut look) = plain.clone();
        put(&prepare(&r, &all(false), &a).unwrap(), &mut s, &mut look).unwrap();
        for (n, v) in json_of(&(s, look)) {
            assert!(fits(n, &v), "{n} became {v} from {x}");
        }
        // (told with its reason, not left out without a word)
        for n in ["text_percent", "sidebar_width", "command_bar_height", "columns", "background_opacity"] {
            assert_eq!(why(&r, n) == Some(Why::BadValue), !fits(n, &x), "{n} = {x}");
        }
    }
    for (n, x) in [("text_percent", json!(60_000)), ("sidebar_width", json!(1e6)), ("command_bar_height", json!(255)), ("columns", json!({ "widths": [150, 65_535, 150, 100] }))] {
        assert!(!fits(n, &x), "{n} = {x}");
    }
    assert!(fits("command_bar_height", &json!(0)) && fits("command_bar_height", &json!(36)) && !fits("command_bar_height", &json!(1)));
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn the_shaken_pointer_grows_only_as_far_as_the_page_offers() {
    let (d, a) = device("shake");
    let (plain, look) = (Settings::default(), LookSettings::default());
    let file = d.join("shake.rfpreset");
    for (x, taken) in [(0, false), (34, false), (35, true), (50, true), (80, true), (81, false), (255, false)] {
        by_hand(&file, stranger(json!({ "keys": { "cursor_shake_size": x } })), &[]);
        let r = seen(&file, &plain, &look, &a);
        assert_eq!(why(&r, "cursor_shake_size"), (!taken).then_some(Why::BadValue), "{x}");
        let (mut s, mut l) = (plain.clone(), look.clone());
        put(&prepare(&r, &all(false), &a).unwrap(), &mut s, &mut l).unwrap();
        assert_eq!(s.cursor_shake_size, if taken { x } else { plain.cursor_shake_size }, "{x}");
    }
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn what_protects_less_is_named_and_taken_only_on_purpose() {
    let (d, a) = device("guards");
    let look = LookSettings::default();
    let safe = Settings { confirm_delete: DeletePref::Always, tc_confirm_ops: true, copy_verify: crate::settings::CopyVerify::Full, delete_to_bin: true, warn_extension_change: true, ..Default::default() };
    let bold = Settings {
        confirm_delete: DeletePref::Never,
        delete_to_bin: false,
        warn_extension_change: false,
        recycle_after_extract: true,
        extract_taken: ExtractTaken::Replace,
        conflict_primary: ConflictPrimary::Replace,
        dock_power_skip_confirmation: true,
        dock_middle_click_end_task: true,
        usb_stop_hotkey: true,
        show_hidden: !safe.show_hidden,
        ..Default::default()
    };
    let all_guards: Vec<&str> = GUARDS.iter().map(|g| g.0).collect();
    for n in &all_guards {
        assert!(part_named(n).is_some(), "{n} is in no preset");
    }
    let to_bold = save_new(&a.presets, &label("Bold"), &Part::ALL, &bold, &look, &a).unwrap().file;
    let to_safe = save_new(&a.presets, &label("Safe"), &Part::ALL, &safe, &look, &a).unwrap().file;
    let r = seen(&to_bold, &safe, &look, &a);
    assert_eq!(r.weaker, all_guards);
    assert!(r.saved_here(&a));
    assert!(seen(&to_safe, &bold, &look, &a).weaker.is_empty(), "more protection is not asked about");

    // not ticked: they stay, the rest is taken, and the preset is on without a change
    let (mut s, mut l) = (safe.clone(), look.clone());
    put(&prepare(&r, &Choice { parts: Part::ALL.to_vec(), keep_theme: false, weaken: false, own_text: None }, &a).unwrap(), &mut s, &mut l).unwrap();
    assert!(GUARDS.iter().all(|(_, protects)| protects(&s) == protects(&safe)));
    assert_eq!(s.show_hidden, bold.show_hidden);
    assert!(changed_since(&seen(&to_bold, &s, &l, &a), s.preset_active.as_ref().unwrap()).is_empty());
    // ticked: all of it
    let (mut s, mut l) = (safe.clone(), look.clone());
    put(&prepare(&r, &all(false), &a).unwrap(), &mut s, &mut l).unwrap();
    assert_eq!(held(&s, &l), held(&bold, &look));
    // from anywhere else it is a file someone sent
    let moved = d.join("sent.rfpreset");
    fs::copy(&to_bold, &moved).unwrap();
    assert!(!seen(&moved, &safe, &look, &a).saved_here(&a));
    // going back is exact, whatever it protects
    let back = save_before("Before".into(), Vec::new(), &bold, &look, &a).unwrap();
    let (mut s, mut l) = (safe.clone(), look.clone());
    put(&prepare(&seen(&back, &s, &l, &a), &Choice { parts: Part::ALL.to_vec(), keep_theme: false, weaken: false, own_text: None }, &a).unwrap(), &mut s, &mut l).unwrap();
    assert_eq!(held(&s, &l), held(&bold, &look));
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn only_the_newest_of_the_presets_made_by_themselves_are_kept() {
    let (d, a) = device("before");
    let (s, look) = (Settings::default(), LookSettings::default());
    fs::create_dir_all(a.before()).unwrap();
    let theirs = a.before().join("My own.rfpreset");
    fs::write(&theirs, "x").unwrap();
    let made: Vec<PathBuf> = (0..BEFORE_KEPT + 3).map(|i| save_before(format!("{i}"), Vec::new(), &s, &look, &a).unwrap()).collect();
    assert!(made[..3].iter().all(|f| !f.exists()) && made[3..].iter().all(|f| f.exists()));
    assert!(theirs.exists(), "a file this program did not make stays");
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn a_preset_brings_the_same_settings_to_another_device() {
    let (d, a) = device("travel-a");
    let (e, b) = device("travel-b");
    let changed = all_changed();
    let plain = (Settings::default(), LookSettings::default());
    // both ways: the second one sets back to "no value" what the first had given one
    for (i, (from, to)) in [(&changed, &plain), (&plain, &changed)].into_iter().enumerate() {
        let saved = save_new(&a.presets, &label(&format!("P{i}")), &Part::ALL, &from.0, &from.1, &a).unwrap();
        let r = seen(&saved.file, &to.0, &to.1, &b);
        assert_eq!(r.plan.left, [], "nothing is left on a device of the same kind");
        assert!(r.plan.changes.len() > 200);
        let (mut s, mut look) = to.clone();
        put(&prepare(&r, &all(false), &b).unwrap(), &mut s, &mut look).unwrap();
        assert_eq!(held(&s, &look), held(&from.0, &from.1));
        // what is on now is the preset, and one change shows as one
        let active = s.preset_active.clone().unwrap();
        assert_eq!(active.id, saved.id);
        assert!((chrono::Utc::now().timestamp_millis() - active.since).abs() < 600_000);
        assert!(changed_since(&seen(&saved.file, &s, &look, &b), &active).is_empty());
        s.show_hidden = !s.show_hidden;
        assert_eq!(changed_since(&seen(&saved.file, &s, &look, &b), &active), ["show_hidden"]);
    }
    fs::remove_dir_all(d).unwrap();
    fs::remove_dir_all(e).unwrap();
}

#[test]
fn a_default_that_is_named_changes_nothing() {
    let (d, a) = device("named");
    let (s, look) = (Settings::default(), LookSettings::default());
    let file = d.join("named.rfpreset");
    by_hand(&file, stranger(json!({ "look": { "text_percent": 100, "sidebar_text_percent": 0, "toolbar_order": [], "show_scrollbar": s.show_scrollbar } })), &[]);
    assert_eq!(seen(&file, &s, &look, &a).plan.changes, []);
    // and it is one where the setting is not at its default
    let larger = Settings { text_percent: 125, ..Default::default() };
    let r = seen(&file, &larger, &look, &a);
    assert_eq!(r.plan.changes.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["text_percent"]);
    let (mut s, mut l) = (larger, look);
    put(&prepare(&r, &all(false), &a).unwrap(), &mut s, &mut l).unwrap();
    assert_eq!(s.text_percent, 100);
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn a_preset_touches_only_the_parts_taken() {
    let (d, a) = device("parts");
    let (from, from_look) = all_changed();
    let file = save_new(&a.presets, &label("P"), &Part::ALL, &from, &from_look, &a).unwrap().file;
    let plain = (Settings { starts: 7, search_history: vec!["mine".into()], ..Default::default() }, LookSettings::default());
    let r = seen(&file, &plain.0, &plain.1, &a);
    for part in Part::ALL {
        let (mut s, mut look) = plain.clone();
        put(&prepare(&r, &Choice { parts: vec![part], keep_theme: false, weaken: true, own_text: None }, &a).unwrap(), &mut s, &mut look).unwrap();
        let (now, before, theirs) = (held(&s, &look), held(&plain.0, &plain.1), held(&from, &from_look));
        for n in names() {
            let wanted = if part_named(n) == Some(part) { &theirs[n] } else { &before[n] };
            assert_eq!(&now[n], wanted, "{n} with only {part:?} taken");
        }
        assert_eq!((s.starts, s.search_history.len()), (7, 1));
        // the parts left on purpose are no change to the preset
        assert!(changed_since(&seen(&file, &s, &look, &a), s.preset_active.as_ref().unwrap()).is_empty());
    }
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn going_back_gives_exactly_what_was() {
    let (d, a) = device("undo");
    theme(&a, "Old", "[dark]\naccent = '#abcdef'");
    theme(&a, "Ink", "[dark]\naccent = '#123456'");
    let (mut s, mut look) = all_changed();
    // a theme that set a picture of its own, over a picture of the user's that a preset could not carry
    s.background_image = Some(d.join("gone.tiff"));
    s.app_icon = Some(r"C:\Windows\System32\shell32.dll".into());
    let next = Appearance { background_image: Some(a.themes.join("Old").join("background.png")), background_opacity: Some(0.2), ..Default::default() };
    crate::theme_bundle::switch(&mut s, "Old".into(), Some(next));
    s.preset_active = Some(ActivePreset { id: "earlier".into(), since: 5, without: vec!["dock".into()] });
    for (theme, active) in [("Ink", s.preset_active.clone()), ("", None)] {
        s.preset_active = active;
        let other = Settings { theme_folder: theme.into(), ..Default::default() };
        let file = save_new(&a.presets, &label("Other"), &Part::ALL, &other, &LookSettings::default(), &a).unwrap().file;
        let was = (toml::Table::try_from(&s).unwrap(), look.clone());
        let back = save_before("Before: Other".into(), Vec::new(), &s, &look, &a).unwrap();
        let r = seen(&file, &s, &look, &a);
        put(&prepare(&r, &all(false), &a).unwrap(), &mut s, &mut look).unwrap();
        assert_eq!(s.theme_folder, theme);
        assert!(s.before_bundle.is_none() && s.background_image.is_none());
        let r = seen(&back, &s, &look, &a);
        put(&prepare(&r, &all(false), &a).unwrap(), &mut s, &mut look).unwrap();
        assert_eq!((toml::Table::try_from(&s).unwrap(), look.clone()), was);
    }
    // the same file anywhere else is a stranger's: its paths are not taken
    let moved = d.join("moved.rfpreset");
    fs::copy(fs::read_dir(a.before()).unwrap().flatten().next().unwrap().path(), &moved).unwrap();
    let r = seen(&moved, &Settings::default(), &look, &a);
    assert_eq!(why(&r, BACKGROUND), Some(Why::BadValue));
    assert_eq!(why(&r, "app_icon"), Some(Why::BadValue));
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn the_theme_comes_along_and_never_over_another() {
    let (d, a) = device("theme-a");
    theme(&a, "Ink", "text_percent = 80\n[dark]\naccent = '#123456'");
    let mut s = Settings { background_opacity: 0.5, ..Default::default() };
    s.background_image = Some(d.join("mine.png"));
    fs::write(d.join("mine.png"), png()).unwrap();
    let next = Appearance { background_image: Some(a.themes.join("Ink").join("background.png")), background_opacity: Some(0.2), ..Default::default() };
    crate::theme_bundle::switch(&mut s, "Ink".into(), Some(next));
    let look = LookSettings::default();
    let file = save_new(&a.presets, &label("P"), &[Part::Look], &s, &look, &a).unwrap().file;

    let go = |places: &Places, keep: bool| {
        let r = seen(&file, &Settings::default(), &look, places);
        let (mut t, mut l) = (Settings::default(), look.clone());
        put(&prepare(&r, &all(keep), places).unwrap(), &mut t, &mut l).unwrap();
        (r.theme, t)
    };
    // not there: it is unpacked, licence and all, and what stood under it comes back when it is taken off
    let (e, b) = device("theme-b");
    let text = || seen(&file, &Settings::default(), &look, &b).text_sizes(&Settings::default(), false, &b).0;
    assert_eq!(text(), 80, "said before the theme is here");
    let (was, mut t) = go(&b, false);
    assert_eq!(text(), 80);
    assert_eq!((was, t.theme_folder.as_str()), (ThemeHere::New, "Ink"));
    assert_eq!(fs::read_to_string(b.themes.join("Ink/LICENSE")).unwrap(), "CC BY 4.0, someone");
    assert_eq!((t.background_image.clone(), t.background_opacity), (Some(b.themes.join("Ink").join("background.png")), 0.2));
    crate::theme_bundle::switch(&mut t, String::new(), None);
    assert_eq!(t.background_opacity, 0.5);
    assert_eq!(fs::read(t.background_image.unwrap()).unwrap(), png(), "the user's own picture, which came with the preset");

    // there already, also under another name: used as it is
    assert_eq!(go(&b, false).0, ThemeHere::Same("Ink".into()));
    fs::rename(b.themes.join("Ink"), b.themes.join("My ink")).unwrap();
    let (was, t) = go(&b, false);
    assert_eq!((was, t.theme_folder.as_str()), (ThemeHere::Same("My ink".into()), "My ink"));
    let r = seen(&file, &t, &look, &b);
    assert!(changed_since(&r, t.preset_active.as_ref().unwrap()).is_empty(), "the same theme under another name is no change");
    assert_eq!(fs::read_dir(&b.themes).unwrap().count(), 1);

    // another theme of that name: beside it, or this device's one when the user says so
    let (f, c) = device("theme-c");
    theme(&c, "Ink", "[dark]\naccent = '#ffffff'");
    let (was, t) = go(&c, true);
    assert_eq!((was, t.theme_folder.as_str()), (ThemeHere::Differs, "Ink"));
    assert!(changed_since(&seen(&file, &t, &look, &c), t.preset_active.as_ref().unwrap()).is_empty(), "kept on purpose");
    let (_, t) = go(&c, false);
    assert_eq!(t.theme_folder, "Ink (2)");
    assert!(fs::read_to_string(c.themes.join("Ink/theme.toml")).unwrap().contains("#ffffff"), "this device's theme is as it was");

    // named and nowhere: the theme on stays, the rest is taken
    let bare = d.join("bare.rfpreset");
    files::write(&bare, &files::read(&file).unwrap(), &[], ThemeFrom::Nowhere).unwrap();
    let (g, n) = device("theme-d");
    let mut t = Settings { theme_folder: "Here".into(), ..Default::default() };
    let r = seen(&bare, &t, &look, &n);
    assert_eq!((r.theme.clone(), why(&r, THEME), why(&r, BACKGROUND)), (ThemeHere::Absent, Some(Why::Missing), Some(Why::Missing)));
    put(&prepare(&r, &all(false), &n).unwrap(), &mut t, &mut look.clone()).unwrap();
    assert_eq!((t.theme_folder.as_str(), t.background_opacity), ("Here", 0.2));
    for d in [d, e, f, g] {
        fs::remove_dir_all(d).unwrap();
    }
}

#[test]
fn a_file_from_someone_else_changes_nothing_unasked() {
    let (d, a) = device("stranger");
    let file = d.join("theirs.rfpreset");
    let (plain, look) = (Settings::default(), LookSettings::default());
    // programs and places hidden among the colours, paths where a picture belongs, an address in a setting that has no use for one
    by_hand(
        &file,
        stranger(json!({
            "look": {
                "git_path": "\\\\host\\x.exe", "terminal_path": "C:\\nowhere\\x.exe", "terminal_arguments": "-c evil", "beta_updates": true, "ferry_enabled": true, "state_api": true,
                "background_image": "\\\\host\\share\\x.png", "app_icon": { "path": "C:\\x.ico" }, "dock_start_icon": { "picture": "../../x.png" },
                "font": "\\\\host\\share\\font", "icon_theme_pack": "..\\..\\x", "theme_folder": "..\\x",
                "search_history": ["theirs"], "ferry_inbox": "C:\\x", "preset_active": { "id": "y" },
                "text_percent": "large", "theme": "purple", "backdrop": 3, "tile_name_lines": -4, "show_hidden": true, "sidebar_text_percent": 1e300,
            },
        })),
        &[("../evil.txt", b"x"), ("pictures/run.exe", b"MZ"), ("settings.toml.lnk", b"x"), ("themes/../../out/theme.toml", b"x")],
    );
    let r = seen(&file, &plain, &look, &a);
    for (name, reason) in [
        (BACKGROUND, Why::BadValue), ("app_icon", Why::BadValue), ("dock_start_icon", Why::BadValue), ("font", Why::BadValue), ("icon_theme_pack", Why::Missing), (THEME, Why::Missing),
        ("terminal_path", Why::Missing), ("terminal_arguments", Why::Missing),
        ("text_percent", Why::BadValue), ("theme", Why::BadValue), ("backdrop", Why::BadValue), ("tile_name_lines", Why::BadValue), ("sidebar_text_percent", Why::BadValue),
    ] {
        assert_eq!(why(&r, name), Some(reason), "{name}");
    }
    assert!(!r.plan.changes.iter().any(|c| ["search_history", "ferry_inbox", "preset_active"].contains(&c.name.as_str())), "this device's own things are not even offered");
    let default: Vec<Part> = Part::ALL.into_iter().filter(|p| p.by_default()).collect();
    let (mut s, mut l) = (plain.clone(), look.clone());
    put(&prepare(&r, &Choice { parts: default, keep_theme: false, weaken: true, own_text: None }, &a).unwrap(), &mut s, &mut l).unwrap();
    assert!(s.show_hidden, "one bad value costs that value only");
    s.show_hidden = false;
    s.preset_active = None;
    assert_eq!(toml::Table::try_from(&s).unwrap(), toml::Table::try_from(&plain).unwrap());
    assert_eq!(l, look);
    let there: Vec<_> = fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(there, ["theirs.rfpreset"], "nothing was unpacked");

    // pictures that are none, too large, or another kind than they say
    let wide = {
        let mut b = png();
        b[16..20].copy_from_slice(&60_000u32.to_be_bytes());
        b
    };
    for (name, bytes) in [("background_image.png", b"MZ\x90".to_vec()), ("background_image.jpg", png()), ("background_image.png", wide), ("background_image.exe", png()), ("dock_start_icon.svg", vec![0xff; 40])] {
        let setting = name.split_once('.').unwrap().0;
        by_hand(&file, stranger(json!({ "look": { setting: { "picture": name } } })), &[(&format!("pictures/{name}"), &bytes)]);
        assert_eq!(why(&seen(&file, &plain, &look, &a), setting), Some(Why::BadValue), "{name}");
    }
    by_hand(&file, stranger(json!({ "look": { BACKGROUND: { "picture": "background_image.png" } } })), &[]);
    assert_eq!(why(&seen(&file, &plain, &look, &a), BACKGROUND), Some(Why::Missing));
    // a theme with a program in it is refused whole, and nothing of it stays
    by_hand(&file, stranger(json!({ "look": { "theme_folder": "Bad" } })), &[("themes/Bad/theme.toml", b"[dark]"), ("themes/Bad/run.exe", b"MZ")]);
    let r = seen(&file, &plain, &look, &a);
    assert_eq!(r.theme, ThemeHere::New);
    assert!(prepare(&r, &all(false), &a).is_err());
    assert_eq!(fs::read_dir(&a.themes).unwrap().count(), 0);
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn nothing_private_leaves_in_a_preset() {
    let (d, a) = device("private");
    let mut s = all_changed().0;
    let secret = || "SECRET".to_string();
    s.search_history = vec![secret()];
    s.dialog_folders = [(secret(), secret())].into();
    s.dialog_last_folders = [(secret(), secret())].into();
    (s.dock_weather_city, s.dock_calendar_url, s.ferry_name, s.ferry_inbox, s.hd_downloads) = (secret(), secret(), secret(), secret(), secret());
    s.window_display = Some((secret(), [1., 1.]));
    s.settings_recent = vec![(secret(), secret(), 1)];
    s.dismissed_update = Some(secret());
    s.pinned = Some(vec![Path::new(&a.profile).join("Projects")]);
    let saved = save_new(&a.presets, &label("P"), &Part::ALL, &s, &LookSettings::default(), &a).unwrap();
    let text = files::read(&saved.file).unwrap().text().unwrap();
    assert!(!text.contains("SECRET"), "{text}");
    assert!(!text.contains("rf-presets-private"), "a folder of the profile is written without the user's name");
    assert!(text.contains("%USERPROFILE%") && text.contains("STUDIO"));
    // what someone hides is among the folders and programs, for them and against them
    for n in ["hide_names", "hide_name_list"] {
        assert_eq!(part_named(n), Some(Part::Personal), "{n}");
    }
    // to someone else: no name of the device, only the parts chosen, and not which programs are on this device. What the file does not
    // say about their menu stays theirs.
    let hides = |names: &[&str], copy_path: bool| Settings { menu: crate::settings::MenuPrefs { hidden_commands: names.iter().map(|n| n.to_string()).collect(), copy_path, ..Default::default() }, ..Default::default() };
    let with_menu = save_new(&a.presets, &label("Menu"), &Part::ALL, &hides(&["my program"], false), &LookSettings::default(), &a).unwrap().file;
    assert!(files::read(&with_menu).unwrap().text().unwrap().contains("my program"), "the user's own devices get it");
    let out = d.join("menu.rfpreset");
    share(&with_menu, &out, &[Part::Keys]).unwrap();
    assert!(!files::read(&out).unwrap().text().unwrap().contains("my program"));
    let (mut t, mut l) = (hides(&["their program"], true), LookSettings::default());
    put(&prepare(&seen(&out, &t, &l, &a), &all(false), &a).unwrap(), &mut t, &mut l).unwrap();
    assert_eq!(t.menu, hides(&["their program"], false).menu);

    // the columns the same way: a file that speaks of some leaves the others and their widths, and a saved "none" is one
    let columns = |properties: &[&str], created: bool, name_width: u16| crate::settings::ColumnPrefs { properties: properties.iter().map(|n| n.to_string()).collect(), created, name_width, git: false, ..Default::default() };
    let mine = columns(&["System.Media.Duration:140"], false, 320);
    let some = d.join("some_columns.rfpreset");
    by_hand(&some, stranger(json!({ "files": { "columns": { "created": true } } })), &[]);
    let (mut t, mut l) = (Settings { columns: mine.clone(), ..Default::default() }, LookSettings::default());
    put(&prepare(&seen(&some, &t, &l, &a), &all(false), &a).unwrap(), &mut t, &mut l).unwrap();
    assert_eq!(t.columns, crate::settings::ColumnPrefs { created: true, ..mine.clone() });
    let bare = Settings { columns: columns(&[], false, 0), ..Default::default() };
    let bare = save_new(&a.presets, &label("Bare"), &Part::ALL, &bare, &LookSettings::default(), &a).unwrap().file;
    put(&prepare(&seen(&bare, &t, &l, &a), &all(false), &a).unwrap(), &mut t, &mut l).unwrap();
    assert_eq!(t.columns, columns(&[], false, 0));
    let to = d.join("out.rfpreset");
    share(&saved.file, &to, &[Part::Look, Part::Tabs]).unwrap();
    let shared = files::read(&to).unwrap();
    assert!(!shared.text().unwrap().contains("STUDIO"));
    assert_eq!(shared.parts.keys().collect::<Vec<_>>(), ["look", "tabs"]);
    fs::remove_dir_all(d).unwrap();
}

/// The name of a screen means another one, or none, on another device: a preset holds none, and the list there stays as it is.
#[test]
fn a_preset_names_no_screen() {
    let (d, a) = device("screens");
    let here = || "SCREEN-OF-HERE".to_string();
    let s = Settings { dock_autohide: true, dock_autohide_shown_on: vec![here()], window_display: Some((here(), [1., 1.])), picker_place: Some((here(), [1., 1.])), ..Default::default() };
    let file = save_new(&a.presets, &label("Screens"), &Part::ALL, &s, &LookSettings::default(), &a).unwrap().file;
    let text = files::read(&file).unwrap().text().unwrap();
    assert!(!text.contains("SCREEN-OF-HERE"), "{text}");
    let (mut t, mut l) = (Settings { dock_autohide_shown_on: vec!["main".into()], ..Default::default() }, LookSettings::default());
    put(&prepare(&seen(&file, &t, &l, &a), &all(false), &a).unwrap(), &mut t, &mut l).unwrap();
    assert!(t.dock_autohide, "the rest of the Dock's part is taken");
    assert_eq!(t.dock_autohide_shown_on, ["main"]);
    fs::remove_dir_all(d).unwrap();
}

/// Asked here what the other systems would say.
#[test]
fn another_system_says_what_it_leaves() {
    let (d, a) = device("systems");
    let (mut from, look) = all_changed();
    from.dock_size = Settings::default().dock_size;
    let file = save_new(&a.presets, &label("P"), &Part::ALL, &from, &look, &a).unwrap().file;
    let mut p = files::read(&file).unwrap();
    p.made_on = "windows".into();
    files::write(&file, &p, &[], ThemeFrom::Nowhere).unwrap();
    let (plain, plain_look) = (Settings::default(), LookSettings::default());
    let on = |system| review_on(system, &file, &plain, &plain_look, &a).unwrap().plan;
    let (windows, linux, mac) = (on(System::Windows), on(System::Linux), on(System::Mac));
    assert!(windows.left.is_empty());
    let dock = names().filter(|n| part_named(n) == Some(Part::Dock)).count();
    assert!(dock > 100);
    assert_eq!(linux.left.iter().filter(|l| l.part == Some(Part::Dock) && l.why == Why::OtherSystem).count(), dock, "the whole Dock stays, changed or not");
    assert!(!linux.changes.iter().any(|c| c.part == Part::Dock || (c.part == Part::Personal && !c.name.starts_with("hide_name"))), "{:?}", linux.changes);
    assert!(linux.changes.iter().any(|c| c.name == "text_percent") && linux.changes.len() > 100);
    assert!(mac.changes.iter().any(|c| c.name == "text_percent") && mac.changes.len() < linux.changes.len());
    // every page that is not on Linux at all has only settings that are not either
    for place in crate::settings_spec::PLACEMENT {
        if let Some(Page::Dock | Page::DockLook | Page::DockStart | Page::DockApps | Page::DockTray | Page::DockAltTab | Page::DockDesktop | Page::AddonHyperdrive | Page::WindowsDialogs) = place.page {
            assert!(!preset::exists_on(System::Linux, place.field), "{}", place.field);
        }
    }
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn a_save_keeps_what_this_version_could_not_take() {
    let (d, a) = device("resave");
    let file = d.join("p.rfpreset");
    let mut json = stranger(json!({ "look": { "text_percent": 112, "from_1_9": [1], "backdrop": "mirror", "theme_folder": "Ink", BACKGROUND: { "picture": "background_image.png" } }, "sounds": { "loud": true } }));
    json["later"] = json!(5);
    // neither the picture nor the theme is in the file: this device cannot take them, and they are the preset's still
    json["theme"] = json!({ "id": "Ink", "name": "Ink", "sha256": "0" });
    by_hand(&file, json, &[]);
    let (s, look) = (Settings { text_percent: 87, ..Default::default() }, LookSettings::default());
    let r = seen(&file, &s, &look, &a);
    save_again(&r, &label("P"), &s, &look, &a).unwrap();
    let now: Value = serde_json::from_str(&files::read(&file).unwrap().text().unwrap()).unwrap();
    let look_part = &now["parts"]["look"];
    assert_eq!((&now["later"], &look_part["from_1_9"], &look_part["backdrop"], &now["parts"]["sounds"]["loud"]), (&json!(5), &json!([1]), &json!("mirror"), &json!(true)));
    assert_eq!(look_part["text_percent"], 87);
    assert_eq!(look_part[BACKGROUND]["picture"], "background_image.png");
    assert_eq!((&now["theme"]["id"], &look_part["theme_folder"]), (&json!("Ink"), &json!("Ink")));
    assert_eq!(now["id"], "x");
    assert!(now["parts"].get("dock").is_none(), "a part the preset did not have is not added");
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn a_file_that_is_not_all_there_is_tried_again() {
    let (d, a) = device("busy");
    let (s, look) = all_changed();
    let file = save_new(&a.presets, &label("Studio: *1*"), &Part::ALL, &s, &look, &a).unwrap().file;
    assert_eq!(file.file_name().unwrap(), "Studio_ _1_.rfpreset");
    let whole = fs::read(&file).unwrap();
    for n in [0, 2, whole.len() / 2, whole.len() - 1] {
        fs::write(&file, &whole[..n]).unwrap();
        assert_eq!(files::read(&file).unwrap_err(), Trouble::Busy, "{n} bytes of {}", whole.len());
    }
    fs::write(&file, "show_hidden = true").unwrap();
    assert_eq!(files::read(&file).unwrap_err(), Trouble::NotAPreset);
    by_hand(&file, json!({ "format": 9, "reads_from": 9, "made_with": "4.0" }), &[]);
    assert_eq!(files::read(&file).unwrap_err(), Trouble::TooNew("4.0".into()));
    // a bad one in the folder does not take the others with it, and a new one is written beside it
    let second = save_new(&a.presets, &label("Studio: *1*"), &Part::ALL, &s, &look, &a).unwrap().file;
    assert_eq!(second.file_name().unwrap(), "Studio_ _1_ (2).rfpreset");
    let list = files::list(&a.presets).unwrap();
    assert_eq!(list.iter().filter(|(_, p)| p.is_ok()).count(), 1);
    assert_eq!(list.len(), 2);
    assert!(files::list(&d.join("none")).unwrap().is_empty());
    fs::remove_dir_all(d).unwrap();
}

/// The import of the versions before presets (the same code still imports settings files) finds no settings in one and changes nothing.
#[test]
fn the_settings_import_refuses_a_preset() {
    let (d, a) = device("import");
    let (s, look) = all_changed();
    let file = save_new(&a.presets, &label("P"), &Part::ALL, &s, &look, &a).unwrap().file;
    assert!(crate::settings_bundle::read(&file, Some(&a.themes)).is_err());
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn the_ready_made_presets_are_whole() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets").join("presets");
    let folders: BTreeSet<String> = fs::read_dir(&root).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    assert_eq!(folders, ready::ALL.iter().map(|m| m.key.to_string()).collect());
    assert_eq!(ready::PRESETS.len(), ready::ALL.len());
    let mut names_of: Option<BTreeSet<String>> = None;
    for (made, p) in ready::PRESETS.iter() {
        let key = made.key;
        assert_eq!(p.id, format!("rustyfiles-{key}"));
        assert!(!p.name.is_empty() && crate::i18n_en::EN.iter().any(|(_, en)| *en == p.about), "{key}: its line in the list is not the file's");
        // (every file of the theme's folder is in the program)
        if let Some(t) = &p.theme {
            let mut there = Vec::new();
            crate::settings_bundle::each_theme_file(&root.join(key).join("themes"), &t.id, &mut Vec::new(), &mut |n, bytes| {
                there.push((n.to_string(), bytes.to_vec()));
                Ok(())
            })
            .unwrap();
            there.sort();
            let mut ours: Vec<_> = made.theme.iter().map(|(n, b)| (n.to_string(), b.to_vec())).collect();
            ours.sort();
            assert!(there == ours, "{key}: the theme's files");
        }
        // (what one says and another does not would stay behind when someone goes from one to the other)
        let says: BTreeSet<String> = p.parts.values().flat_map(|v| v.keys().cloned()).collect();
        assert_eq!(*names_of.get_or_insert_with(|| says.clone()), says, "{key} names other settings than the first");
    }
}

/// The text size the theme that is on sets.
fn theme_size(s: &Settings, a: &Places) -> Option<u16> {
    crate::themes::text_percent_in(&fs::read(a.themes.join(&s.theme_folder).join("theme.toml")).ok()?)
}

/// Issue 4728: the size of the text is left out by itself, whichever theme sets one, and comes back with "Before: ...".
#[test]
fn the_text_stays_as_large_as_it_is_when_its_size_is_left_out() {
    let plain = || (Settings { text_percent: 125, sidebar_text_percent: 110, ..Default::default() }, LookSettings::default());
    let left_out = |now: u16| Choice { own_text: Some(now), ..all(false) };
    for (made, _) in ready::PRESETS.iter() {
        let key = made.key;
        let (d, a) = device(&format!("text-{key}"));
        let file = made.file(&a).unwrap();
        let ((mut s, mut look), (mut with, mut with_look)) = (plain(), plain());
        let r = seen(&file, &s, &look, &a);
        let back = save_before("Before".into(), Vec::new(), &s, &look, &a).unwrap();
        put(&prepare(&r, &all(false), &a).unwrap(), &mut with, &mut with_look).unwrap();
        // (looked at again: the preset's theme is here now, and is not put beside itself a second time)
        let r = seen(&file, &s, &look, &a);
        put(&prepare(&r, &left_out(125), &a).unwrap(), &mut s, &mut look).unwrap();
        assert_eq!((crate::settings::text_size(&s, theme_size(&s, &a)), s.sidebar_text_percent), (125, 110), "{key}");
        // all the rest is the preset's
        let mut same = s.clone();
        (same.text_percent, same.sidebar_text_percent, same.own_text_size) = (with.text_percent, with.sidebar_text_percent, with.own_text_size);
        assert_eq!(held(&same, &look), held(&with, &with_look), "{key}");
        // left out on purpose it is no change
        let again = seen(&file, &s, &look, &a);
        assert_eq!(changed_since(&again, s.preset_active.as_ref().unwrap()), [""; 0], "{key}");
        // the size of a theme that is on is the size there is, and stays too
        if let Some(size) = theme_size(&with, &a) {
            put(&prepare(&r, &left_out(size), &a).unwrap(), &mut with, &mut with_look).unwrap();
            crate::theme_bundle::switch(&mut with, String::new(), None);
            assert_eq!((with.text_percent, with.own_text_size), (size, false), "{key}: another theme picked ends it");
        }
        put(&prepare(&seen(&back, &s, &look, &a), &all(false), &a).unwrap(), &mut s, &mut look).unwrap();
        let was = plain();
        assert_eq!(held(&s, &look), held(&was.0, &was.1), "{key}: going back");
        fs::remove_dir_all(d).unwrap();
    }
    // without the look nothing of the text is touched
    let (d, a) = device("text-no-look");
    let (mut s, mut look) = plain();
    let r = seen(&ready::PRESETS[0].0.file(&a).unwrap(), &s, &look, &a);
    put(&prepare(&r, &Choice { parts: vec![Part::Files], ..left_out(100) }, &a).unwrap(), &mut s, &mut look).unwrap();
    assert_eq!((s.text_percent, s.sidebar_text_percent, s.own_text_size), (125, 110, false));
    fs::remove_dir_all(d).unwrap();
}

/// A version from before the text's own tick reads such settings and presets: it does not know the one new name, and all the rest is as
/// it was.
#[test]
fn the_kept_text_size_costs_an_older_version_nothing() {
    let kept = Settings { text_percent: 125, own_text_size: true, show_hidden: true, ..Default::default() };
    let mut table = toml::Table::try_from(&kept).unwrap();
    assert!(!toml::Table::try_from(Settings::default()).unwrap().contains_key("own_text_size"), "written only where it is used");
    // (to this version a name nobody knows is what `own_text_size` is to that one)
    let own = table.remove("own_text_size").unwrap();
    table.insert("own_text_size_of_a_later_version".into(), own);
    let read = Settings::parse_lenient(&toml::to_string(&table).unwrap()).unwrap();
    assert_eq!((read.text_percent, read.show_hidden, read.own_text_size), (125, true, false));
    let file = stranger(json!({ "look": { "text_percent": 125, "own_text_size_of_a_later_version": true } }));
    let (d, a) = device("text-older");
    let path = d.join("p.rfpreset");
    by_hand(&path, file, &[]);
    let r = seen(&path, &Settings::default(), &LookSettings::default(), &a);
    assert_eq!(r.plan.changes.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["text_percent"]);
    assert_eq!(r.plan.left.iter().map(|l| (l.name.as_str(), l.why.clone())).collect::<Vec<_>>(), [("own_text_size_of_a_later_version", Why::Unknown)]);
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn the_ready_made_presets_go_on_and_off() {
    let own = crate::settings::ColumnPrefs { properties: vec!["System.Media.Duration:140".into()], ..Default::default() };
    let plain = || (Settings { columns: own.clone(), text_percent: 125, sidebar_text_percent: 110, ..Default::default() }, LookSettings::default());
    for (made, _) in ready::PRESETS.iter() {
        let key = made.key;
        let (d, a) = device(&format!("ready-{key}"));
        let file = made.file(&a).unwrap();
        let (mut s, mut look) = plain();
        let r = seen(&file, &s, &look, &a);
        assert_eq!((&r.plan.left[..], &r.weaker[..]), (&[][..], &[][..]), "{key}");
        assert_eq!(r.theme, if made.theme.is_empty() { ThemeHere::None } else { ThemeHere::New }, "{key}");
        let size = match key { "two-panes" => 80, "hacker" => 87, "darkroom" => 93, "tarn" => 106, _ => 100 };
        assert_eq!(r.text_sizes(&s, false, &a), (size, 0), "{key}");
        let back = save_before("Before".into(), Vec::new(), &s, &look, &a).unwrap();
        let mut ready = prepare(&r, &all(false), &a).unwrap();
        adopt(&r, &mut ready, &a).unwrap();
        put(&ready, &mut s, &mut look).unwrap();
        assert_eq!(s.columns.properties, own.properties, "{key}: the user's own columns");
        assert_eq!((crate::settings::text_size(&s, theme_size(&s, &a)), s.sidebar_text_percent), (size, 0), "{key}: the size it said");
        // on, it is one of the user's, with nothing left to change
        let mine = files::list(&a.presets).unwrap();
        assert_eq!(mine.len(), 1, "{key}");
        let active = s.preset_active.clone().unwrap();
        assert_eq!(mine[0].1.as_ref().unwrap().id, active.id);
        assert_eq!(changed_since(&seen(&mine[0].0, &s, &look, &a), &active), [""; 0], "{key}");
        put(&prepare(&seen(&back, &s, &look, &a), &all(false), &a).unwrap(), &mut s, &mut look).unwrap();
        let was = plain();
        assert_eq!(held(&s, &look), held(&was.0, &was.1), "{key}: going back");
        // and after any other it is the same as on its own
        for (other, _) in ready::PRESETS.iter().filter(|(o, _)| o.key != key) {
            let on = |made: &ready::Made, s: &mut Settings, look: &mut LookSettings| {
                let r = seen(&made.file(&a).unwrap(), s, look, &a);
                put(&prepare(&r, &all(false), &a).unwrap(), s, look).unwrap();
            };
            let (mut one, mut both) = (plain(), plain());
            on(made, &mut one.0, &mut one.1);
            on(other, &mut both.0, &mut both.1);
            on(made, &mut both.0, &mut both.1);
            assert_eq!(held(&both.0, &both.1), held(&one.0, &one.1), "{} and then {key}", other.key);
        }
        fs::remove_dir_all(d).unwrap();
    }
}
