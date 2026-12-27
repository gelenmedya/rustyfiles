//! The Overview (notes/settings-redesign/design.md 1.H and 4.10, step M26): the page Settings opens on the first time.
//!
//! No setting lives here. The panes on the left draw the settings people asked about most as mirrors of their homes: the same
//! control, written through the same setter, so this is one of the three places that may draw a setting twice (design 1.0, 6.10).
//! While the Dock is off, one row stands for the settings that do nothing without it. On the right are the hero switches of the big
//! features, and "Recently changed": the last changes, made anywhere, with an Undo. The page resets nothing as a whole (a changed
//! setting has its own arrow), and the search does not note it (it finds each setting at its home only): the rows are the panes' own
//! (`settings_panes`), not the cards that note themselves.

use std::cell::RefCell;

use gpui::{App, AnyElement, InteractiveElement as _, IntoElement, ParentElement, StatefulInteractiveElement as _, Styled, Window, div, px};
use rf_ui::tokens::{icon, space, typography};
use rf_ui::{FluentBuilder as _, Icon, IconName as L, h_flex, v_flex};

use crate::settings::{self, Settings};
use crate::settings_changed::Changed;
use crate::settings_nav::{Place, Sub};
use crate::settings_panes::{self as panes, Row};
use crate::settings_view::{button, mark_found, open_place, path_text};
use crate::t;
use crate::theme::{self, Palette};

/// The pane of the page a tile stands in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Group {
    Windows,
    Look,
    Menu,
    Dock,
}

/// One of the most asked settings: the spec it mirrors, its home's field or a preset of a page (design 4.1 ids).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tile {
    pub id: &'static str,
    pub group: Group,
    /// The title, where the home is not a row the registry names (a preset's card, a part that has no switch yet); else the
    /// row's own title is the tile's.
    pub title: Option<&'static str>,
    /// The page, where it is not the field's home (a preset's).
    pub home: Option<Sub>,
}

const fn tile(id: &'static str, group: Group, title: Option<&'static str>, home: Option<Sub>) -> Tile {
    Tile { id, group, title, home }
}

/// The twelve the FAQ is asked about most (design 1.H), in the order their panes list them.
pub(crate) const MOST_ASKED: [Tile; 12] = [
    tile("preset:run_mode", Group::Windows, Some("rustyfiles nasıl çalışsın"), Some(Sub::WindowsExplorer)),
    tile("launch_in_new_window", Group::Windows, Some("Başka programlardan açılan klasörler şurada açılsın"), None),
    tile("beta_updates", Group::Windows, Some("Güncelleme kanalı"), None),
    tile("preset:glass", Group::Look, Some("Cam"), Some(Sub::AppearanceGlass)),
    tile("desktop_live_wallpaper", Group::Look, None, None),
    tile("menu_show_all", Group::Menu, Some("Tüm komutları göster"), None),
    tile("dock_magnify", Group::Dock, None, None),
    tile("dock_apps_left", Group::Dock, None, None),
    tile("shell_taskbar_fully_hidden", Group::Dock, None, None),
    // (the switcher's own switch since M28, the Alt+Tab page's hero)
    tile("shell_own_switcher", Group::Dock, None, None),
    tile("dock_hyperisland", Group::Dock, None, None),
    tile("dock_tray_all_icons", Group::Dock, None, None),
];

/// The features' hero switches (design 4.10): the field (or `org:` the organizer's own file), the name, the icon. HyperIsland's
/// stands in the Dock pane, so that no value is on the page twice.
pub(crate) const FEATURES: [(&str, &str, L); 7] = [
    ("directlook_enabled", "DirectLook", L::Eye),
    ("quick_search", "HyperSearch", L::Search),
    ("shell_desktop_cover", "Masaüstü", L::Monitor),
    ("dock_enabled", "Dock", L::PanelBottom),
    ("cursor_blur", "HyperMouse", L::MousePointer),
    ("ferry_enabled", "Ferry", L::Send),
    ("org:auto_enabled", "Dosya düzenleyici", L::WandSparkles),
];

/// How many of the last changes are kept (design 6.8), and how many the page shows.
const RECENT_KEPT: usize = 20;
const RECENT_SHOWN: usize = 3;

/// The settings to new versions' settings: what the last update added or renamed, shown with a dot (design 4.10). Empty until a
/// release fills it (M31 draws the dots in the pages too); the part is left out while it is empty.
pub(crate) const NEW_IN: &[(&str, &str)] = &[];

/// Whether the row with this title (as shown) is a setting the running version added or renamed: its title gets the dot (design
/// 4.3, M31). Nothing to look up while the table is empty; else the titles are worked out once per language.
pub(crate) fn is_new_title(title: &str) -> bool {
    if NEW_IN.is_empty() {
        return false;
    }
    thread_local! {
        static NEW_TITLES: RefCell<Option<(crate::i18n::Lang, Vec<String>)>> = const { RefCell::new(None) };
    }
    let lang = crate::i18n::active();
    NEW_TITLES.with(|n| {
        let mut n = n.borrow_mut();
        if n.as_ref().is_none_or(|(l, _)| *l != lang) {
            let titles = NEW_IN
                .iter()
                .filter(|(_, v)| new_in_this_version(v, env!("CARGO_PKG_VERSION")))
                .filter_map(|(f, _)| crate::settings_view::row_of_id(f).and_then(|r| r.1))
                .collect();
            *n = Some((lang, titles));
        }
        n.as_ref().is_some_and(|(_, t)| t.iter().any(|x| x == title))
    })
}

/// Whether a `NEW_IN` version is the running one (a beta of it counts: "1.3.5-beta.1" is new in 1.3.5).
fn new_in_this_version(version: &str, running: &str) -> bool {
    let core = |v: &str| v.trim().trim_start_matches('v').split(['-', '+']).next().unwrap_or("").to_string();
    core(version) == core(running)
}

/// A tile's page, its title as shown, and the title its row is marked by there (`None`: a page with no row of it).
fn target(t: &Tile) -> (Sub, String, Option<String>) {
    if t.title.is_none() {
        if let Some((sub, Some(title))) = crate::settings_view::row_of_id(t.id) {
            return (sub, title.clone(), Some(title));
        }
    }
    let sub = t.home.or_else(|| crate::settings_reset::sub_of_field(t.id)).unwrap_or(Sub::Overview);
    let title = crate::i18n::t(t.title.unwrap_or(t.id)).to_string();
    (sub, title.clone(), Some(title))
}

/// A tile's live control (`None`: the tile only goes to its home).
fn control_of(id: &'static str, p: &Palette, s: &Settings) -> Option<AnyElement> {
    use crate::settings_view::{glass_preset_select, launch_window_control, sw, switch, update_channel_control};
    match id {
        "preset:run_mode" => None,
        "preset:glass" => Some(glass_preset_select(p, s)),
        "beta_updates" => Some(update_channel_control(p, s)),
        "menu_show_all" => Some(sw("menu-all", p, s.menu_show_all, |s, v| s.menu_show_all = v)),
        "launch_in_new_window" => Some(launch_window_control(p, s)),
        "desktop_live_wallpaper" => {
            let (on, set) = crate::desktop_page::switch_of(s, id)?;
            Some(switch("desktop-live-wallpaper", p, on, move |_, cx| settings::update(cx, |s| set(s, !on))))
        }
        _ => crate::dock_page::mirror(p, s, id).map(|(control, _)| control),
    }
}

/// What a tile's name does not say, behind its info button; most say enough.
fn info_of(id: &str, s: &Settings) -> Option<&'static str> {
    match id {
        "preset:glass" => Some(t!("HyperGlass ekran görüntülerine, kayıtlara ve ekran paylaşımına (OBS, Discord aramaları) girmez. Bunlar için “Cam yok”u seçin.")),
        "beta_updates" if crate::installer::is_beta(env!("CARGO_PKG_VERSION")) && s.beta_updates == settings::UpdateChannel::Stable => {
            Some(t!("Bu kopya bir test sürümüdür: kanal Kararlı olsa da kendi kanalının sonraki sürümlerini alır, kararlı sürüm çıkınca ona geçer."))
        }
        "beta_updates" => Some(t!("Kararlı yalnızca yayınlanan sürümleri alır, Canary betaları da, Nightly günlük yapıları da (bozulabilirler). Kararlı'ya dönünce, bir sonraki kararlı sürüm çıkana kadar şimdiki kanalın güncellemeleri gelmeye devam eder.")),
        "menu_show_all" => Some(t!("Kapalıyken seyrek kullanılan komutlar (Kısayol oluştur, Yolu kopyala, Disk kullanımı…) Shift+sağ tıkla ya da Shift+F10 ile gelir.")),
        "dock_apps_left" | "dock_hyperisland" | "dock_tray_all_icons" | "shell_taskbar_fully_hidden" => crate::dock_page::entries().into_iter().find(|e| e.field == id)?.desc,
        _ => None,
    }
}

/// What a Dock tile waits for with these settings (`None`: nothing, or no setting of the Dock's).
fn waits_for(id: &str, s: &Settings) -> Option<crate::settings_spec::Needs> {
    crate::dock_page::entries().into_iter().find(|e| e.field == id).map(|e| e.needs).filter(|n| !n.met(s))
}

/// The tiles of a pane that this system has, as (index in [`MOST_ASKED`], tile): those drawn as rows, and those that one row stands
/// for while the Dock is off. `targets` as [`target`] gives them, in the tiles' order.
fn split(group: Group, s: &Settings, targets: &[(Sub, String, Option<String>)]) -> (Vec<(usize, &'static Tile)>, Vec<(usize, &'static Tile)>) {
    MOST_ASKED
        .iter()
        .enumerate()
        .filter(|(i, t)| t.group == group && crate::settings_nav::on_this_system(targets[*i].0))
        .partition(|(_, t)| s.dock_enabled || waits_for(t.id, s).is_none())
}

/// The arrow of a tile that is not on its default (`None`: it is, or it has none, as how rustyfiles runs).
fn reset_of(i: usize, id: &'static str, p: &Palette, s: &Settings, changed: &[Changed]) -> Option<AnyElement> {
    use crate::settings_spec::reset_label;
    if id == "preset:glass" {
        let default = crate::glass_preset::of(&Settings::default())?;
        if crate::glass_preset::of(s) == Some(default) {
            return None;
        }
        let tip = reset_label(Some(crate::settings_view::glass_preset_name(Some(default))));
        return Some(panes::reset_arrow(("ov-reset", i), p, tip, move |_, cx| settings::update(cx, |s| crate::glass_preset::apply(s, default))));
    }
    let row = changed.iter().find(|c| c.action.is_none() && c.fields.contains(&id))?;
    let default = row.default.clone().or_else(|| default_words(id));
    let fields = row.fields.clone();
    Some(panes::reset_arrow(("ov-reset", i), p, reset_label(default.as_deref()), move |_, cx| {
        if let Some(back) = crate::settings_changed::reset_row(cx.global::<Settings>(), &fields) {
            settings::update(cx, move |s| *s = back);
        }
    }))
}

/// The default of a list that the registry has no words for.
fn default_words(id: &str) -> Option<String> {
    let d = Settings::default();
    match id {
        "beta_updates" => crate::settings_view::update_channels().into_iter().find(|(c, _)| *c == d.beta_updates).map(|(_, l)| l),
        "launch_in_new_window" => crate::settings_view::launch_window_choices().into_iter().find(|(c, _)| *c == d.launch_in_new_window).map(|(_, l)| l),
        _ => None,
    }
}

/// Opens a page and marks the row there, as a search result does.
fn go(sub: Sub, mark: Option<String>, window: &mut Window, cx: &mut App) {
    open_place(Place::sub(sub), cx);
    if let Some(m) = mark {
        mark_found(m, window, cx);
    }
    window.refresh();
}

/// The chevron that goes to a setting's home, with the home's path as its tip.
pub(crate) fn go_button(p: &Palette, id: (&'static str, usize), sub: Sub, mark: Option<String>) -> AnyElement {
    let pp = *p;
    div()
        .id(id)
        .flex_shrink_0()
        .p_1()
        .rounded(theme::RADIUS_SM)
        .cursor_pointer()
        .hover(move |d| d.bg(pp.pressed))
        .tooltip(move |_, cx| rf_ui::tooltip::text(path_text(sub), cx))
        .child(Icon::new(L::ChevronRight).size(icon::SM).text_color(p.text_secondary))
        .on_click(move |_, window, cx| go(sub, mark.clone(), window, cx))
        .into_any_element()
}

/// A value that is changed on its own page: the words and a chevron, which go there.
fn go_link(p: &Palette, id: (&'static str, usize), words: String, sub: Sub, mark: Option<String>) -> AnyElement {
    let pp = *p;
    h_flex()
        .id(id)
        .px(space::SM)
        .py(space::XS)
        .gap(space::XS)
        .items_center()
        .rounded(theme::RADIUS_SM)
        .cursor_pointer()
        .tab_index(0)
        .hover(move |d| d.bg(pp.pressed))
        .tooltip(move |_, cx| rf_ui::tooltip::text(path_text(sub), cx))
        .child(typography::BODY.apply(div()).child(words))
        .child(Icon::new(L::ChevronRight).size(icon::SM).text_color(p.text_secondary))
        .on_click(move |_, window, cx| go(sub, mark.clone(), window, cx))
        .into_any_element()
}

/// A pane's rows: its settings, or for those that wait for the Dock one row that names them and turns it on.
fn group_rows(group: Group, p: &Palette, s: &Settings, changed: &[Changed], cx: &mut App) -> Vec<AnyElement> {
    let targets = drawn(s, |d| d.tiles.clone());
    let (shown, waiting) = split(group, s, &targets);
    let mut rows = Vec::new();
    for (i, t) in shown {
        let (sub, title, mark) = targets[i].clone();
        let control = control_of(t.id, p, s).unwrap_or_else(|| {
            let words = if t.id == "preset:run_mode" { crate::settings_view::run_mode_words_now(s, cx).unwrap_or_default() } else { "" };
            go_link(p, ("ov-go", i), words.to_string(), sub, mark)
        });
        rows.push(panes::row(
            p,
            Row {
                title: title.into(),
                info: info_of(t.id, s).map(Into::into),
                // (a part of the Dock that is off: the control is dimmed, and this says why)
                note: waits_for(t.id, s).map(|n| n.reason().into()),
                child: false,
                reset: reset_of(i, t.id, p, s, changed),
                control,
            },
        ));
    }
    if !waiting.is_empty() {
        let names: Vec<String> = waiting.iter().map(|(i, _)| targets[*i].1.clone()).collect();
        rows.push(panes::row(
            p,
            Row {
                title: t!("Bunlar için Dock gerekir").into(),
                info: None,
                note: Some(names.join(" · ").into()),
                child: false,
                reset: None,
                control: button("ov-dock-on", p, t!("Dock'u aç"), |window, cx| set_feature("dock_enabled", true, window, cx)),
            },
        ));
    }
    rows
}

/// A row of the right column: what it is about, and what stands at the right.
fn side_row(words: impl IntoElement, right: AnyElement) -> AnyElement {
    h_flex()
        .w_full()
        .min_h(px(44.))
        .px(space::MD)
        .py(space::SM)
        .gap_x(space::SM)
        .gap_y(space::XS)
        .items_center()
        .flex_wrap()
        .child(div().flex_1().min_w(px(crate::settings_view::WORDS_MIN)).child(words))
        .child(crate::settings_view::beside(right))
        .into_any_element()
}

/// The last changes, each with its Undo.
fn recent_side(p: &Palette, s: &Settings) -> AnyElement {
    let rows = drawn(s, |d| d.recent.clone());
    let shown: Vec<(usize, Sub, String, Option<String>)> =
        rows.into_iter().enumerate().filter_map(|(i, row)| row.and_then(|(sub, title, words)| Some((i, sub, title?, words)))).take(RECENT_SHOWN).collect();
    if shown.is_empty() {
        return typography::BODY.apply(div()).text_color(p.text_secondary).child(t!("Henüz bir ayar değiştirilmedi.")).into_any_element();
    }
    let rows = shown
        .into_iter()
        .filter_map(|(i, sub, title, words)| {
            let (field, old, at) = s.settings_recent.get(i)?.clone();
            let undo = button(("ov-undo", i), p, t!("Geri al"), move |window, cx| {
                let was = crate::settings_risky::win_key_on(cx);
                undo(&field, &old, cx);
                // (an undo that turns the Windows key back on asks as its switch does, design 4.9)
                crate::settings_risky::ask_if_win_key_turned_on(was, window, cx);
            });
            // (a value no short word says, a list or a text, is left out as the reset's list does; when and where are the tip)
            let was = words.map(|w| t!("Önceki değer: {v}").replace("{v}", &w));
            let tip = format!("{} · {}", path_text(sub), rf_core::format::datetime(at));
            let words = v_flex()
                .id(("ov-recent", i))
                .cursor_pointer()
                .tab_index(0)
                .tooltip(move |_, cx| rf_ui::tooltip::text(tip.clone(), cx))
                .child(typography::BODY.apply(div()).whitespace_normal().child(crate::settings_keys::title_now(&title, s)))
                .children(was.map(|w| typography::CAPTION.apply(div()).whitespace_normal().text_color(p.text_secondary).child(w)))
                .on_click(move |_, window, cx| go(sub, Some(title.clone()), window, cx));
            Some(side_row(words, undo))
        })
        .collect();
    panes::panel(p, rows)
}

/// The link to the Changed view (design 4.6, M29): every changed setting, grouped by page, each with its own reset.
fn all_changed_link(p: &Palette) -> AnyElement {
    h_flex()
        .id("ov-changed")
        .gap(space::XS)
        .items_center()
        .cursor_pointer()
        .tab_index(0)
        .text_color(panes::accent_on(p))
        .hover(|d| d.underline())
        .child(typography::BODY.apply(div()).child(t!("Değiştirdiğiniz her şeyi görün")))
        .child(Icon::new(L::ChevronRight).size(icon::SM))
        .on_click(|_, window, cx| {
            crate::settings_view::set_filter(Some(crate::settings_changed::Filter::Changed), None, cx);
            window.refresh();
        })
        .into_any_element()
}

/// The Overview's rows (its title and line are drawn by `settings_view::render`; the search box is at the top of the list of pages,
/// above them only when that list is a strip of icons).
pub(crate) fn page(p: &Palette, s: &Settings, cx: &mut App) -> Vec<AnyElement> {
    // (as the Dock's own pages: while rustyfiles is the Windows shell the Dock runs whatever its switch says)
    let effective;
    let s = if crate::dock_page::shell_holds_dock_on() && !s.dock_enabled {
        effective = Settings { dock_enabled: true, ..s.clone() };
        &effective
    } else {
        s
    };
    let changed = crate::settings_changed::changed_now(s);
    let mut left = Vec::new();
    for (group, key, ic, title) in [
        (Group::Windows, "ov-windows", L::AppWindow, "Windows"),
        (Group::Look, "ov-look", L::Palette, t!("Görünüş")),
        (Group::Menu, "ov-menu", L::Menu, t!("Sağ tıklama menüsü")),
        (Group::Dock, "ov-dock", L::PanelBottom, t!("Dock")),
    ] {
        let rows = group_rows(group, p, s, &changed, cx);
        // (a pane whose homes this system leaves out: the Dock's on Linux)
        if !rows.is_empty() {
            left.push(panes::pane(key, p, ic, title, true, rows));
        }
    }
    // New in this version (left out while the table is empty)
    if !NEW_IN.is_empty() {
        let rows = NEW_IN
            .iter()
            .enumerate()
            .filter_map(|(i, (field, _))| {
                let (sub, title) = crate::settings_view::row_of_id(field)?;
                let title = title?;
                let shown = crate::settings_keys::title_now(&title, s).into();
                Some(panes::row(p, Row { title: shown, info: None, note: None, child: false, reset: None, control: go_button(p, ("ov-new", i), sub, Some(title)) }))
            })
            .collect();
        left.push(panes::pane("ov-new", p, L::Sparkles, t!("Bu sürümde yeni"), true, rows));
    }
    let mut features = Vec::new();
    for (i, &(id, name, ic)) in FEATURES.iter().enumerate() {
        features.extend(feature_row(p, s, i, id, name, ic, cx));
    }
    let mut right = vec![panes::side_title(p, t!("Ana özellikler")), panes::panel(p, features), panes::side_title(p, t!("Son değiştirilenler")), recent_side(p, s)];
    // (DirectLook's own file counts too, issue 6082)
    if !changed.is_empty() || !crate::settings_changed::look_changed(&crate::look::config::get(cx).clone()).is_empty() {
        right.push(all_changed_link(p));
    }
    // (the page's column is 980 px at most with 24 px on either side: `settings_view::render`)
    let width = (crate::settings_view::content_width(cx) - 4.).max(0.);
    vec![panes::columns(width, 0.34, left, right)]
}

/// A feature's state: on, and whether its switch can be used now (the Dock's, while the shell holds it on, cannot).
fn feature_state(id: &str, s: &Settings, cx: &mut App) -> (bool, bool) {
    match id {
        "shell_desktop_cover" => crate::desktop_page::switch_of(s, id).map_or((false, false), |(on, _)| (on, true)),
        "directlook_enabled" => (s.directlook_enabled, true),
        "quick_search" => (s.quick_search, true),
        "cursor_blur" => (s.cursor_blur, true),
        "ferry_enabled" => (s.ferry_enabled, true),
        "org:auto_enabled" => (crate::organizer::state(cx).file.auto_enabled, true),
        _ => crate::dock_page::switch_of(s, id).map_or((false, false), |(on, live, _)| (on, live)),
    }
}

/// Turns a feature on or off through its hero switch's own path (DirectLook's wakes or ends its process, the organizer writes its
/// own file).
fn set_feature(id: &'static str, on: bool, window: &mut Window, cx: &mut App) {
    match id {
        "shell_desktop_cover" => {
            if let Some((_, set)) = crate::desktop_page::switch_of(cx.global::<Settings>(), id) {
                settings::update(cx, |s| set(s, on));
            }
        }
        "directlook_enabled" => crate::settings_view::set_directlook(on, window, cx),
        "quick_search" => settings::update(cx, |s| s.quick_search = on),
        "cursor_blur" => settings::update(cx, |s| s.cursor_blur = on),
        "ferry_enabled" => settings::update(cx, |s| s.ferry_enabled = on),
        "org:auto_enabled" => crate::organizer::update(cx, |f| f.auto_enabled = on),
        _ => {
            if let Some((_, _, set)) = crate::dock_page::switch_of(cx.global::<Settings>(), id) {
                settings::update(cx, |s| set(s, on));
            }
        }
    }
    window.refresh();
}

/// A feature's row (`None`: one this system does not have, the Dock and the desktop on Linux).
fn feature_row(p: &Palette, s: &Settings, i: usize, id: &'static str, name: &'static str, ic: L, cx: &mut App) -> Option<AnyElement> {
    if crate::settings_reset::sub_of_field(id).is_some_and(|sub| !crate::settings_nav::on_this_system(sub)) {
        return None;
    }
    let (on, usable) = feature_state(id, s, cx);
    let control = if usable { crate::settings_view::switch(("ov-feature", i), p, on, move |window, cx| set_feature(id, !on, window, cx)) } else { crate::settings_spec::inert_switch("ov-feature-held", p, on) };
    // (only the Dock's cannot be used, while the shell holds it on)
    let why = (!usable).then(|| t!("rustyfiles bu oturumda Windows kabuğu. Dock açık kalır, çünkü kapatılırsa görev çubuğu kalmaz. Explorer'a dönmek için kabuk modunu kapatıp yeniden oturum açın."));
    let words = v_flex()
        .child(
            h_flex()
                .gap(space::SM)
                .items_center()
                .child(Icon::new(ic).size(icon::MD).text_color(if on { panes::accent_on(p) } else { p.text_secondary }))
                .child(typography::BODY.apply(div()).min_w_0().child(crate::i18n::t(name))),
        )
        .children(why.map(|w| typography::CAPTION.apply(div()).whitespace_normal().text_color(p.text_secondary).child(w)));
    Some(side_row(words, div().when(!usable, |d| d.opacity(0.55)).child(control).into_any_element()))
}

thread_local! {
    /// The settings as Settings last drew them, as a table, with the change count they had (`settings::changes`): what the next draw
    /// compares with to see what changed. A draw with the same count changed nothing and serialises nothing.
    static SEEN: RefCell<Option<(u64, toml::Table)>> = const { RefCell::new(None) };
    /// What the page drew from the settings at a change count, so that a draw with no change since does not work it out again: the
    /// pages and titles of the tiles and of the last changes (each a walk of the Dock's, the desktop's and the labels' tables). The language is a setting, so its change is counted.
    static DRAWN: RefCell<Option<Drawn>> = const { RefCell::new(None) };
}

struct Drawn {
    changes: u64,
    tiles: Vec<(Sub, String, Option<String>)>,
    /// Each last change's page, title and old value in words (worked out for the rows shown only).
    recent: Vec<Option<(Sub, Option<String>, Option<String>)>>,
}

/// The page, the title and the old value in words of each of the last changes, in the list's order (`None`: no row names it now).
/// The old value is worked out for the rows the page shows, the first [`RECENT_SHOWN`] with a title: the settings as they were, with
/// that change put back, said as the row says its value.
fn recent_rows(s: &Settings) -> Vec<Option<(Sub, Option<String>, Option<String>)>> {
    let mut titled = 0;
    s.settings_recent
        .iter()
        .map(|(field, old, _)| {
            let (sub, title) = crate::settings_view::row_of_id(field)?;
            let words = if title.is_some() && titled < RECENT_SHOWN {
                titled += 1;
                with_old_value(s, field, old).and_then(|then| crate::settings_spec::value_words(field, &then))
            } else {
                None
            };
            Some((sub, title, words))
        })
        .collect()
}

/// [`Drawn`] for these settings, worked out again only when they changed since.
fn drawn<T>(s: &Settings, read: impl FnOnce(&Drawn) -> T) -> T {
    let changes = settings::changes();
    DRAWN.with(|d| {
        let mut d = d.borrow_mut();
        if d.as_ref().is_none_or(|d| d.changes != changes) {
            *d = Some(Drawn {
                changes,
                tiles: MOST_ASKED.iter().map(target).collect(),
                recent: recent_rows(s),
            });
        }
        read(d.as_ref().expect("just set"))
    })
}

/// Whether a changed field goes into "Recently changed": a setting with a row and a title (not state that the sidebar or a dialog
/// sets, nor bookkeeping or this PC's history, which no Undo should bring back).
fn recordable(field: &str) -> bool {
    use crate::settings_spec::Role;
    crate::settings_spec::place_of(field).is_some_and(|p| matches!(p.role, Role::Hero | Role::Top | Role::Child))
        && !crate::settings_reset::KEEP_PRIVATE.contains(&field)
        && crate::settings_view::row_of_id(field).is_some_and(|r| r.1.is_some())
}

/// The record a changed field is kept under and the fields that record holds: the field alone, or for a field of a merged choice
/// (the taskbar layout, the scroll choice) that choice's row with all its switches (`dock_page::merged_row_of`).
fn record_of(field: &str) -> (String, Vec<String>) {
    match crate::dock_page::merged_row_of(field) {
        Some((main, fields)) => (main.to_string(), fields.into_iter().map(str::to_string).collect()),
        None => (field.to_string(), vec![field.to_string()]),
    }
}

/// The list of last changes after `before` became `after` (`None`: nothing worth keeping changed): each changed record once, the
/// newest first with the values of its fields before the change as TOML lines (empty: the file had no key for them), at most
/// [`RECENT_KEPT`].
fn recorded(before: &toml::Table, after: &toml::Table, list: &[(String, String, i64)], now_ms: i64, keep: impl Fn(&str) -> bool) -> Option<Vec<(String, String, i64)>> {
    let mut changed: Vec<(String, Vec<String>)> =
        after.keys().chain(before.keys()).filter(|k| before.get(*k) != after.get(*k)).map(|k| record_of(k)).filter(|(key, _)| keep(key)).collect();
    changed.sort_unstable();
    changed.dedup();
    if changed.is_empty() {
        return None;
    }
    let mut out = list.to_vec();
    for (key, fields) in changed {
        out.retain(|(g, ..)| *g != key);
        let mut olds = toml::Table::new();
        for f in &fields {
            if let Some(v) = before.get(f) {
                olds.insert(f.clone(), v.clone());
            }
        }
        let old = if olds.is_empty() { String::new() } else { toml::to_string(&olds).unwrap_or_default() };
        out.insert(0, (key, old, now_ms));
    }
    out.truncate(RECENT_KEPT);
    Some(out)
}

/// `s` with the fields of `field`'s record back at the values a [`recorded`] line holds (a field the line has no value for loses
/// its key, as the file had none).
fn with_old_value(s: &Settings, field: &str, old: &str) -> Option<Settings> {
    let mut table = toml::Table::try_from(s).ok()?;
    let olds = toml::from_str::<toml::Table>(old).ok().unwrap_or_default();
    for f in record_of(field).1 {
        match olds.get(&f) {
            Some(v) => {
                table.insert(f, v.clone());
            }
            None => {
                table.remove(&f);
            }
        }
    }
    let mut back = Settings::parse_lenient_pub(&toml::to_string(&table).ok()?).ok()?;
    back.settings_recent.retain(|(f, ..)| f != field);
    Some(back)
}

fn undo(field: &str, old: &str, cx: &mut App) {
    let Some(back) = with_old_value(cx.global::<Settings>(), field, old) else {
        log::warn!("settings: the old value of {field} could not be put back");
        return;
    };
    settings::update(cx, move |s| *s = back);
    // (the undo is no change of its own to remember)
    let now = toml::Table::try_from(cx.global::<Settings>()).ok().map(|t| (settings::changes(), t));
    SEEN.with(|x| *x.borrow_mut() = now);
}

/// Called at each draw of Settings: what changed since the last draw goes into "Recently changed" (written after this draw). The
/// first draw only takes the settings as they are; a draw with no change since the last one does nothing.
pub(crate) fn note_changes(s: &Settings, cx: &mut App) {
    let changes = settings::changes();
    if SEEN.with(|x| x.borrow().as_ref().is_some_and(|(c, _)| *c == changes)) {
        return;
    }
    let Ok(now) = toml::Table::try_from(s) else { return };
    let Some((_, before)) = SEEN.with(|x| x.borrow_mut().replace((changes, now.clone()))) else { return };
    let at = chrono::Local::now().timestamp_millis();
    if let Some(list) = recorded(&before, &now, &s.settings_recent, at, recordable) {
        cx.defer(move |cx| settings::update(cx, |s| s.settings_recent = list));
    }
}

#[cfg(test)]
mod tests {
    use super::{FEATURES, Group, MOST_ASKED, recorded, split, target, waits_for, with_old_value};
    use crate::settings::Settings;
    use crate::settings_spec::{Role, place_of};

    /// Guard 11 of the design (5.2) for the Overview (M26): every tile and feature mirrors a setting that exists, and goes to that
    /// setting's home; a field's tile is not a home of its own (nothing is placed on the Overview, so it resets nothing).
    #[test]
    fn every_tile_points_at_an_existing_setting_and_its_home() {
        let en: std::collections::HashSet<&str> = crate::i18n_en::EN.iter().map(|(k, _)| *k).collect();
        let mut ids = std::collections::HashSet::new();
        for t in &MOST_ASKED {
            assert!(ids.insert(t.id), "{} has two tiles", t.id);
            let (sub, _, _) = target(t);
            if let Some(title) = t.title {
                assert!(en.contains(title), "{title} has no English");
                assert!(include_str!("settings_view.rs").contains(&format!("t!(\"{title}\")")), "{title} is the title of no row");
            }
            if t.id.starts_with("preset:") {
                assert!(t.home.is_some() && t.title.is_some(), "{}: a preset names its page and its card", t.id);
                continue;
            }
            let place = place_of(t.id).unwrap_or_else(|| panic!("{} is no setting", t.id));
            assert_ne!(place.role, Role::Bookkeeping, "{}", t.id);
            assert_eq!(Some(sub), crate::settings_reset::sub_of_field(t.id), "{}: the tile goes to another page than its home", t.id);
            assert!(t.title.is_some() || crate::settings_view::row_of_id(t.id).is_some_and(|r| r.1.is_some()), "{}: no title", t.id);
        }
        assert_eq!(MOST_ASKED.len(), 12);
        for (id, ..) in FEATURES.iter().filter(|f| !f.0.starts_with("org:")) {
            let place = place_of(id).unwrap_or_else(|| panic!("{id} is no setting"));
            assert_ne!(place.role, Role::Bookkeeping, "{id}");
        }
        assert!(crate::settings_reset::fields_on(crate::settings_nav::Sub::Overview).is_empty(), "the Overview is the home of nothing");
    }

    /// No value is on the page twice: no setting is two rows, and none is both a row and a feature.
    #[test]
    fn no_setting_is_drawn_twice() {
        let mut ids = std::collections::HashSet::new();
        for id in MOST_ASKED.iter().map(|t| t.id).chain(FEATURES.iter().map(|f| f.0)) {
            assert!(ids.insert(id), "{id} is on the Overview twice");
        }
    }

    /// While the Dock is off one row stands for exactly the settings that do nothing without it; with it on each is a row again, also
    /// one that waits for a part of the Dock, which says so itself.
    #[test]
    fn one_row_stands_for_the_docks_settings_while_it_is_off() {
        let ids = |tiles: Vec<(usize, &'static super::Tile)>| tiles.into_iter().map(|(_, t)| t.id).collect::<Vec<_>>();
        let targets: Vec<_> = MOST_ASKED.iter().map(target).collect();
        let off = Settings { dock_enabled: false, ..Default::default() };
        let on = Settings { dock_enabled: true, shell_tray_host: false, ..Default::default() };
        for group in [Group::Windows, Group::Look, Group::Menu, Group::Dock] {
            let of_group: Vec<_> = MOST_ASKED.iter().filter(|t| t.group == group && crate::settings_nav::on_this_system(target(t).0)).map(|t| t.id).collect();
            let (shown, waiting) = split(group, &off, &targets);
            let (shown, waiting) = (ids(shown), ids(waiting));
            if group == Group::Dock {
                assert!(shown.is_empty(), "{shown:?} do nothing without the Dock");
                assert_eq!(waiting, of_group);
            } else {
                assert!(waiting.is_empty(), "{waiting:?} wait for the Dock outside its pane");
                assert_eq!(shown, of_group);
            }
            let (shown, waiting) = split(group, &on, &targets);
            assert!(waiting.is_empty());
            assert_eq!(ids(shown), of_group);
        }
        assert_eq!(waits_for("dock_tray_all_icons", &on), Some(crate::settings_spec::Needs::TrayHost));
        assert_eq!(waits_for("dock_magnify", &on), None);
    }

    /// The last changes: each changed field once, newest first, with its old value; bookkeeping left out; at most twenty; a field
    /// changed again takes its place at the top. Undo puts the old value back, also one the file wrote no key for.
    #[test]
    fn recently_changed_keeps_the_old_values_and_undo_puts_them_back() {
        let d = Settings::default();
        let before = toml::Table::try_from(&d).unwrap();
        let s = Settings { show_hidden: !d.show_hidden, starts: 9, ..Default::default() };
        let after = toml::Table::try_from(&s).unwrap();
        let keep = |f: &str| f != "starts";
        let list = recorded(&before, &after, &[], 5, keep).unwrap();
        assert_eq!(list.len(), 1, "{list:?}");
        assert_eq!(list[0].0, "show_hidden");
        assert_eq!(list[0].2, 5);
        assert!(recorded(&after, &after, &list, 6, keep).is_none(), "nothing changed, nothing kept");
        // undo
        let back = with_old_value(&s, "show_hidden", &list[0].1).unwrap();
        assert_eq!(back.show_hidden, d.show_hidden);
        assert_eq!(back.starts, 9, "only the field goes back");
        // a field with no key before (an empty old value) loses its key again
        let t = toml::Table::new();
        let mut later = t.clone();
        later.insert("some_colour".into(), toml::Value::String("#FFFFFF".into()));
        let l = recorded(&t, &later, &[], 1, |_| true).unwrap();
        assert_eq!(l[0], ("some_colour".to_string(), String::new(), 1));
        // the cap, and a field changed again moves to the top
        let many: Vec<(String, String, i64)> = (0..25).map(|i| (format!("f{i}"), String::new(), i)).collect();
        let l = recorded(&before, &after, &many, 99, keep).unwrap();
        assert_eq!(l.len(), 20);
        assert_eq!(l[0].0, "show_hidden");
        let again = recorded(&after, &before, &l, 100, keep).unwrap();
        assert_eq!(again.iter().filter(|e| e.0 == "show_hidden").count(), 1);
        assert_eq!(again[0], ("show_hidden".to_string(), list_value(&after, "show_hidden"), 100));
        // the default's own tiles' fields are recordable settings
        for f in ["show_hidden", "menu_show_all"] {
            assert!(super::recordable(f), "{f}");
        }
        assert!(!super::recordable("starts") && !super::recordable("settings_recent") && !super::recordable("window"));
        // a merged choice (design 4.7) is one change of its row, whichever of its switches changed, and its Undo puts all of them
        // back: the taskbar layout's 0 to 1 changes only dock_left_centre, which has no row of its own.
        // Linux uses a dock_page stub without the taskbar layout or scroll volume helpers (#5071).
        #[cfg(windows)]
        {
            let layout = |v: u8| {
                let mut s = Settings::default();
                crate::dock_page::set_taskbar_layout(&mut s, v);
                s
            };
            let (zero, one) = (layout(0), layout(1));
            let l = recorded(&toml::Table::try_from(&zero).unwrap(), &toml::Table::try_from(&one).unwrap(), &[], 7, super::recordable).unwrap();
            assert_eq!(l.len(), 1, "{l:?}");
            assert_eq!(l[0].0, "dock_apps_left");
            let back = with_old_value(&one, &l[0].0, &l[0].1).unwrap();
            assert_eq!(crate::dock_page::taskbar_layout_of(&back), 0);
            // the scroll choice from "the app's volume" to "the system's": one record, and Undo turns the overall switch off again (with
            // only dock_scroll_volume put back, both would be on and read as the system's volume still)
            let app = Settings { dock_scroll_volume: true, dock_scroll_volume_overall: false, ..Default::default() };
            let mut system = app.clone();
            crate::dock_page::set_scroll_volume(&mut system, 2);
            assert_ne!(crate::dock_page::scroll_volume_of(&system), crate::dock_page::scroll_volume_of(&app));
            let l = recorded(&toml::Table::try_from(&app).unwrap(), &toml::Table::try_from(&system).unwrap(), &[], 8, super::recordable).unwrap();
            assert_eq!(l.iter().map(|e| e.0.as_str()).collect::<Vec<_>>(), ["dock_scroll_volume"]);
            let back = with_old_value(&system, &l[0].0, &l[0].1).unwrap();
            assert_eq!((back.dock_scroll_volume, back.dock_scroll_volume_overall), (true, false));
            // a merged row's other field that has a row of its own (the style's maximized backdrop) stays a record of its own
            assert!(crate::dock_page::merged_row_of("dock_maximized_backdrop").is_none());
            // the old value in words, as the row says it (design 4.6): a labelled switch, the Dock's merged choice, the scroll's
            let rows = super::recent_rows(&Settings { settings_recent: vec![l[0].clone(), list[0].clone()], ..system.clone() });
            let words: Vec<Option<String>> = rows.into_iter().map(|r| r.and_then(|r| r.2)).collect();
            let tr = |on: bool| if on { crate::t!("Açık") } else { crate::t!("Kapalı") }.to_string();
            assert_eq!(words, [Some(crate::t!("Uygulamanın sesi").to_string()), Some(tr(d.show_hidden))]);
        }
    }

    fn list_value(t: &toml::Table, f: &str) -> String {
        let mut one = toml::Table::new();
        one.insert(f.to_string(), t.get(f).unwrap().clone());
        toml::to_string(&one).unwrap()
    }

    /// Design 4.3 (M31): a NEW_IN version marks the running version's settings, its betas too, and no other version's.
    #[test]
    fn a_new_in_version_is_the_running_one_or_its_beta() {
        assert!(super::new_in_this_version("1.3.5", "1.3.5-beta.2"));
        assert!(super::new_in_this_version("1.3.5", "1.3.5"));
        assert!(!super::new_in_this_version("1.3.4", "1.3.5"));
        for (f, v) in super::NEW_IN {
            assert!(crate::settings_view::row_of_id(f).is_some_and(|r| r.1.is_some()), "{f} has no row to mark");
            assert!(!v.is_empty());
        }
        if super::NEW_IN.is_empty() {
            assert!(!super::is_new_title("Dock boyutu"));
        }
    }
}
