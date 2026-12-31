//! The snip's toolbar: a small bar at the top centre of the monitor the pointer was on, with the three modes (Bölge, Pencere, Tam ekran)
//! "Metin" (the text of the area is copied instead of its picture) and a close button. It is its own window, above the overlays, on HyperGlass like the dock's panels; until the glass runs (or when it
//! cannot) it paints the same plain panel fill the dock's panels paint, in the dock's tone (light text on dark glass, dark on light),
//! so it is never see-through with nothing behind it.
//!
//! It never takes the foreground (see `mod.rs`): a click on a button is a click, and nothing changes hands.

use rf_ui::{Icon, IconName as L, tokens::icon};
use gpui::*;
use rf_ui::{FluentBuilder as _, h_flex};
use rf_win::snip::model::Mode;

use super::State;
use super::plan::TextRead;
use crate::dock::look::Palette;
use crate::dock::panel_parts::Look;
use crate::glass_watch::{self, PopupGlass};
use crate::t;

/// The buttons, in order: the mode, its icon, its name.
fn modes() -> [(Mode, L, &'static str); 3] {
    [(Mode::Region, L::Crop, t!("Bölge")), (Mode::Window, L::AppWindow, t!("Pencere")), (Mode::Screen, L::Monitor, t!("Tam ekran"))]
}

pub struct ToolbarView {
    state: Entity<State>,
    hwnd: isize,
    dark: bool,
    popup: Option<PopupGlass>,
    _watch: Option<Task<()>>,
    _sub: Subscription,
}

impl ToolbarView {
    pub fn new(state: Entity<State>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&state, |_, _, cx| cx.notify());
        ToolbarView { state, hwnd: crate::look::window::hwnd_of(window), dark: rf_win::accent::system_is_dark(), popup: None, _watch: None, _sub: sub }
    }

    /// The window has its place and is shown: the glass goes behind it. A window that cannot get glass keeps the plain fill.
    pub fn start_glass(&mut self, cx: &mut Context<Self>) {
        if self.popup.is_some() || self.hwnd == 0 {
            return;
        }
        // (the Dock panels' way: with the Dock's "Solid background" there is no glass and no capture exclusion either; with glass
        // the window stays out of capture, or the glass would show a bent copy of this very window behind it; issue 2349)
        if !crate::dock::look::plain() {
            crate::glass::keep_out_of_capture(self.hwnd);
        }
        self.popup = Some(PopupGlass::start_dock_panel(self.hwnd, self.dark));
        self._watch = Some(glass_watch::watch(cx, |t: &mut ToolbarView| t.popup.as_mut()));
    }

    /// The window is going.
    pub fn release_glass(&mut self) {
        self._watch = None;
        if let Some(mut g) = self.popup.take() {
            g.release();
        }
    }

    fn toggle_text(&mut self, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| {
            s.text = !s.text;
            cx.notify();
        });
    }

    fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| {
            s.model.set_mode(mode);
            cx.notify();
        });
    }
}

impl ToolbarView {
    /// The bar while the words of an area are picked: what to do, copying, another area, closing.
    fn words_bar(&self, bar: Stateful<Div>, look: &Look, reading: bool, hint: String, cx: &mut Context<Self>) -> Stateful<Div> {
        let (hover, pressed) = (look.pal.hover_fill().hsla(), look.pal.pressed_fill().hsla());
        let (accent, on_accent) = (look.accent, look.on_accent);
        // the address in the picked words, whether some words are doubtful, and the language the text is read in
        let (link, doubt) = {
            let s = self.state.read(cx);
            (s.wanted().and_then(|t| super::links::link_in(&t)), s.pick.as_ref().is_some_and(|p| !p.doubts().is_empty()))
        };
        let one_line = super::ONE_LINE.load(std::sync::atomic::Ordering::Relaxed);
        let search = cx.try_global::<crate::settings::Settings>().is_none_or(|s| s.web_search != crate::settings::WebSearch::Off);
        let languages = super::LANGUAGES.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let language = super::language();
        let (short, long) = match language.as_deref().and_then(|tag| languages.iter().find(|(t, _)| t == tag)) {
            Some((tag, name)) => (tag.split('-').next().unwrap_or(tag).to_uppercase(), name.clone()),
            None => (t!("Tümü").to_string(), super::language_names()),
        };
        let long = SharedString::from(t!("Okuma dili: {x}").replace("{x}", &long));
        let round = |id: &'static str, icon: L, says: SharedString| {
            h_flex()
                .id(id)
                .size(px(36.))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(pressed))
                .tooltip(move |_, cx| rf_ui::tooltip::text(says.clone(), cx))
                .child(Icon::new(icon).size(icon::MD))
        };
        bar.child(div().flex_1().min_w_0().px(px(8.)).max_h(px(36.)).overflow_hidden().text_size(px(12.5)).line_height(px(17.)).text_color(look.pal.text_secondary().hsla()).child(hint))
            .when(!reading && doubt, |d| {
                d.child(
                    h_flex()
                        .id("snip-add-language")
                        .h(px(32.))
                        .px(px(10.))
                        .flex_shrink_0()
                        .items_center()
                        .rounded(px(8.))
                        .cursor_pointer()
                        .bg(look.pal.field_fill().hsla())
                        .hover(move |s| s.bg(hover))
                        .child(t!("Dil ekle"))
                        .on_click(cx.listener(|_, _, _, cx| cx.defer(super::add_language))),
                )
            })
            .when(!reading, |d| {
                d.children(link.map(|link| round("snip-open-link", L::ExternalLink, t!("Aç: {x}").replace("{x}", &super::links::shown(&link)).into()).on_click(cx.listener(|_, _, _, cx| cx.defer(super::open_words)))))
                    .child(
                        round("snip-one-line", L::TextAlignJustify, t!("Tek satır olarak kopyala").into())
                            .when(one_line, |d| d.bg(accent).text_color(on_accent))
                            .on_click(cx.listener(|_, _, _, cx| cx.defer(super::toggle_one_line))),
                    )
                    .when(languages.len() > 1, |d| {
                        d.child(
                            h_flex()
                                .id("snip-language")
                                .h(px(36.))
                                .px(px(8.))
                                .gap(px(4.))
                                .flex_shrink_0()
                                .items_center()
                                .rounded(px(8.))
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover))
                                .active(move |s| s.bg(pressed))
                                .tooltip(move |_, cx| rf_ui::tooltip::text(long.clone(), cx))
                                .child(Icon::new(L::Languages).size(icon::MD))
                                .child(div().text_size(px(12.)).child(short))
                                .on_click(cx.listener(|_, _, _, cx| cx.defer(super::read_in_next_language))),
                        )
                    })
                    .when(search, |d| d.child(round("snip-search", L::Search, t!("Web'de ara").into()).on_click(cx.listener(|_, _, _, cx| cx.defer(super::search_words)))))
                    .child(round("snip-edit", L::Pencil, t!("Düzenle ve son metinler").into()).on_click(cx.listener(|_, _, _, cx| cx.defer(super::edit_words))))
            })
            .when(!reading, |d| {
                d.child(
                    h_flex()
                        .id("snip-copy-words")
                        .h(px(36.))
                        .px(px(12.))
                        .gap(px(7.))
                        .flex_shrink_0()
                        .items_center()
                        .rounded(px(8.))
                        .cursor_pointer()
                        .bg(look.accent)
                        .text_color(look.on_accent)
                        .child(Icon::new(L::Check).size(icon::MD))
                        .child(t!("Bitti"))
                        .on_click(cx.listener(|_, _, _, cx| cx.defer(super::copy_words))),
                )
            })
            .child(round("snip-again", L::Crop, t!("Başka bir alan çiz").into()).on_click(cx.listener(|_, _, _, cx| cx.defer(super::draw_again))))
            .child(round("snip-close", L::X, t!("Kapat").into()).on_click(cx.listener(|_, _, _, cx| cx.defer(super::cancel))))
    }
}

impl Render for ToolbarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::of(Palette { mix: if self.dark { 0.0 } else { 1.0 } });
        let fill = glass_watch::dock_panel_fill(self.dark, self.popup.as_ref().is_none_or(|g| g.fallback()));
        let current = self.state.read(cx).model.mode();
        let text = self.state.read(cx).text;
        let (hover, pressed) = (look.pal.hover_fill().hsla(), look.pal.pressed_fill().hsla());
        let mut bar = h_flex().id("snip-toolbar").size_full().font_family(super::ui_font(cx)).bg(fill).px(px(8.)).gap(px(4.)).items_center().text_color(look.pal.text().hsla()).text_size(px(13.));
        if let Some((reading, picked)) = self.state.read(cx).pick.as_ref().map(|p| (p.reading(), p.has_picked())) {
            let doubt = self.state.read(cx).pick.as_ref().is_some_and(|p| !p.doubts().is_empty());
            let hint = match self.state.read(cx).copied.as_ref().map(|(_, said)| said) {
                _ if reading => t!("Metin okunuyor…").to_string(),
                Some(Some(TextRead::NotCopied)) => t!("Metin kopyalanamadı").to_string(),
                Some(Some(_)) if !picked && doubt => t!("Kopyalandı, ama bazı harfler yanlış olabilir. Windows burada yalnızca şunları okuyor: {x}").replace("{x}", &super::language_names()),
                Some(Some(_)) if picked => t!("Seçilen kelimeler kopyalandı").to_string(),
                Some(Some(_)) => t!("Metnin tümü kopyalandı. Yalnızca bir bölümü için kelimeleri seçin").to_string(),
                _ => t!("İstediğiniz kelimeleri seçin").to_string(),
            };
            return self.words_bar(bar, &look, reading, hint, cx);
        }
        for (i, (mode, icon, label)) in modes().into_iter().enumerate() {
            let on = mode == current;
            bar = bar.child(
                rf_ui::a11y::radio(h_flex().id(("snip-mode", i)), label, on)
                    .h(px(36.))
                    .px(px(12.))
                    .gap(px(7.))
                    .items_center()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(look.accent).text_color(look.on_accent))
                    .when(!on, |d| d.hover(move |s| s.bg(hover)).active(move |s| s.bg(pressed)))
                    .child(Icon::new(icon).size(icon::MD))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_mode(mode, cx))),
            );
        }
        let line = || div().w(px(1.)).h(px(22.)).mx(px(4.)).flex_shrink_0().bg(look.pal.separator().hsla());
        let words = rf_ui::a11y::toggle_button(h_flex().id("snip-text"), t!("Metin"), text)
            .h(px(36.))
            .px(px(12.))
            .gap(px(7.))
            .items_center()
            .rounded(px(8.))
            .cursor_pointer()
            .when(text, |d| d.bg(look.accent).text_color(look.on_accent))
            .when(!text, |d| d.hover(move |s| s.bg(hover)).active(move |s| s.bg(pressed)))
            .tooltip(move |_, cx| rf_ui::tooltip::label(t!("Resim yerine metni kopyala"), cx))
            .child(Icon::new(L::Type).size(icon::MD))
            .child(t!("Metin"))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_text(cx)));
        bar.child(line()).child(words).child(line()).child(
            rf_ui::a11y::button(h_flex().id("snip-close"), t!("Kapat"))
                .size(px(36.))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(pressed))
                .tooltip(move |_, cx| rf_ui::tooltip::label(t!("Kapat"), cx))
                .child(Icon::new(L::X).size(icon::MD))
                .on_click(cx.listener(|_, _, _, cx| cx.defer(super::cancel))),
        )
    }
}

#[cfg(test)]
mod tests {
    // (explicit names: a glob would bring in the toolkit's `test` attribute)
    use super::{Mode, modes};

    #[test]
    fn the_buttons_are_the_three_modes_in_the_order_of_the_brief_and_the_region_one_is_the_default() {
        let m = modes();
        assert_eq!(m.map(|(mode, ..)| mode), [Mode::Region, Mode::Window, Mode::Screen]);
        assert_eq!(Mode::default(), Mode::Region);
        crate::dock_page::while_turkish(|| assert_eq!(modes().map(|(.., label)| label), ["Bölge", "Pencere", "Tam ekran"]));
    }
}
