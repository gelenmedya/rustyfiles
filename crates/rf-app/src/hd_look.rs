//! The look of the downloads window, when the user gives it one of its own: theme, accent colour and window background. Without a
//! choice it looks as rustyfiles does.
//!
//! WHY A FILE: it lies in hyperdownload's data folder, not in rustyfiles' settings, so that hyperdownload's own window, which is
//! another program, can read the same choice.
//!
//! `Palette::for_window` asks here with the window it draws, so everything in such a window (and the menus and questions it opens,
//! which are windows of their own) takes the same colours.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};

use gpui::*;
use rf_ui::{IconName as L, h_flex};
use serde_json::{Value, json};

use crate::settings::{BackdropPref, ThemePref};
use crate::t;
use crate::theme::Palette;

/// What the user chose; `None` everywhere is "as rustyfiles".
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Own {
    pub theme: Option<ThemePref>,
    /// The accent's base colour, 0xRRGGBB; the shade for a light or dark window is made from it, as for the program's accent.
    pub accent: Option<u32>,
    pub background: Option<BackdropPref>,
}

const NONE: Own = Own { theme: None, accent: None, background: None };
static NOW: RwLock<Own> = RwLock::new(NONE);
/// The open windows the choice is for.
static WINDOWS: Mutex<Vec<WindowId>> = Mutex::new(Vec::new());

const THEMES: [ThemePref; 4] = [ThemePref::System, ThemePref::Light, ThemePref::Dark, ThemePref::Black];
const BACKGROUNDS: [(&str, BackdropPref); 3] = [("mica", BackdropPref::Mica), ("acrylic", BackdropPref::Acrylic), ("solid", BackdropPref::Solid)];
const ACCENTS: [u32; 8] = [0x0078D4, 0x00B7C3, 0x107C10, 0x8764B8, 0xE3008C, 0xE81123, 0xF7630C, 0xFFB900];

impl Own {
    /// Anything that is not known (a newer version's choice, a damaged file) is "as rustyfiles".
    fn parse(v: &Value) -> Self {
        let text = |key: &str| v.get(key).and_then(Value::as_str).unwrap_or_default();
        Self {
            theme: THEMES.into_iter().find(|t| t.code() == text("theme")),
            accent: text("accent").strip_prefix('#').and_then(rf_win::accent::parse_hex),
            background: BACKGROUNDS.into_iter().find(|b| b.0 == text("background")).map(|b| b.1),
        }
    }

    fn describe(&self) -> Value {
        json!({
            "version": 1,
            "theme": self.theme.map_or("rustyfiles", ThemePref::code),
            "accent": self.accent.map_or("rustyfiles".to_string(), rf_win::accent::to_hex),
            "background": self.background.and_then(|b| BACKGROUNDS.into_iter().find(|x| x.1 == b)).map_or("rustyfiles", |b| b.0),
        })
    }

    /// The theme's own colour set is black: opaque whatever the material.
    fn black(&self) -> bool {
        self.theme.map_or_else(crate::theme::black_popups, |t| t == ThemePref::Black)
    }

    fn glass(&self) -> bool {
        self.background.is_none() && !self.black() && crate::theme::window_glass()
    }

    fn material(&self) -> WindowBackgroundAppearance {
        match self.background {
            None => crate::theme::cleartype_material(WindowBackgroundAppearance::MicaBackdrop),
            Some(BackdropPref::Solid) => WindowBackgroundAppearance::Opaque,
            Some(BackdropPref::Acrylic) => crate::theme::window_material(WindowBackgroundAppearance::Blurred),
            Some(_) => crate::theme::window_material(WindowBackgroundAppearance::MicaBackdrop),
        }
    }
}

/// The chosen accent in the shade a light or a dark window has it.
pub fn accent_shade(color: u32, dark: bool) -> u32 {
    let shades = rf_win::accent::from_color(color);
    if dark { shades.light2() } else { shades.dark1() }
}

fn file() -> Option<PathBuf> {
    crate::hyperdownload::data_dir().map(|d| d.join("window-look.json"))
}

fn now() -> Own {
    *NOW.read().unwrap_or_else(|e| e.into_inner())
}

/// Reads the file again (off the interface thread); true when the choice is another one now.
pub fn look_again() -> bool {
    let read = file().and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    let next = read.map_or(NONE, |v| Own::parse(&v));
    let mut now = NOW.write().unwrap_or_else(|e| e.into_inner());
    let changed = *now != next;
    *now = next;
    changed
}

fn choose(change: impl FnOnce(&mut Own), cx: &mut App) {
    let next = {
        let mut now = NOW.write().unwrap_or_else(|e| e.into_inner());
        change(&mut now);
        *now
    };
    cx.refresh_windows();
    cx.background_executor()
        .spawn(async move {
            let Some(file) = file() else { return };
            let _ = file.parent().map(std::fs::create_dir_all);
            // (put in place whole: the other program may read it at any moment)
            let tmp = file.with_extension("json.tmp");
            let text = serde_json::to_vec_pretty(&next.describe()).unwrap_or_default();
            let written = std::fs::write(&tmp, text).and_then(|_| rename_retry(&tmp, &file));
            if let Err(e) = written {
                log::warn!("the look of hyperdownload's windows was not kept: {e}");
                let _ = std::fs::remove_file(&tmp);
            }
        })
        .detach();
}

/// The rename that puts the file in place, tried again when another program has it open just then.
fn rename_retry(tmp: &Path, dst: &Path) -> std::io::Result<()> {
    let mut last_err = None;
    for attempt in 0..4u64 {
        match std::fs::rename(tmp, dst) {
            Ok(()) => return Ok(()),
            Err(e) if attempt < 3 && (e.kind() == std::io::ErrorKind::PermissionDenied || matches!(e.raw_os_error(), Some(5 | 32))) => {
                last_err = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(30 * (attempt + 1)));
            }
            Err(e) => {
                last_err = Some(e);
                break;
            }
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::other("rename failed")))
}

/// The choice for the window that is drawn; `None` for every other window of the program, and when there is no choice.
pub fn of(window: &Window) -> Option<Own> {
    let own = now();
    (own != NONE && is_one(window)).then_some(own)
}

fn is_one(window: &Window) -> bool {
    WINDOWS.lock().unwrap_or_else(|e| e.into_inner()).contains(&window.window_handle().window_id())
}

/// Held by a window the choice is for, as long as it is open.
pub struct Member(WindowId);

impl Member {
    pub fn new(window: &Window) -> Self {
        let id = window.window_handle().window_id();
        WINDOWS.lock().unwrap_or_else(|e| e.into_inner()).push(id);
        Self(id)
    }

    /// A menu or a question opened from `owner` looks as it does.
    pub fn like(owner: AnyWindowHandle, window: &Window) -> Option<Self> {
        let joins = WINDOWS.lock().unwrap_or_else(|e| e.into_inner()).contains(&owner.window_id());
        joins.then(|| Self::new(window))
    }
}

impl Drop for Member {
    fn drop(&mut self) {
        let mut all = WINDOWS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = all.iter().position(|w| *w == self.0) {
            all.swap_remove(at);
        }
    }
}

/// The frame of one of hyperdownload's windows: its material, its glass, and the light or dark its caption and material have.
pub struct Frame {
    pub glass: crate::glass_watch::WindowGlass,
    material: Option<WindowBackgroundAppearance>,
    dark: Option<bool>,
    _member: Member,
}

impl Frame {
    pub fn new(window: &Window, cx: &App) -> Self {
        let frame = Self { glass: Default::default(), material: None, dark: None, _member: Member::new(window) };
        // (the window may have opened before the file was ever read)
        cx.spawn(async move |cx| {
            if cx.background_executor().spawn(async { look_again() }).await {
                cx.update(|cx| cx.refresh_windows());
            }
        })
        .detach();
        frame
    }

    /// Called from the window's render: the frame follows the choice, and the palette to draw with comes back.
    pub fn follow<T: 'static>(&mut self, window: &mut Window, cx: &mut Context<T>, field: fn(&mut T) -> &mut crate::glass_watch::WindowGlass) -> Palette {
        let own = now();
        let material = own.material();
        let p = Palette::for_window(window).on_material(material, window);
        self.glass.sync(own.glass(), p.dark, material, window, cx, field);
        let hwnd = crate::look::window::hwnd_of(window);
        // (over glass the window stays see-through; when the glass goes it takes this material by itself)
        if self.material.replace(material).is_some_and(|m| m != material) && !crate::glass::shown(hwnd) {
            window.set_background_appearance(material);
        }
        // the material's tint and the caption's line take the window's own light or dark, which is Windows' unless it is told
        if (self.dark.is_some() || own.theme.is_some()) && self.dark != Some(p.dark) {
            self.dark = Some(p.dark);
            rf_win::window::set_dark_mode(hwnd, p.dark);
        }
        fields(&p, window, cx);
        p
    }
}

/// The text fields, hints and scrollbars of the shared kit in this window take the window's colours.
pub fn fields(p: &Palette, window: &Window, cx: &mut App) {
    let own = of(window).map(|_| {
        let now = cx.global::<rf_ui::Theme>();
        p.ui_theme(now.font_family.clone(), now.material)
    });
    rf_ui::Theme::set_for(window, own, cx);
}

type Choice = (&'static str, bool, fn(&mut Own));

/// The rows in Settings > Add-ons > hyperdownload: the look of the downloads window.
pub fn settings_cards(p: &Palette, cx: &App) -> Vec<AnyElement> {
    use crate::settings_view::card;
    // (the other program may have changed the file since; Settings does not draw all the time, so it is looked at when it draws)
    cx.spawn(async move |cx| {
        if cx.background_executor().spawn(async { look_again() }).await {
            cx.update(|cx| cx.refresh_windows());
        }
    })
    .detach();
    let own = now();
    let same = t!("rustyfiles ile aynı");
    let themes: [Choice; 5] = [
        (same, own.theme.is_none(), |o| o.theme = None),
        (t!("Windows ayarı"), own.theme == Some(ThemePref::System), |o| o.theme = Some(ThemePref::System)),
        (t!("Aydınlık"), own.theme == Some(ThemePref::Light), |o| o.theme = Some(ThemePref::Light)),
        (t!("Koyu"), own.theme == Some(ThemePref::Dark), |o| o.theme = Some(ThemePref::Dark)),
        (t!("Siyah tema"), own.theme == Some(ThemePref::Black), |o| o.theme = Some(ThemePref::Black)),
    ];
    let grounds: [Choice; 4] = [
        (same, own.background.is_none(), |o| o.background = None),
        ("Mica", own.background == Some(BackdropPref::Mica), |o| o.background = Some(BackdropPref::Mica)),
        (t!("Akrilik"), own.background == Some(BackdropPref::Acrylic), |o| o.background = Some(BackdropPref::Acrylic)),
        (t!("Düz renk"), own.background == Some(BackdropPref::Solid), |o| o.background = Some(BackdropPref::Solid)),
    ];
    let mut accents = h_flex().gap_1p5().flex_wrap().items_center().child(pill("hd-look-accent-same", p, same, own.accent.is_none(), |o| o.accent = None));
    for (ix, color) in ACCENTS.into_iter().enumerate() {
        let on = own.accent == Some(color);
        accents = accents.child(
            div()
                .id(("hd-look-accent", ix))
                .size(px(22.))
                .rounded_full()
                .bg(rgb(color))
                .border_2()
                .border_color(if on { p.text } else { p.border })
                .cursor_pointer()
                .on_click(move |_, _, cx| choose(|o| o.accent = Some(color), cx)),
        );
    }
    vec![
        card(p, L::SunMoon, t!("İndirme penceresinin teması"), Some(t!("İndirilenler ayrı pencerede açıldığında geçerlidir")), pills("hd-look-theme", p, &themes)),
        card(p, L::Palette, t!("İndirme penceresinin vurgu rengi"), None, accents.into_any_element()),
        card(p, L::AppWindow, t!("İndirme penceresinin arka planı"), None, pills("hd-look-ground", p, &grounds)),
    ]
}

fn pills(id: &'static str, p: &Palette, choices: &[Choice]) -> AnyElement {
    let all = choices.iter().enumerate().map(|(ix, &(label, on, set))| pill((id, ix), p, label, on, set));
    h_flex().gap_1p5().flex_wrap().items_center().children(all).into_any_element()
}

fn pill(id: impl Into<ElementId>, p: &Palette, label: &'static str, on: bool, set: fn(&mut Own)) -> AnyElement {
    let hover = p.hover;
    div()
        .id(id)
        .h(px(26.))
        .px_2p5()
        .flex()
        .items_center()
        .rounded(crate::theme::RADIUS_SM)
        .border_1()
        .border_color(if on { p.accent.opacity(0.75) } else { p.border })
        .bg(if on { p.accent.opacity(0.16) } else { p.hover.opacity(0.45) })
        .text_xs()
        .font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
        .text_color(if on { p.accent } else { p.text_secondary })
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .child(label)
        .on_click(move |_, _, cx| choose(set, cx))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    // (gpui has a `test` of its own)
    use core::prelude::v1::test;

    #[test]
    fn a_choice_comes_back_from_the_file_as_it_was_written() {
        for own in [
            NONE,
            Own { theme: Some(ThemePref::System), accent: None, background: Some(BackdropPref::Solid) },
            Own { theme: Some(ThemePref::Black), accent: Some(0x00B7C3), background: Some(BackdropPref::Acrylic) },
        ] {
            assert_eq!(Own::parse(&own.describe()), own);
        }
    }

    #[test]
    fn what_is_not_known_looks_as_rustyfiles_does() {
        assert_eq!(Own::parse(&json!({ "theme": "sepia", "accent": "red", "background": 3 })), NONE);
        assert_eq!(Own::parse(&json!([])), NONE);
        // a colour without its sign is the word "rustyfiles" or a slip, not a colour
        assert_eq!(Own::parse(&json!({ "accent": "00B7C3" })).accent, None);
    }
}
