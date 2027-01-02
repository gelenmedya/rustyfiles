//! System › Presets in Settings: the saved presets with the one that is on, and the page that says what a preset would change before
//! it is put on (issue 4728). What a preset is and does is in `presets`; here it is drawn, and everything that touches the disk runs
//! off the interface thread.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::*;
use rf_ui::tokens::{icon, space, typography};
use rf_ui::{FluentBuilder as _, Icon, IconName as L, h_flex, v_flex};
use serde_json::Value;

use super::files::{self, Trouble};
use super::{BACKGROUND, Choice, Label, Part, Places, Review, System, THEME, ThemeHere, Why};
use crate::fluent_menu::{self, Item, Menu, MenuIcon};
use crate::look::config::LookSettings;
use crate::organizer::plural;
use crate::prompt::{Button, Check, Kind};
use crate::settings::{self, ActivePreset, Settings};
use crate::settings_view::{WORDS_MIN, beside, button, card_body, shell};
use crate::t;
use crate::theme::{self, Palette};

/// How many of the presets made before another was put on are listed (all of them stay on the disk).
const BEFORE_SHOWN: usize = 3;
/// How many changes of a part are named; the rest is counted by page.
const LINES: usize = 6;
/// The folder is looked at again when it was last seen this long ago: another program may keep it the same on several devices.
const AGAIN: Duration = Duration::from_secs(10);

/// One file of the list.
struct Entry {
    file: PathBuf,
    preset: Result<rf_core::preset::Preset, Trouble>,
    /// Made by itself before another preset was put on.
    before: bool,
}

/// One change as the summary says it.
#[derive(Debug, Clone, PartialEq)]
struct Line {
    title: String,
    from: Option<String>,
    to: Option<String>,
}

/// What a preset would change in one of its parts.
#[derive(Debug, Clone, PartialEq)]
struct PartLines {
    part: Part,
    count: usize,
    lines: Vec<Line>,
    /// The changes without a line, by page: "Window 12".
    rest: Vec<(String, usize)>,
}

/// One row of "Will not carry over".
#[derive(Debug, Clone, PartialEq)]
struct LeftRow {
    icon: L,
    title: String,
    why: String,
}

/// The summary on screen: the preset looked at, and what the user chose.
struct Summary {
    review: Arc<Review>,
    /// What would protect less against losing files or unsaved work, in plain words. In no part's lines or count.
    weaker: Vec<(Part, &'static str)>,
    /// The tick of these: there from the start only for a preset the user saved.
    weaken: bool,
    parts: Vec<PartLines>,
    left: Vec<LeftRow>,
    taken: HashSet<Part>,
    open: HashSet<Part>,
    keep_theme: bool,
    /// What becomes of the text's size, in words: with the preset's theme, and with the one here kept. In no part's lines or count.
    text: [Vec<String>; 2],
    /// The tick of these, and the size the windows' text has now.
    take_text: bool,
    text_now: u16,
    focus: FocusHandle,
    /// The keyboard goes to the page at its first draw.
    take_focus: bool,
    /// Where the keyboard was before.
    before: Option<FocusHandle>,
}

#[derive(Default)]
struct State {
    /// `None`: not read yet.
    entries: Option<Vec<Entry>>,
    /// The names of the settings changed since the preset that is on was put on; `None`: it cannot be said (its file is not there).
    changed: Option<Vec<String>>,
    /// When the folder was last read, and at which change of the settings.
    looked: Option<(u64, Instant)>,
    looking: bool,
    /// A preset is being written or put on: no second one meanwhile.
    busy: bool,
    summary: Option<Summary>,
    /// The summary that was just left: its own focus, and where the keyboard goes back to.
    left: Option<(FocusHandle, FocusHandle)>,
}

impl Global for State {}

fn state(cx: &mut App) -> &mut State {
    if !cx.has_global::<State>() {
        cx.set_global(State::default());
    }
    cx.global_mut::<State>()
}

// ---------------------------------------------------------------- reading

fn look_again(cx: &mut App) {
    state(cx).looked = None;
    cx.refresh_windows();
}

/// Reads the folder and compares the preset that is on with the settings, in the background, when something may have changed.
fn watch(cx: &mut App) {
    let now = settings::changes();
    let st = state(cx);
    if st.looking || st.looked.is_some_and(|(at, when)| at == now && when.elapsed() < AGAIN) {
        return;
    }
    let Some(places) = Places::here() else { return };
    st.looking = true;
    let s = cx.global::<Settings>().clone();
    cx.spawn(async move |cx| {
        let (entries, changed) = cx.background_spawn(async move { gather(&s, &LookSettings::load(), &places) }).await;
        cx.update(|cx| {
            let st = state(cx);
            (st.entries, st.changed) = (Some(entries), changed);
            st.looked = Some((now, Instant::now()));
            st.looking = false;
            cx.refresh_windows();
        });
    })
    .detach();
}

fn gather(s: &Settings, look: &LookSettings, places: &Places) -> (Vec<Entry>, Option<Vec<String>>) {
    let read = |dir: &Path, before: bool| -> Vec<Entry> {
        let files = files::list(dir).unwrap_or_else(|e| {
            log::warn!("presets: {} could not be read: {e}", dir.display());
            Vec::new()
        });
        files.into_iter().map(|(file, preset)| Entry { file, preset, before }).collect()
    };
    let mut entries = read(&places.presets, false);
    let changed = s.preset_active.as_ref().and_then(|active| {
        let file = &entries.iter().find(|e| e.preset.as_ref().is_ok_and(|p| p.id == active.id))?.file;
        Some(super::changed_since(&super::review(file, s, look, places).ok()?, active))
    });
    let mut before = read(&places.before(), true);
    before.retain(|e| e.preset.is_ok());
    before.sort_by_key(|e| std::cmp::Reverse(e.preset.as_ref().map(|p| p.saved.clone()).unwrap_or_default()));
    before.truncate(BEFORE_SHOWN);
    entries.extend(before);
    (entries, changed)
}

// ---------------------------------------------------------------- words

fn part_name(part: Part) -> &'static str {
    match part {
        Part::Look => t!("Görünüm"),
        Part::Files => t!("Dosyalar ve önizleme"),
        Part::Tabs => t!("Sekmeler ve bölmeler"),
        Part::Dock => t!("Dock ve masaüstü"),
        Part::Keys => t!("Tuşlar, fare, menü, arama"),
        Part::Computer => t!("Bu bilgisayar: dil, performans, güncellemeler"),
        Part::Personal => t!("Klasörlerim ve programlarım"),
    }
}

fn part_icon(part: Part) -> L {
    match part {
        Part::Look => L::Palette,
        Part::Files => L::Folder,
        Part::Tabs => L::Columns2,
        Part::Dock => L::PanelBottom,
        Part::Keys => L::Keyboard,
        Part::Computer => L::Monitor,
        Part::Personal => L::FolderOpen,
    }
}

fn system_name(key: &str) -> &'static str {
    match key {
        "windows" => "Windows",
        "linux" => "Linux",
        "mac" => "macOS",
        _ => t!("başka bir sistem"),
    }
}

/// What a setting that protects less says in the summary ([`Review::weaker`]).
fn weaker_words(name: &str, to: &Value) -> &'static str {
    match name {
        "confirm_delete" if to == "never" => t!("Silmeden önce sorulmaz"),
        "confirm_delete" => t!("Geri Dönüşüm Kutusu'na taşımadan önce sorulmaz"),
        "delete_to_bin" => t!("Silinen dosyalar Geri Dönüşüm Kutusu'na gitmez, kalıcı olarak silinir"),
        "warn_extension_change" => t!("Dosya uzantısı değişirken uyarılmaz"),
        "tc_confirm_ops" => t!("F5, F6 ve F8 önce sormaz"),
        "recycle_after_extract" => t!("Arşiv, çıkarıldıktan sonra Geri Dönüşüm Kutusu'na gider"),
        "extract_taken" => t!("Arşiv çıkarılırken aynı adlı dosyaların üzerine sormadan yazılır"),
        "conflict_primary" => t!("Aynı adlı dosyalarda önerilen yanıt Değiştir olur"),
        "copy_verify" => t!("Kopyalar daha az denetlenir"),
        "dock_power_skip_confirmation" => t!("Yeniden başlatma ve kapatma önce sormaz"),
        "dock_middle_click_end_task" => t!("Dock'ta orta tıklama uygulamayı kaydetmeden sonlandırır"),
        "usb_stop_hotkey" => t!("Bir kısayol USB sürücüsünü zorla durdurur"),
        _ => "",
    }
}

fn weaker_lines(r: &Review) -> Vec<(Part, &'static str)> {
    r.plan.changes.iter().filter(|c| r.weaker.contains(&c.name.as_str())).map(|c| (c.part, weaker_words(&c.name, &c.to))).collect()
}

/// "saved 28.12.2026 on STUDIO".
fn saved_line(p: &rf_core::preset::Preset) -> String {
    let ms = chrono::DateTime::parse_from_rfc3339(&p.saved).map_or(0, |t| t.timestamp_millis());
    let when = rf_core::format::date(ms);
    match (when.is_empty(), p.device.is_empty()) {
        (true, _) => p.device.clone(),
        (false, true) => t!("kaydedildi: {x}").replace("{x}", &when),
        (false, false) => t!("{y} üzerinde kaydedildi: {x}").replace("{x}", &when).replace("{y}", &p.device),
    }
}

fn theme_words(p: &rf_core::preset::Preset) -> Option<String> {
    p.theme.as_ref().filter(|t| !t.name.is_empty()).map(|t| format!("{} {}", t!("Tema"), t.name))
}

fn details(parts: impl IntoIterator<Item = Option<String>>) -> String {
    parts.into_iter().flatten().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

fn trouble_words(t: &Trouble) -> String {
    match t {
        Trouble::Busy => t!("Dosya şu anda okunamıyor. Birazdan yeniden denenecek.").into(),
        Trouble::NotAPreset => t!("Bu dosya bir ön ayar değil.").into(),
        Trouble::TooNew(v) if v.is_empty() => t!("Daha yeni bir rustyfiles ile kaydedilmiş. Önce rustyfiles'ı güncelleyin.").into(),
        Trouble::TooNew(v) => t!("rustyfiles {x} ile kaydedilmiş. Önce rustyfiles'ı güncelleyin.").replace("{x}", v),
    }
}

fn row_title(name: &str) -> Option<String> {
    crate::settings_view::row_of_id(name).and_then(|r| r.1)
}

/// What a value is called, where a short word says it: as Settings says it, or a font's name.
fn value_words(name: &str, value: &Value, s: &Settings) -> Option<String> {
    if let Some(words) = crate::settings_spec::value_words(name, s) {
        return Some(words);
    }
    match value {
        Value::String(x) if name == "font" && !x.is_empty() => Some(x.clone()),
        _ => None,
    }
}

/// The page a setting without a name of its own is counted under.
fn page_name(name: &str) -> String {
    let sub = crate::settings_reset::sub_of_field(name)
        .or_else(|| crate::settings_reset::LOOK_FIELDS_ON.iter().find(|(_, names)| names.contains(&name)).map(|(sub, _)| *sub));
    sub.map_or_else(String::new, |sub| crate::i18n::t(crate::settings_nav::info(sub).shown_name()).to_string())
}

/// What becomes of the size of the windows' text and of the sidebar's (`Review::text_sizes`). Nothing where they stay.
fn text_lines(now: (u16, u16), to: (u16, u16)) -> Vec<String> {
    let line = |title: &str, now: u16, to: u16| {
        let size = |n: u16| if n == 0 { t!("Pencereyle aynı").to_string() } else { crate::i18n::pct(f32::from(n)) };
        (now != to).then(|| format!("{title}: {} → {}", size(now), size(to)))
    };
    [line(t!("Yazı boyutu"), now.0, to.0), line(t!("Kenar çubuğunda yazı boyutu"), now.1, to.1)].into_iter().flatten().collect()
}

/// The changes in words, part by part. Off the interface thread: a value's words cost a look at all the settings.
fn part_lines(r: &Review, s: &Settings, look: &LookSettings) -> Vec<PartLines> {
    let values: Vec<(String, Value)> = r.plan.changes.iter().filter(|c| !super::is_picture(&c.name)).map(|c| (c.name.clone(), c.to.clone())).collect();
    let after = super::with_values(s, look, &values).map_or_else(|_| s.clone(), |x| x.0);
    let mut out = Vec::new();
    for part in Part::ALL {
        // (the theme has a card of its own above the parts, and so have the text's size and what protects less)
        let own_row = |n: &str| n == THEME || super::TEXT.contains(&n) || r.weaker.contains(&n);
        let changes: Vec<_> = r.plan.changes.iter().filter(|c| c.part == part && !own_row(&c.name)).collect();
        if changes.is_empty() {
            continue;
        }
        let mut lines: Vec<Line> = Vec::new();
        let mut rest: Vec<(String, usize)> = Vec::new();
        for c in &changes {
            let title = row_title(&c.name);
            // (two settings of one row are one line)
            if title.as_ref().is_some_and(|t| lines.iter().any(|l| l.title == *t)) {
                continue;
            }
            match title {
                Some(title) if lines.len() < LINES => {
                    lines.push(Line { title, from: value_words(&c.name, &c.from, s), to: value_words(&c.name, &c.to, &after) });
                }
                _ => {
                    let page = page_name(&c.name);
                    match rest.iter_mut().find(|(p, _)| *p == page) {
                        Some(x) => x.1 += 1,
                        None => rest.push((page, 1)),
                    }
                }
            }
        }
        rest.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        out.push(PartLines { part, count: changes.len(), lines, rest });
    }
    out
}

/// What cannot be taken, with the reasons: what is of one kind is one row.
fn left_rows(r: &Review, system: System) -> Vec<LeftRow> {
    let left = &r.plan.left;
    let count = |n: usize| plural(n, t!("1 ayar"), t!("{n} ayar"));
    let of = |why: Why| left.iter().filter(move |l| l.why == why);
    let mut out = Vec::new();
    for part in Part::ALL {
        let n = of(Why::OtherSystem).filter(|l| l.part == Some(part)).count();
        if n > 0 {
            let here = system_name(system.key());
            let why = if part == Part::Dock && system != System::Windows {
                t!("Dock yalnızca Windows'ta var, burası {y}")
            } else if system == System::Windows || part == Part::Personal {
                t!("{x} için kaydedilmiş, burası {y}")
            } else {
                t!("{y} üzerinde yok")
            };
            out.push(LeftRow { icon: part_icon(part), title: format!("{}: {}", part_name(part), count(n)), why: why.replace("{x}", system_name(&r.preset.made_on)).replace("{y}", here) });
        }
    }
    let unknown = of(Why::Unknown).count();
    if unknown > 0 {
        out.push(LeftRow {
            icon: L::FileText,
            title: plural(unknown, t!("Daha yeni bir sürümden 1 ayar"), t!("Daha yeni bir sürümden {n} ayar")),
            why: t!("Ön ayarı rustyfiles {x} kaydetti, burada {y} var").replace("{x}", &r.preset.made_with).replace("{y}", env!("CARGO_PKG_VERSION")),
        });
    }
    let gone = left.iter().filter(|l| matches!(l.why, Why::Gone(_))).count();
    if gone > 0 {
        out.push(LeftRow { icon: L::FileText, title: count(gone), why: t!("Bu ayarlar artık rustyfiles'ta yok").into() });
    }
    // (each by its name: these are few, and it is this very thing the user may put right)
    let values = r.preset.values();
    let value = |name: &str| values.iter().find(|(n, _)| n == name).and_then(|(_, v)| if let super::Read::Value(v) = v { Some(v) } else { None });
    let named = |name: &str| row_title(name).unwrap_or_else(|| page_name(name));
    for l in of(Why::Missing) {
        // (the terminal's own settings go with the terminal)
        if ["terminal_profile", "terminal_arguments"].contains(&l.name.as_str()) {
            continue;
        }
        let what = value(&l.name).and_then(Value::as_str).and_then(|v| v.rsplit(['\\', '/']).next()).unwrap_or_default();
        let title = if l.name == THEME { format!("{} {what}", t!("Tema")) } else if what.is_empty() { named(&l.name) } else { format!("{}: {what}", named(&l.name)) };
        let why = if super::is_picture(&l.name) || l.name == THEME { t!("Dosyası ön ayarda yok, şimdiki kalır") } else { t!("Bu bilgisayarda yok, şimdiki kalır") };
        out.push(LeftRow { icon: if l.name == THEME || l.name == BACKGROUND { L::Palette } else { L::FileSearch }, title, why: why.into() });
    }
    let bad: Vec<String> = of(Why::BadValue).map(|l| named(&l.name)).collect();
    if !bad.is_empty() {
        let mut names: Vec<String> = Vec::new();
        for n in bad.iter().filter(|n| !n.is_empty()) {
            if names.len() < 3 && !names.contains(n) {
                names.push(n.clone());
            }
        }
        out.push(LeftRow { icon: L::TriangleAlert, title: details([Some(count(bad.len())), Some(names.join(", "))]), why: t!("Dosyadaki değer okunamıyor ya da güvenli değil").into() });
    }
    out
}

// ---------------------------------------------------------------- the small picture

/// The colours a preset keeps for its picture in the list: the window, the sidebar, the text, the accent.
fn colors_of(p: &Palette) -> Vec<String> {
    let base: Hsla = rgb(if p.dark { 0x202020 } else { 0xf3f3f3 }).into();
    let on = |c: Hsla| {
        let c = Rgba::from(base.blend(c));
        let byte = |x: f32| (x.clamp(0., 1.) * 255.).round() as u8;
        format!("#{:02x}{:02x}{:02x}", byte(c.r), byte(c.g), byte(c.b))
    };
    [p.content_bg, p.sidebar_bg, p.text, p.accent].map(on).to_vec()
}

/// "#rrggbb" and nothing else.
fn color(text: &str) -> Option<Hsla> {
    let hex = text.strip_prefix('#').filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))?;
    u32::from_str_radix(hex, 16).ok().map(|c| rgb(c).into())
}

/// A window drawn in the preset's colours, `w` wide. Drawn from the file's four colours: no picture of someone's screen is in it.
fn picture(p: &Palette, colors: &[String], w: f32) -> AnyElement {
    let c = |i: usize, or: Hsla| colors.get(i).and_then(|c| color(c)).unwrap_or(or);
    let (window, side, text, accent) = (c(0, p.card_bg), c(1, p.hover), c(2, p.text), c(3, p.accent));
    let k = w / 100.;
    let bar = |width: f32, c: Hsla| div().w(px(width * k)).h(px(3. * k)).rounded_full().bg(c);
    let faint = text.opacity(0.28);
    div()
        .relative()
        .flex_shrink_0()
        .w(px(w))
        .h(px(64. * k))
        .rounded(theme::RADIUS_SM)
        .border_1()
        .border_color(p.border)
        .overflow_hidden()
        .bg(window)
        .flex()
        .child(
            v_flex()
                .h_full()
                .w(px(28. * k))
                .bg(side)
                .p(px(5. * k))
                .gap(px(5. * k))
                .child(div().w(px(18. * k)).h(px(7. * k)).rounded(px(2. * k)).bg(accent))
                .children([13., 12., 10., 14.].map(|w| bar(w, faint))),
        )
        .child(v_flex().flex_1().p(px(7. * k)).gap(px(5. * k)).children([40., 52., 34., 46.].map(|w| bar(w, faint))))
        .child(div().absolute().bottom(px(4. * k)).left(px(26. * k)).w(px(48. * k)).h(px(7. * k)).rounded_full().bg(text.opacity(0.18)))
        .into_any_element()
}

// ---------------------------------------------------------------- doing

/// A notice on the window the user clicked in, or the one that is there now.
fn say(origin: AnyWindowHandle, title: &str, text: String, cx: &mut App) {
    for w in [Some(origin), cx.active_window()].into_iter().flatten() {
        if w.update(cx, |_, window, cx| crate::prompt::notice(title.to_string(), text.clone(), window, cx)).is_ok() {
            return;
        }
    }
    log::warn!("presets: a notice could not be shown: {title}: {text}");
}

/// Runs `work` in the background and `then` with what it gave, one at a time. A failure is said on the window `origin`.
fn run<T: Send + 'static>(origin: AnyWindowHandle, title: &'static str, cx: &mut App, work: impl FnOnce(&Places) -> anyhow::Result<T> + Send + 'static, then: impl FnOnce(T, &mut App) + 'static) {
    let Some(places) = Places::here() else { return };
    if std::mem::replace(&mut state(cx).busy, true) {
        return;
    }
    cx.refresh_windows();
    cx.spawn(async move |cx| {
        let done = cx.background_spawn(async move { work(&places) }).await;
        cx.update(|cx| {
            state(cx).busy = false;
            match done {
                Ok(x) => then(x, cx),
                Err(e) => {
                    log::warn!("presets: {title}: {e:#}");
                    say(origin, title, format!("{e:#}"), cx);
                }
            }
            look_again(cx);
        });
    })
    .detach();
}

fn device_name() -> String {
    std::env::var(if cfg!(windows) { "COMPUTERNAME" } else { "HOSTNAME" }).unwrap_or_default()
}

fn left_out_words(saved: &super::Saved) -> Option<String> {
    let mut what: Vec<String> = saved.settings_left_out.iter().map(|n| row_title(n).unwrap_or_else(|| page_name(n))).collect();
    what.extend(saved.theme_files_left_out.iter().cloned());
    (!what.is_empty()).then(|| format!("{}\n\n• {}", t!("Ön ayar kaydedildi. Şunlar içine alınamadı:"), what.join("\n• ")))
}

/// The settings are this preset from now on.
fn is_on_now(saved: super::Saved, origin: AnyWindowHandle, cx: &mut App) {
    settings::update(cx, |s| {
        // (saved again, it has been on all along)
        let since = s.preset_active.as_ref().filter(|a| a.id == saved.id).map_or_else(|| chrono::Utc::now().timestamp_millis(), |a| a.since);
        s.preset_active = Some(ActivePreset { id: saved.id.clone(), since, without: Vec::new() });
    });
    crate::settings_overview::seen(cx);
    if let Some(text) = left_out_words(&saved) {
        say(origin, t!("Ön ayarlar"), text, cx);
    }
}

/// Asks for a name. An empty one is not taken.
fn ask_name(title: &'static str, message: Option<String>, name: String, yes: &'static str, run: impl Fn(String, &mut Window, &mut App) + 'static, window: &mut Window, cx: &mut App) {
    let ok = Button::new(yes, Kind::Primary, move |text, window, cx| {
        let name: String = text.unwrap_or_default().trim().chars().take(80).collect();
        if name.is_empty() {
            return Err(t!("Bir ad yazın").into());
        }
        run(name, window, cx);
        Ok(())
    });
    crate::prompt::show(title, message, Some((name, t!("Ön ayarın adı").into())), vec![ok, Button::cancel()], window, cx);
}

/// "Save the current setup…".
fn save_new(window: &mut Window, cx: &mut App) {
    let name = cx.global::<Settings>().theme_folder.clone();
    let message = t!("Bütün ayarlar tema ve arka plan resmiyle birlikte kaydedilir. Klasörleriniz ve programlarınız da kaydedilir, ama ön ayar uygulanırken ancak siz isterseniz alınır.");
    ask_name(
        t!("Şimdiki düzeni kaydet"),
        Some(message.into()),
        name,
        t!("Kaydet"),
        |name, window, cx| {
            let label = Label { name, device: device_name(), colors: colors_of(&Palette::for_window(window)) };
            let (origin, s) = (window.window_handle(), cx.global::<Settings>().clone());
            run(
                origin,
                t!("Şimdiki düzeni kaydet"),
                cx,
                move |places| super::save_new(&places.presets, &label, &Part::ALL, &s, &LookSettings::load(), places),
                move |saved, cx| is_on_now(saved, origin, cx),
            );
        },
        window,
        cx,
    );
}

/// "Save changes": the preset `file` with the settings as they are now, under the name it has.
fn save_over(file: PathBuf, window: &mut Window, cx: &mut App) {
    let colors = colors_of(&Palette::for_window(window));
    let (origin, s) = (window.window_handle(), cx.global::<Settings>().clone());
    run(
        origin,
        t!("Değişiklikleri ön ayara kaydet"),
        cx,
        move |places| {
            let look = LookSettings::load();
            let r = super::review(&file, &s, &look, places).map_err(|t| anyhow::anyhow!(trouble_words(&t)))?;
            super::save_again(&r, &Label { name: r.preset.name.clone(), device: device_name(), colors }, &s, &look, places)
        },
        move |saved, cx| is_on_now(saved, origin, cx),
    );
}

fn rename(file: PathBuf, name: String, window: &mut Window, cx: &mut App) {
    ask_name(
        t!("Yeniden adlandır"),
        None,
        name,
        t!("Yeniden adlandır"),
        move |name, window, cx| {
            let file = file.clone();
            run(
                window.window_handle(),
                t!("Yeniden adlandır"),
                cx,
                move |_| {
                    let mut p = files::read(&file).map_err(|t| anyhow::anyhow!(trouble_words(&t)))?;
                    p.name = name;
                    // (the file keeps its name: another device may be reading it)
                    files::copy(&file, &file, &p)
                },
                |(), _| {},
            );
        },
        window,
        cx,
    );
}

fn delete(file: PathBuf, name: String, window: &mut Window, cx: &mut App) {
    let ok = Button::new(t!("Sil"), Kind::Danger, move |_, _, cx| {
        crate::status_center::delete(cx, vec![file.clone()], false);
        look_again(cx);
        Ok(())
    });
    let message = format!("\"{name}\" {}", t!("geri dönüşüm kutusuna taşınacak."));
    crate::prompt::show(t!("Geri dönüşüm kutusuna taşınsın mı?"), Some(message), None, vec![ok, Button::cancel()], window, cx);
}

/// "Save to a file to share…": which parts, then where. The device's name stays out.
fn share(file: PathBuf, name: String, window: &mut Window, cx: &mut App) {
    let ticks: Vec<(Part, std::rc::Rc<std::cell::Cell<bool>>)> = Part::ALL.map(|p| (p, std::rc::Rc::new(std::cell::Cell::new(p.by_default())))).into();
    let checks = ticks.iter().map(|(p, on)| Check { label: part_name(*p).into(), note: SharedString::default(), on: on.clone() }).collect();
    let ok = Button::new(t!("Kaydet…"), Kind::Primary, move |_, window, cx| {
        let parts: Vec<Part> = ticks.iter().filter(|(_, on)| on.get()).map(|(p, _)| *p).collect();
        if parts.is_empty() {
            return Err(t!("En az bir bölüm seçin").into());
        }
        let (origin, file) = (window.window_handle(), file.clone());
        let proposed = files::file_name(&name);
        pick(t!("Paylaşmak için dosyaya kaydet"), Some(proposed), cx, move |to, cx| {
            run(origin, t!("Paylaşmak için dosyaya kaydet"), cx, move |_| super::share(&file, &to, &parts), |(), _| {});
        });
        Ok(())
    });
    crate::prompt::show_with_checks(
        t!("Paylaşmak için dosyaya kaydet"),
        Some(t!("Dosyaya ne girsin? Bu bilgisayarın adı yazılmaz.").into()),
        Vec::new(),
        checks,
        vec![ok, Button::cancel()],
        None,
        window,
        cx,
    );
}

/// The system's file dialog for a preset: to open one, or to save under `save_as`.
fn pick(title: &'static str, save_as: Option<String>, cx: &mut App, then: impl FnOnce(PathBuf, &mut App) + 'static) {
    let (tx, rx) = futures::channel::oneshot::channel::<Option<PathBuf>>();
    let kind = t!("rustyfiles ön ayarı");
    rf_win::sta::run(move |owner| {
        use rf_win::dialogs::{Pick, pick};
        let filters = [(kind, "*.rfpreset")];
        let _ = tx.send(match &save_as {
            Some(name) => pick(owner, title, Pick::Save { filters: &filters, default_name: name }),
            None => pick(owner, title, Pick::File { filters: &filters }),
        });
    });
    cx.spawn(async move |cx| {
        if let Ok(Some(path)) = rx.await {
            cx.update(|cx| then(path, cx));
        }
    })
    .detach();
}

fn open_file(window: &mut Window, cx: &mut App) {
    let origin = window.window_handle();
    pick(t!("Ön ayar dosyası aç"), None, cx, move |file, cx| open(file, origin, cx));
}

/// Looks at a preset and shows what it would change.
fn open(file: PathBuf, origin: AnyWindowHandle, cx: &mut App) {
    look_at(move |_| Ok(file), origin, cx);
}

/// [`open`] for the file `find` gives, off the interface thread.
fn look_at(find: impl FnOnce(&Places) -> anyhow::Result<PathBuf> + Send + 'static, origin: AnyWindowHandle, cx: &mut App) {
    let s = cx.global::<Settings>().clone();
    run(
        origin,
        t!("Ön ayarlar"),
        cx,
        move |places| {
            let (file, look) = (find(places)?, LookSettings::load());
            let r = super::review(&file, &s, &look, places).map_err(|t| anyhow::anyhow!(trouble_words(&t)))?;
            let (parts, left) = (part_lines(&r, &s, &look), left_rows(&r, System::here()));
            let mine = r.saved_here(places);
            let now = (settings::text_size(&s, crate::themes::text_percent()), s.sidebar_text_percent);
            let text = [false, true].map(|keep_theme| text_lines(now, r.text_sizes(&s, keep_theme, places)));
            Ok((r, parts, left, mine, text, now.0))
        },
        |(review, parts, left, weaken, text, text_now), cx| {
            // (going back takes everything back)
            let taken = Part::ALL.into_iter().filter(|p| review.ours || p.by_default()).collect();
            let open = parts.first().map(|p| p.part).into_iter().collect();
            let focus = cx.focus_handle();
            let weaker = weaker_lines(&review);
            state(cx).summary = Some(Summary { review: Arc::new(review), weaker, weaken, parts, left, taken, open, keep_theme: false, text, take_text: true, text_now, focus, take_focus: true, before: None });
            crate::settings_view::page_to_top();
        },
    );
}

/// Whether the summary is on screen, for the keys and Back that are its own then.
pub(crate) fn summary_shown(cx: &App) -> bool {
    cx.try_global::<State>().is_some_and(|s| s.summary.is_some())
}

/// Leaves the summary for the list. False when it was not there.
pub(crate) fn close_summary(cx: &mut App) -> bool {
    if !summary_shown(cx) || state(cx).busy {
        return false;
    }
    leave_summary(cx);
    cx.refresh_windows();
    true
}

fn leave_summary(cx: &mut App) {
    let st = state(cx);
    if let Some(sum) = st.summary.take() {
        st.left = sum.before.map(|before| (sum.focus, before));
    }
}

/// How many settings the chosen parts change.
fn chosen(sum: &Summary) -> usize {
    let theme = usize::from(sum.taken.contains(&Part::Look) && sum.review.plan.changes.iter().any(|c| c.name == THEME) && !(sum.keep_theme && sum.review.theme == ThemeHere::Differs));
    let weaker = if sum.weaken { sum.weaker.iter().filter(|(p, _)| sum.taken.contains(p)).count() } else { 0 };
    let text = if sum.take_text { text_change(sum).len() } else { 0 };
    sum.parts.iter().filter(|p| sum.taken.contains(&p.part)).map(|p| p.count).sum::<usize>() + theme + weaker + text
}

/// What the chosen parts make of the text's size.
fn text_change(sum: &Summary) -> &[String] {
    if sum.taken.contains(&Part::Look) { &sum.text[usize::from(sum.keep_theme)] } else { &[] }
}

/// Puts the preset of the summary on: first the settings as they are go into a preset of their own, then everything changes at once.
fn apply(window: &mut Window, cx: &mut App) {
    let Some(sum) = state(cx).summary.as_ref() else { return };
    let r = sum.review.clone();
    let choice = Choice { parts: Part::ALL.into_iter().filter(|p| sum.taken.contains(p)).collect(), keep_theme: sum.keep_theme, weaken: sum.weaken, own_text: (!sum.take_text).then_some(sum.text_now) };
    // (not the name of the one gone back to: the list would show it twice)
    let back = if r.ours { t!("Geri dönmeden önce").to_string() } else { t!("Önce: {x}").replace("{x}", &r.preset.name) };
    let colors = colors_of(&Palette::for_window(window));
    let (origin, s) = (window.window_handle(), cx.global::<Settings>().clone());
    run(
        origin,
        t!("Ön ayar uygulanamadı"),
        cx,
        move |places| {
            super::save_before(back, colors, &s, &LookSettings::load(), places)?;
            let mut ready = super::prepare(&r, &choice, places)?;
            // (a file from elsewhere becomes one of the user's: what is on has to be there to be compared with and gone back to)
            super::adopt(&r, &mut ready, places)?;
            Ok(ready)
        },
        move |ready, cx| {
            let done = put_on(&ready, origin, cx);
            match done {
                Ok(()) => leave_summary(cx),
                Err(e) => say(origin, t!("Ön ayar uygulanamadı"), format!("{e:#}"), cx),
            }
            crate::settings_view::page_to_top();
        },
    );
}

/// The settings with the preset in them, and what a change of a few of them starts elsewhere, as their own switches do.
fn put_on(ready: &super::Ready, origin: AnyWindowHandle, cx: &mut App) -> anyhow::Result<()> {
    let mut s = cx.global::<Settings>().clone();
    let old_look = LookSettings::load();
    let mut look = old_look.clone();
    super::put(ready, &mut s, &mut look)?;
    let (win_key, icon) = (crate::settings_risky::win_key_on(cx), cx.global::<Settings>().app_icon.clone());
    let new_icon = (s.app_icon != icon).then(|| s.app_icon.clone());
    settings::update(cx, move |now| *now = s);
    if look != old_look {
        let (was_wide, wide) = (old_look.look_system_wide, look.look_system_wide);
        crate::settings_view::set_look(look, cx);
        if was_wide != wide {
            crate::settings_view::set_look_wide(wide);
        }
    }
    crate::actions::rebind(cx);
    if let Some(icon) = new_icon {
        crate::app_icon::set(icon, cx);
    }
    // (a hundred lines of "Recently changed" would push out what the user changed by hand; the preset made before is the way back)
    crate::settings_overview::seen(cx);
    // (the Windows key asks as its own switch does)
    let _ = origin.update(cx, |_, window, cx| crate::settings_risky::ask_if_win_key_turned_on(win_key, window, cx));
    Ok(())
}

// ---------------------------------------------------------------- the list

fn primary(id: &'static str, p: &Palette, label: String, run: impl Fn(&mut Window, &mut App) + 'static) -> AnyElement {
    crate::addons_page::action(id, p, label, true, run)
}

fn chip(p: &Palette, text: impl Into<SharedString>, tint: bool) -> AnyElement {
    crate::addons_page::pill(p, None, text, tint)
}

/// The three dots at a row's end: a menu right under them.
fn dots(id: SharedString, p: &Palette, items: impl Fn() -> Vec<Item> + 'static) -> AnyElement {
    let bounds = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
    let seen = bounds.clone();
    div()
        .relative()
        .child(crate::settings_view::icon_button(id, p, L::Ellipsis, t!("Diğer seçenekler"), move |window, cx| {
            let b = bounds.get();
            fluent_menu::show(Menu { quick: Vec::new(), items: items() }, point(b.left(), b.bottom() + px(4.)), window, cx);
        }))
        .child(canvas(move |b, _, _| seen.set(b), |_, _, _, _| {}).absolute().top_0().left_0().size_full())
        .into_any_element()
}

/// A picture, a title with a chip, a line under it, and buttons that go under the words when there is no room beside them.
fn row(picture: AnyElement, title: String, chip: Option<AnyElement>, line: String, p: &Palette, buttons: Vec<AnyElement>) -> Div {
    h_flex()
        .w_full()
        .px(space::LG)
        .py(space::MD)
        .gap_x(space::LG)
        .gap_y(space::SM)
        .items_center()
        .flex_wrap()
        .child(
            h_flex().flex_1().min_w(px(WORDS_MIN + 100.)).gap(space::LG).items_center().child(picture).child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(space::XXS)
                    .child(h_flex().gap_2().flex_wrap().items_center().child(typography::BODY.apply(div()).min_w_0().whitespace_normal().child(title)).children(chip))
                    .child(typography::CAPTION.apply(div()).min_w_0().whitespace_normal().text_color(p.text_secondary).child(line)),
            ),
        )
        .when(!buttons.is_empty(), |d| d.child(beside(h_flex().gap_2().flex_wrap().children(buttons).into_any_element())))
}

fn save_button(p: &Palette) -> AnyElement {
    button("preset-save", p, t!("Şimdiki düzeni kaydet…"), save_new)
}

fn file_button(p: &Palette) -> AnyElement {
    button("preset-open", p, t!("Dosya aç…"), open_file)
}

/// The page's rows: the preset that is on, the saved ones, and what no preset holds.
pub(crate) fn page(p: &Palette, s: &Settings, cx: &mut App) -> Vec<AnyElement> {
    // (the search looks at every page: the page is found by what it is for, and nothing is read for it)
    if crate::settings_view::collecting() {
        let about = t!("Bütün program tek bir ad altında: temasıyla görünüm, sekmeler, dosyalar, Dock ve kısayollar");
        return vec![shell(p).child(card_body(p, L::Layers, t!("Ön ayarlar").into(), Some(about.into()), None)).into_any_element()];
    }
    watch(cx);
    let st = state(cx);
    let Some(entries) = &st.entries else { return Vec::new() };
    let mut out: Vec<AnyElement> = Vec::new();
    if entries.is_empty() {
        out.push(
            shell(p)
                .px(space::LG)
                .py(space::LG)
                .gap(space::MD)
                .child(typography::BODY.apply(div()).whitespace_normal().child(t!("rustyfiles'ı beğendiğiniz gibi ayarladığınızda bu düzeni bir adla kaydedin; tek tıkla geri gelir, dosyasıyla başka cihazlara taşınır.")))
                .child(h_flex().gap_2().flex_wrap().child(primary("preset-save-first", p, t!("Şimdiki düzeni kaydet…").into(), save_new)).child(file_button(p)))
                .into_any_element(),
        );
        out.extend(ready_list(p));
        out.push(not_held(p));
        return out;
    }
    let active = s.preset_active.as_ref().map(|a| a.id.as_str());
    let since = s.preset_active.as_ref().map(|a| rf_core::format::date(a.since)).filter(|d| !d.is_empty()).map(|d| t!("{x} tarihinden beri açık").replace("{x}", &d));
    let on = entries.iter().find_map(|e| e.preset.as_ref().ok().filter(|x| !e.before && Some(x.id.as_str()) == active).map(|x| (e.file.clone(), x)));
    if let (Some((file, preset)), Some(changed)) = (on, &st.changed) {
        let n = changed.len();
        let mut names: Vec<String> = Vec::new();
        for title in changed.iter().filter_map(|c| row_title(c)) {
            if names.len() < 3 && !names.contains(&title) {
                names.push(title);
            }
        }
        let mark = if n == 0 { t!("değişiklik yok").to_string() } else { plural(n, t!("1 ayar değişti"), t!("{n} ayar değişti")) };
        let line = details([since, theme_words(preset), Some(names.join(", "))]);
        let buttons = if n == 0 {
            Vec::new()
        } else {
            let again = file.clone();
            vec![
                button("preset-back", p, t!("Ön ayara dön"), move |window, cx| open(again.clone(), window.window_handle(), cx)),
                primary("preset-keep", p, t!("Değişiklikleri ön ayara kaydet").into(), move |window, cx| save_over(file.clone(), window, cx)),
            ]
        };
        out.push(shell(p).child(row(picture(p, &preset.colors, 84.), preset.name.clone(), Some(chip(p, mark, true)), line, p, buttons)).into_any_element());
    }
    out.push(
        h_flex()
            .pt(space::MD)
            .gap_2()
            .flex_wrap()
            .items_center()
            .child(typography::LABEL.apply(div()).flex_1().min_w(px(WORDS_MIN)).text_color(p.text).child(t!("Ön ayarlarım")))
            .child(beside(h_flex().gap_2().flex_wrap().child(file_button(p)).child(save_button(p)).into_any_element()))
            .into_any_element(),
    );
    let mut list = shell(p);
    for (i, e) in entries.iter().enumerate() {
        list = list.when(i > 0, |d| d.child(div().mx(space::LG).h(px(1.)).bg(p.border))).child(entry_row(p, i, e, active));
    }
    out.push(list.into_any_element());
    out.extend(ready_list(p));
    out.push(not_held(p));
    out
}

/// The presets that come with the program, under the user's own. One that is put on becomes one of theirs.
fn ready_list(p: &Palette) -> [AnyElement; 2] {
    let mut list = shell(p);
    for (i, (made, preset)) in super::ready::PRESETS.iter().enumerate() {
        let apply = button(("preset-ready", i), p, t!("Uygula…"), move |window, cx| look_at(move |places| made.file(places), window.window_handle(), cx));
        list = list
            .when(i > 0, |d| d.child(div().mx(space::LG).h(px(1.)).bg(p.border)))
            .child(row(picture(p, &preset.colors, 54.), preset.name.clone(), None, made.about().into(), p, vec![apply]));
    }
    [typography::LABEL.apply(div()).pt(space::MD).text_color(p.text).child(t!("Hazır ön ayarlar")).into_any_element(), list.into_any_element()]
}

/// What a preset does not hold, so that nobody counts on it.
fn not_held(p: &Palette) -> AnyElement {
    typography::CAPTION
        .apply(div())
        .pt(space::XS)
        .whitespace_normal()
        .text_color(p.text_secondary)
        .child(t!("Ön ayarda olmayanlar: etiketler, dosya düzenleyicinin kuralları, Windows ile başlama, Aç / Kaydet pencereleri, açık sekmeler ve geçmiş."))
        .into_any_element()
}

fn entry_row(p: &Palette, i: usize, e: &Entry, active: Option<&str>) -> AnyElement {
    let file = e.file.clone();
    let stem = e.file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let show = {
        let file = file.clone();
        move || {
            let file = file.clone();
            Item::action(t!("Klasörde göster"), MenuIcon::Lucide(L::FolderOpen), move |window, cx| crate::workspace::show_in_folder_from(window.window_handle(), &file, cx))
        }
    };
    let id = |what: &str| SharedString::from(format!("preset-{what}-{i}"));
    let preset = match &e.preset {
        Ok(preset) => preset,
        Err(trouble) => {
            let sign = div().w(px(54.)).flex().justify_center().child(Icon::new(L::TriangleAlert).size(icon::LG).text_color(p.text_secondary)).into_any_element();
            return row(sign, stem, None, trouble_words(trouble), p, vec![dots(id("more"), p, move || vec![show()])]).into_any_element();
        }
    };
    let is_on = !e.before && active == Some(preset.id.as_str());
    let name = if preset.name.is_empty() { stem } else { preset.name.clone() };
    let mut buttons = Vec::new();
    if !is_on {
        let file = file.clone();
        buttons.push(button(id("apply"), p, t!("Uygula…"), move |window, cx| open(file.clone(), window.window_handle(), cx)));
    }
    let (before, menu_name) = (e.before, name.clone());
    buttons.push(dots(id("more"), p, move || {
        let at = |label: &'static str, icon: L, run: fn(PathBuf, String, &mut Window, &mut App)| {
            let (file, name) = (file.clone(), menu_name.clone());
            Item::action(label, MenuIcon::Lucide(icon), move |window, cx| run(file.clone(), name.clone(), window, cx))
        };
        let mut items = Vec::new();
        if !before {
            items.push(at(t!("Şimdiki ayarları buraya kaydet"), L::Save, |file, _, window, cx| save_over(file, window, cx)));
            items.push(at(t!("Yeniden adlandır…"), L::Pencil, rename));
            items.push(at(t!("Paylaşmak için dosyaya kaydet…"), L::Share2, share));
        }
        items.push(show());
        items.push(Item::Separator);
        items.push(at(t!("Sil…"), L::Trash, delete));
        items
    }));
    let mark = if is_on { Some(chip(p, t!("açık"), true)) } else if e.before { Some(chip(p, t!("kendiliğinden kaydedildi"), false)) } else { None };
    let line = details([theme_words(preset), Some(saved_line(preset))]);
    row(picture(p, &preset.colors, 54.), name, mark, line, p, buttons).into_any_element()
}

// ---------------------------------------------------------------- the summary

/// What stands over the summary and does not scroll with it: the preset's name and the two buttons, in sight however long the list
/// and however narrow the window. `None`: the summary is not shown.
pub(crate) fn summary_head(p: &Palette, cx: &mut App) -> Option<AnyElement> {
    let busy = state(cx).busy;
    let sum = state(cx).summary.as_ref()?;
    let preset = &sum.review.preset;
    let n = chosen(sum);
    let crumb = |i: usize, text: String| {
        h_flex()
            .id(("preset-crumb", i))
            .gap_1()
            .items_center()
            .cursor_pointer()
            .hover(|s| s.text_color(p.text))
            .on_click(|_, _, cx| {
                close_summary(cx);
            })
            .child(text)
            .child(Icon::new(L::ChevronRight).size(icon::SM))
    };
    let back = if sum.review.ours { String::new() } else { t!("şimdiki ayarlar “Önce: {x}” adıyla kaydedilir").replace("{x}", &preset.name) };
    let label = if busy { t!("Uygulanıyor…").to_string() } else if n == 0 { t!("Uygula").to_string() } else { plural(n, t!("1 değişikliği uygula"), t!("{n} değişikliği uygula")) };
    let none = sum.taken.is_empty();
    Some(
        v_flex()
            .w_full()
            .max_w(px(980.))
            .flex_shrink_0()
            .px_6()
            .pt_5()
            .pb(space::MD)
            .gap_2()
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .items_center()
                    .text_sm()
                    .text_color(p.text_secondary)
                    .child(crumb(0, t!("Sistem").into()))
                    .child(crumb(1, t!("Ön ayarlar").into()))
                    .child(div().min_w_0().whitespace_normal().child(preset.name.clone())),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_x(space::LG)
                    .gap_y(space::SM)
                    .items_center()
                    .flex_wrap()
                    .child(
                        h_flex().flex_1().min_w(px(WORDS_MIN + 100.)).gap(space::LG).items_center().child(picture(p, &preset.colors, 64.)).child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(typography::TITLE.apply(div()).whitespace_normal().child(t!("“{x}” uygulansın mı?").replace("{x}", &preset.name)))
                                .child(typography::CAPTION.apply(div()).whitespace_normal().text_color(p.text_secondary).child(details([Some(saved_line(preset)), Some(back)]))),
                        ),
                    )
                    .child(beside(
                        h_flex()
                            .gap_2()
                            // (`action`, not `button`: it shows when the keyboard is on it)
                            .child(crate::addons_page::action("preset-cancel", p, t!("İptal"), false, |_, cx| {
                                close_summary(cx);
                            }))
                            .child(div().when(busy || none, |d| d.opacity(0.5)).child(primary("preset-apply", p, label, move |window, cx| {
                                if !none {
                                    apply(window, cx);
                                }
                            })))
                            .into_any_element(),
                    )),
            )
            .into_any_element(),
    )
}

/// The keyboard on the summary: the handle its page follows. At its first draw it takes the keyboard.
pub(crate) fn summary_focus(window: &mut Window, cx: &mut App) -> Option<FocusHandle> {
    let was = window.focused(cx);
    let sum = state(cx).summary.as_mut()?;
    let focus = sum.focus.clone();
    if std::mem::take(&mut sum.take_focus) {
        sum.before = was;
        focus.focus(window, cx);
    }
    Some(focus)
}

/// After the summary the keyboard goes back to where it was, unless the user has taken it elsewhere meanwhile. Left on a page that is
/// gone, the window's keys did nothing until the next click.
pub(crate) fn keyboard_back(window: &mut Window, cx: &mut App) {
    if !cx.try_global::<State>().and_then(|s| s.left.as_ref()).is_some_and(|(page, _)| page.contains_focused(window, cx)) {
        return;
    }
    if let Some((_, before)) = state(cx).left.take() {
        before.focus(window, cx);
    }
}

/// Enter puts the preset on, Escape goes back to the list; Tab and Space are the rows' own. On a button Enter is the button's.
pub(crate) fn summary_key(ev: &KeyDownEvent, on_page: bool, window: &mut Window, cx: &mut App) {
    if ev.keystroke.modifiers.modified() {
        return;
    }
    match ev.keystroke.key.as_str() {
        "escape" => {
            close_summary(cx);
            cx.stop_propagation();
        }
        "enter" if on_page => {
            if state(cx).summary.as_ref().is_some_and(|s| !s.taken.is_empty()) {
                apply(window, cx);
            }
            cx.stop_propagation();
        }
        _ => {}
    }
}

fn change(cx: &mut App, f: impl FnOnce(&mut Summary)) {
    let st = state(cx);
    if st.busy {
        return;
    }
    if let Some(sum) = st.summary.as_mut() {
        f(sum);
    }
    cx.refresh_windows();
}

fn flip(set: &mut HashSet<Part>, part: Part) {
    if !set.remove(&part) {
        set.insert(part);
    }
}

fn heading(p: &Palette, text: &str) -> AnyElement {
    typography::LABEL.apply(div()).pb(space::XS).text_color(p.text).child(text.to_string()).into_any_element()
}

/// The summary's page: what will change, part by part, and what will not carry over; beside each other where there is room.
pub(crate) fn summary(p: &Palette, cx: &mut App) -> Option<Vec<AnyElement>> {
    let wide = crate::settings_view::content_width(cx) >= 720.;
    let sum = state(cx).summary.as_ref()?;
    let mut changes = v_flex().flex_1().min_w_0().gap_2().child(heading(p, t!("Değişecekler")));
    changes = changes.children(weaker_card(p, sum)).children(theme_card(p, sum)).children(text_card(p, sum));
    if sum.parts.is_empty() {
        if chosen(sum) == 0 && sum.weaker.is_empty() && text_change(sum).is_empty() {
            changes = changes.child(shell(p).px(space::LG).py(space::MD).child(typography::BODY.apply(div()).whitespace_normal().child(t!("Bütün ayarlar zaten bu ön ayardaki gibi."))));
        }
    } else {
        let mut list = shell(p);
        for (i, part) in sum.parts.iter().enumerate() {
            list = list.when(i > 0, |d| d.child(div().h(px(1.)).bg(p.border))).child(part_row(p, part, sum.taken.contains(&part.part), sum.open.contains(&part.part)));
        }
        changes = changes.child(list);
    }
    let left = (!sum.left.is_empty()).then(|| left_card(p, &sum.left));
    let columns = if wide { h_flex().w_full().items_start().gap(space::LG) } else { v_flex().w_full().gap(space::LG) };
    Some(vec![
        columns
            .child(if wide { changes } else { changes.w_full().flex_none() })
            .children(left.map(|l| if wide { div().w(px(300.)).flex_shrink_0().child(l) } else { div().w_full().child(l) }))
            .into_any_element(),
    ])
}

/// A box with words, which are the box's: a click on them ticks it. Enter is "apply" on this page, also with the keyboard on a box;
/// Space ticks it.
fn tick(id: usize, p: &Palette, on: bool, words: impl Into<SharedString>, run: impl Fn(&mut App) + 'static) -> Stateful<Div> {
    let words = words.into();
    let ring = p.text;
    h_flex()
        .id(("preset-tick", id))
        .flex_1()
        .min_w_0()
        .gap(space::MD)
        .items_center()
        // (room for the ring of the keyboard, with the box where it was)
        .px(px(6.))
        .ml(px(-7.))
        .py(space::XS)
        .cursor_pointer()
        .tab_index(0)
        .rounded(theme::RADIUS_SM)
        .border_1()
        .border_color(transparent_black())
        .focus_visible(move |s| s.border_color(ring))
        .on_key_down(|ev, window, cx| {
            if ev.keystroke.key == "enter" {
                window.prevent_default();
                summary_key(ev, true, window, cx);
            }
        })
        .on_click(move |_, _, cx| run(cx))
        .child(crate::disk_usage::check_box(("preset-tick-box", id), on, false, p, words.clone()))
        .child(typography::BODY.apply(div()).min_w_0().whitespace_normal().when(!on, |d| d.text_color(p.text_secondary)).child(words))
}

/// What in the parts taken would protect less against losing files or unsaved work: first on the page, and taken only with its own tick.
fn weaker_card(p: &Palette, sum: &Summary) -> Option<AnyElement> {
    let words: Vec<&'static str> = sum.weaker.iter().filter(|(part, _)| sum.taken.contains(part)).map(|(_, w)| *w).collect();
    if words.is_empty() {
        return None;
    }
    let line = |w: &'static str| div().text_sm().whitespace_normal().text_color(p.text_secondary).child(w);
    Some(
        shell(p)
            .border_color(amber(p))
            .child(
                h_flex()
                    .w_full()
                    .px(space::LG)
                    .py(space::SM)
                    .gap(space::MD)
                    .items_center()
                    .child(tick(Part::ALL.len(), p, sum.weaken, t!("Veri kaybına karşı korumayı azalt"), |cx| change(cx, |s| s.weaken = !s.weaken)))
                    .child(Icon::new(L::TriangleAlert).size(icon::MD).text_color(amber(p))),
            )
            .child(v_flex().pl(px(44.)).pr(space::LG).pb(space::MD).gap(space::SM).children(words.into_iter().map(line)))
            .into_any_element(),
    )
}

/// The size of the text, with a tick of its own: someone who needs larger text can take the rest of the look without it.
fn text_card(p: &Palette, sum: &Summary) -> Option<AnyElement> {
    let lines = text_change(sum);
    let row = || tick(Part::ALL.len() + 1, p, sum.take_text, lines.join(" · "), |cx| change(cx, |s| s.take_text = !s.take_text));
    (!lines.is_empty()).then(|| shell(p).child(h_flex().w_full().px(space::LG).py(space::SM).items_center().child(row())).into_any_element())
}

fn amber(p: &Palette) -> Hsla {
    rgb(if p.dark { 0xf2c661 } else { 0x9d5d00 }).into()
}

fn theme_card(p: &Palette, sum: &Summary) -> Option<AnyElement> {
    let r = &sum.review;
    if !r.plan.changes.iter().any(|c| c.name == THEME) && r.theme != ThemeHere::Differs {
        return None;
    }
    let name = r.preset.theme.as_ref().map(|t| t.name.clone()).unwrap_or_default();
    let (title, line) = match &r.theme {
        ThemeHere::None => (t!("Temasız").to_string(), t!("Ön ayarda tema yok, şimdiki tema kapanır.")),
        ThemeHere::Same(_) => (format!("{} {name}", t!("Tema")), t!("Bu bilgisayarda var.")),
        ThemeHere::New => (format!("{} {name}", t!("Tema")), t!("Burada yok. Ön ayarla birlikte gelir.")),
        ThemeHere::Differs => (format!("{} {name}", t!("Tema")), t!("Burada aynı adda başka bir sürümü var. Ön ayardaki onun yanına konur, buradaki olduğu gibi kalır.")),
        ThemeHere::Absent => return None,
    };
    let choice = (r.theme == ThemeHere::Differs).then(|| {
        let options: [SharedString; 2] = [t!("Ön ayardaki").into(), t!("Buradaki").into()];
        let ring = p.text;
        div().px(space::LG).pb(space::MD).child(
            // (one stop for Tab; the arrows and Space choose)
            div()
                .id("preset-theme-choice")
                // (keeps the arrows from the file list's shortcuts)
                .key_context(crate::actions::SLIDER_CTX)
                .tab_index(0)
                .rounded(theme::RADIUS_SM)
                .border_1()
                .border_color(transparent_black())
                .focus_visible(move |s| s.border_color(ring))
                .on_key_down(|ev, window, cx| match ev.keystroke.key.as_str() {
                    "left" | "right" | "space" if !ev.keystroke.modifiers.modified() => {
                        change(cx, |s| s.keep_theme = !s.keep_theme);
                        cx.stop_propagation();
                    }
                    _ => summary_key(ev, true, window, cx),
                })
                .child(crate::prompt::segmented("preset-theme", &options, usize::from(sum.keep_theme), p, |i, _, cx| change(cx, |s| s.keep_theme = i == 1))),
        )
    });
    let dim = !sum.taken.contains(&Part::Look);
    Some(shell(p).when(dim, |d| d.opacity(0.5)).child(row(picture(p, &r.preset.colors, 54.), title, None, line.into(), p, Vec::new())).children(choice).into_any_element())
}

fn part_row(p: &Palette, part: &PartLines, taken: bool, open: bool) -> AnyElement {
    let (which, ring) = (part.part, p.text);
    let head = h_flex()
        .w_full()
        .px(space::LG)
        .py(space::SM)
        .gap(space::MD)
        .items_center()
        // (a click on the words ticks the box; the count and the arrow open the list)
        .child(tick(which as usize, p, taken, part_name(which), move |cx| change(cx, |s| flip(&mut s.taken, which))))
        .child(
            h_flex()
                .id(("preset-part-open", which as usize))
                .flex_shrink_0()
                .gap_2()
                .px(px(6.))
                .mr(px(-7.))
                .py(space::XS)
                .items_center()
                .cursor_pointer()
                .tab_index(0)
                .rounded(theme::RADIUS_SM)
                .border_1()
                .border_color(transparent_black())
                .focus_visible(move |s| s.border_color(ring))
                .text_sm()
                .text_color(p.text_secondary)
                .hover(|s| s.text_color(p.text))
                .on_click(move |_, _, cx| change(cx, |s| flip(&mut s.open, which)))
                .child(plural(part.count, t!("1 değişiklik"), t!("{n} değişiklik")))
                .child(Icon::new(if open { L::ChevronDown } else { L::ChevronRight }).size(icon::SM)),
        );
    let lines = open.then(|| {
        let named = part.lines.iter().map(|l| {
            let words = h_flex().gap_1().flex_wrap().text_sm().text_color(p.text_secondary);
            match (&l.from, &l.to) {
                (Some(from), Some(to)) => words.child(format!("{}: {from} →", l.title)).child(div().text_color(p.text).child(to.clone())),
                (None, Some(to)) => words.child(format!("{}:", l.title)).child(div().text_color(p.text).child(to.clone())),
                _ => words.child(l.title.clone()),
            }
        });
        let n: usize = part.rest.iter().map(|r| r.1).sum();
        let pages: Vec<String> = part.rest.iter().filter(|r| !r.0.is_empty()).map(|(page, n)| format!("{page} {n}")).collect();
        let rest = (n > 0).then(|| {
            let lead = if part.lines.is_empty() { plural(n, t!("1 ayar"), t!("{n} ayar")) } else { plural(n, t!("ve 1 ayar daha"), t!("ve {n} ayar daha")) };
            div().text_sm().whitespace_normal().text_color(p.text_secondary).child(if pages.is_empty() { lead } else { format!("{lead}: {}", pages.join(", ")) })
        });
        v_flex().pl(px(44.)).pr(space::LG).pb(space::MD).gap(space::SM).children(named).children(rest)
    });
    v_flex().w_full().child(head).children(lines).into_any_element()
}

fn left_card(p: &Palette, rows: &[LeftRow]) -> AnyElement {
    let amber = amber(p);
    let mut list = shell(p);
    for (i, r) in rows.iter().enumerate() {
        list = list.when(i > 0, |d| d.child(div().h(px(1.)).bg(p.border))).child(
            h_flex().px(space::LG).py(space::MD).gap(space::LG).items_center().child(Icon::new(r.icon).size(icon::LG).text_color(p.text)).child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(space::XXS)
                    .child(typography::BODY.apply(div()).whitespace_normal().child(r.title.clone()))
                    .child(typography::CAPTION.apply(div()).whitespace_normal().text_color(p.text_secondary).child(r.why.clone())),
            ),
        );
    }
    v_flex()
        .gap_2()
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .pb(space::XS)
                .child(Icon::new(L::TriangleAlert).size(icon::MD).text_color(amber))
                .child(typography::LABEL.apply(div()).min_w_0().whitespace_normal().text_color(amber).child(t!("Bu bilgisayara geçmeyecekler"))),
        )
        .child(list)
        .child(typography::CAPTION.apply(div()).whitespace_normal().text_color(p.text_secondary).child(t!("Bu değerler ön ayarda kalır ve çalıştıkları yerde kullanılır.")))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    // (by name: `gpui::*` has a `test` of its own)
    use super::super::{Label, Part, Places, System, part_named};
    use super::{HashSet, LookSettings, Palette, Settings, Value, color, colors_of, left_rows, part_lines, part_name, text_lines, weaker_words};

    #[test]
    fn only_a_plain_colour_is_drawn() {
        assert!(color("#a1B2c3").is_some());
        for bad in ["", "#", "a1b2c3", "#a1b2c", "#a1b2c3ff", "#+1b2c3", "#ééé", "url(x)"] {
            assert!(color(bad).is_none(), "{bad}");
        }
        let p = Palette::dark();
        let colors = colors_of(&p);
        assert!(colors.len() == 4 && colors.iter().all(|c| color(c).is_some()), "{colors:?}");
    }

    #[test]
    fn every_change_is_named_or_counted() {
        let dir = std::env::temp_dir().join(format!("rf-presets-words-{}", std::process::id()));
        let at = |n: &str| dir.join(n);
        let places = Places { themes: at("themes"), icon_packs: at("icons"), presets: at("presets"), profile: String::new() };
        let mut from = Settings { text_percent: 112, show_hidden: true, ..Default::default() };
        (from.show_statusbar, from.scrollbar_always) = (!from.show_statusbar, !from.scrollbar_always);
        from.git_path = r"C:\nowhere\git.exe".into();
        let (plain, look) = (Settings::default(), LookSettings::default());
        let label = Label { name: "P".into(), device: String::new(), colors: Vec::new() };
        let file = super::super::save_new(&places.presets, &label, &Part::ALL, &from, &look, &places).unwrap().file;
        let r = super::super::review(&file, &plain, &look, &places).unwrap();
        let parts = part_lines(&r, &plain, &look);
        // (a page's own test holds the counts: here that nothing is lost between the names and the counts)
        // (one is the text's size, which has a row of its own)
        assert_eq!(parts.iter().map(|p| p.count).sum::<usize>() + 1, r.plan.changes.len());
        assert_eq!(text_lines((100, 0), r.text_sizes(&plain, false, &places)).len(), 1);
        for part in &parts {
            assert!(part.lines.len() + part.rest.iter().map(|r| r.1).sum::<usize>() <= part.count);
            assert!(part.rest.iter().all(|r| !r.0.is_empty()), "{part:?}");
        }
        let left = left_rows(&r, System::Windows);
        assert!(left.len() == 1 && left[0].title.contains("git.exe"), "{left:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_text_size_is_said_only_where_it_changes() {
        assert!(text_lines((112, 0), (112, 0)).is_empty());
        let pct = crate::i18n::pct;
        let both = text_lines((125, 0), (93, 87));
        assert!(both.len() == 2 && both[0].ends_with(&format!(": {} → {}", pct(125.), pct(93.))) && both[1].ends_with(&format!(" → {}", pct(87.))), "{both:?}");
    }

    #[test]
    fn every_guard_says_in_words_what_it_gives_up() {
        for (name, _) in super::super::GUARDS {
            assert!(!weaker_words(name, &Value::Null).is_empty(), "{name}");
        }
        assert_ne!(weaker_words("confirm_delete", &"never".into()), weaker_words("confirm_delete", &"permanentonly".into()));
    }

    #[test]
    fn every_part_has_a_name() {
        let names: HashSet<&str> = Part::ALL.into_iter().map(part_name).collect();
        assert_eq!(names.len(), Part::ALL.len());
        assert!(Part::ALL.into_iter().all(|p| super::super::names().any(|n| part_named(n) == Some(p))), "a part nothing is in");
    }
}
