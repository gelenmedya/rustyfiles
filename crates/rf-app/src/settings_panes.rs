//! The parts every page of Settings is drawn with: a pane that folds, with an icon and a title larger than the settings' names, the
//! rows in it on one surface with thin lines between them, and the two columns the panes stand in.
//!
//! WHY one surface and not a card per setting: with every setting its own card nothing looked grouped, and a theme with see-through
//! borders left cards that hardly stood out from the page. The lines here are drawn from the text's colour when the theme's own
//! cannot be seen ([`line`]).

use std::cell::{Cell, RefCell};
use std::collections::HashSet;

use gpui::{AnyElement, App, Div, ElementId, Hsla, InteractiveElement as _, IntoElement, MouseButton, ParentElement, Role, SharedString, StatefulInteractiveElement as _, Styled, Window, div, px};
use gpui::rems;
use rf_ui::tokens::{self, icon, space, typography};
use rf_ui::{FluentBuilder as _, Icon, IconName as L, h_flex, v_flex};

use crate::settings_changed::Changed;
use crate::settings_nav::Sub;
use crate::settings_view::{WORDS_MIN, beside, found_mark};
use crate::theme::{self, Palette};

/// The width of a page's settings from which the panes stand in two columns.
pub(crate) const TWO_COLUMNS_FROM: f32 = 720.0;
/// The room between the two columns.
pub(crate) const COLUMN_GAP: f32 = 16.0;

thread_local! {
    /// The panes folded or unfolded by hand in this run, against how they start.
    static TURNED: RefCell<HashSet<&'static str>> = RefCell::new(HashSet::new());
    /// The settings whose explanation was opened with a click, by title.
    static EXPLAINED: RefCell<HashSet<SharedString>> = RefCell::new(HashSet::new());
    /// The rows being made stand in a pane ([`in_pane`]).
    static FLAT: Cell<bool> = const { Cell::new(false) };
    /// The title of the row a search or a link picked last, until another page is opened: what is hidden or behind the info button
    /// otherwise is shown for it.
    static PICKED: RefCell<Option<String>> = const { RefCell::new(None) };
    /// The settings that differ from their defaults, for the reset arrows of the rows being made.
    static CHANGED: RefCell<Vec<Changed>> = const { RefCell::new(Vec::new()) };
    /// What was said about the row that is made next ([`offer_reset`], [`say`], [`show_text`], [`wide_controls`]).
    static NEXT: RefCell<Next> = const { RefCell::new(Next { offer: None, said: None, show_text: false, wide: false }) };
}

type Offer = (Option<String>, Box<dyn Fn(&mut Window, &mut App)>);

/// What the row builders (`settings_view::card`, `sub`…) have no argument for. The next row takes it.
#[derive(Default)]
pub(crate) struct Next {
    offer: Option<Offer>,
    said: Option<SharedString>,
    show_text: bool,
    wide: bool,
}

/// The settings (Turkish titles) whose text stands under the name instead of behind the info button. One list for every page: a
/// text that is only seen on hover is not read before the click it warns of, and a state nobody sees is no state.
const ALWAYS_SHOWN: &[&str] = &[
    // read before the first click: what is deleted, closed, sent, asked of Windows or read by others
    "Windows kabuğu olarak rustyfiles (deneysel)",
    "Yönetici izni gereken özellikler",
    "Silinenleri Geri Dönüşüm Kutusu'na taşı",
    "Çıkardıktan sonra arşivi Geri Dönüşüm Kutusu'na taşı",
    "Düzleştirme seçeneğini göster",
    "Explorer ve masaüstünde de Boşluk ile önizle",
    "Klasörler, Win+E ve Dosya Gezgini rustyfiles'ta açılsın",
    "Klasörleri başka bir program açıyor",
    "WSL'e kopyalarken indirme işaretini bırakma",
    "3B modelleri F3D ile göster",
    "Menüyü önceden hazırla",
    "Simgeye orta tıkla görevi sonlandır",
    "Yeniden başlat ve kapat sormadan çalışsın",
    "Harici monitörlerin parlaklığı",
    "Ses ve medya tuşları rustyfiles'ın açılır penceresini göstersin",
    "Windows masaüstünün yerleşimini kopyala",
    "Hava durumu şehri",
    "Konumumu kullan",
    "Ferry'yi kullan",
    "Bu bilgisayarı kimler görebilir",
    "Dosyalar geldikçe kendiliğinden düzenle",
    "Betikler açık klasörleri okuyabilsin",
    "USB sürücüyü zorla durdurma ya da yeniden bağlama kısayolu",
    "Tarayıcı uzantısı",
    "Güncelleme kanalı",
    "Yerleşim yönü",
    // the text is what the setting stands on now, or an address or key
    "rustyfiles",
    "Güncellemeler",
    "Atlanan sürüm",
    "Önbellekte şu an",
    "Yeni sekmenin klasörü",
    "Arka plan resmi",
    "Gizlenecek adlar",
    "Önizlenecek uzantılar",
    "Önizlenmeyecek uzantılar",
    "Kod düzenleyici (“Düzenleyicide aç”)",
    "Git",
    "Metin düzenleyici (F4)",
    "DOCX şablonu",
    "Terminal",
    "Boşluk şunu açsın",
    "rustyfiles nasıl çalışsın",
    "Görev çubuğunda rustyfiles",
    "Kayıt ve ayar klasörünü aç",
    "Gizli öğeleri göster",
    "Önizleme paneli",
    "Web sitesi",
    "Reddit",
    "Icons8",
    "Emoji verileri",
];

/// Whether the text of the setting called `title` (as shown) is never hidden or cut ([`ALWAYS_SHOWN`]).
pub(crate) fn always_shown(title: &str) -> bool {
    ALWAYS_SHOWN.iter().any(|t| crate::i18n::t(t) == title)
}

/// Makes a page's rows for its panes: rows on the pane's surface instead of cards, with a reset arrow on those in `changed`.
pub(crate) fn in_pane<T>(changed: Vec<Changed>, make: impl FnOnce() -> T) -> T {
    CHANGED.with(|c| *c.borrow_mut() = changed);
    FLAT.with(|f| f.set(true));
    let made = make();
    FLAT.with(|f| f.set(false));
    give_next(Next::default());
    made
}

/// Whether the rows being made stand in a pane (the search's look at every page makes none).
pub(crate) fn flat() -> bool {
    FLAT.with(|f| f.get()) && !crate::settings_view::collecting()
}

pub(crate) fn pick(title: &str) {
    PICKED.with(|x| *x.borrow_mut() = Some(title.to_string()));
}

pub(crate) fn picked(title: &str) -> bool {
    PICKED.with(|x| x.borrow().as_deref() == Some(title))
}

/// Another page is opened: what was picked or explained on the one before is over.
pub(crate) fn forget() {
    PICKED.with(|x| *x.borrow_mut() = None);
    EXPLAINED.with(|x| x.borrow_mut().clear());
}

/// Opens the pane `key`, folded or not.
pub(crate) fn unfold(key: &'static str, starts_open: bool) {
    if !is_open(key, starts_open) {
        turn(key);
    }
}

/// A control whose setting the Changed list cannot name (DirectLook's, in a file of its own) says how to put it back: the row that
/// takes the control draws the arrow. `word` is the default.
pub(crate) fn offer_reset(word: Option<String>, run: impl Fn(&mut Window, &mut App) + 'static) {
    next(|n| n.offer = Some((word, Box::new(run))));
}

/// The next row is the only one that writes `fields`, and no label says so (`settings_spec::LABELS`): its arrow puts back those of
/// them that changed.
pub(crate) fn offer_back(fields: &[&'static str]) {
    let changed: Vec<&'static str> = CHANGED.with(|c| c.borrow().iter().flat_map(|c| c.fields.iter().copied()).filter(|f| fields.contains(f)).collect());
    if !changed.is_empty() {
        offer_reset(None, move |window, cx| crate::settings_changed::put_back(&changed, None, window, cx));
    }
}

/// A line under the next row's name that is read without asking for it: its state, beside an explanation that stays behind the
/// info button.
pub(crate) fn say(text: impl Into<SharedString>) {
    next(|n| n.said = Some(text.into()));
}

/// The next row's text stands under its name when `show`: for a text that is a state only now, or a row named by what it is about
/// (a drive, a program). A setting whose text is always one is in [`ALWAYS_SHOWN`].
pub(crate) fn show_text(show: bool) {
    next(|n| n.show_text = show);
}

/// The box for a row of buttons, swatches or chips that is wider than a pane's right end: in a pane it stands on a line of its own
/// under the name, from the left; in a card at the right end, as every control.
pub(crate) fn wide_controls() -> Div {
    next(|n| n.wide = true);
    h_flex().flex_wrap().gap_2().items_center().when(!flat(), |d| d.justify_end())
}

fn next(set: impl FnOnce(&mut Next)) {
    if flat() {
        NEXT.with(|n| set(&mut n.borrow_mut()));
    }
}

/// Takes what was said about the next row away while other rows are made before it, and gives it back.
pub(crate) fn hold_next() -> Next {
    NEXT.with(|n| n.take())
}

pub(crate) fn give_next(held: Next) {
    NEXT.with(|n| *n.borrow_mut() = held);
}

/// The reset arrow of the row `title` on `sub`, when it is not on its default.
pub(crate) fn arrow_of(p: &Palette, sub: Sub, title: &str) -> Option<AnyElement> {
    use crate::settings_spec::reset_label;
    let id = SharedString::from(format!("reset-{title}"));
    if let Some((word, run)) = NEXT.with(|n| n.borrow_mut().offer.take()) {
        return Some(reset_arrow(id, p, reset_label(word.as_deref()), run));
    }
    let c = CHANGED.with(|c| c.borrow().iter().find(|c| c.sub == sub && c.action.is_none() && c.title.as_deref() == Some(title)).cloned())?;
    let fields = c.fields;
    Some(reset_arrow(id, p, reset_label(c.default.as_deref()), move |window, cx| crate::settings_changed::put_back(&fields, None, window, cx)))
}

/// Whether the pane `key` is open; `starts_open` is how it stands until it is clicked.
pub(crate) fn is_open(key: &'static str, starts_open: bool) -> bool {
    TURNED.with(|t| t.borrow().contains(key)) != starts_open
}

/// Folds or unfolds the pane `key`.
pub(crate) fn turn(key: &'static str) {
    TURNED.with(|t| {
        let mut t = t.borrow_mut();
        if !t.remove(key) {
            t.insert(key);
        }
    });
}

/// The colour of a pane's border and of the lines between its rows: the theme's, or a faint one of the text's where the theme's
/// cannot be seen.
pub(crate) fn line(p: &Palette) -> Hsla {
    if p.border.a < 0.05 { p.text.opacity(0.12) } else { p.border }
}

/// The accent for an icon or a link that stands on a pane: the text's colour where the accent hardly differs from the pane (a dark
/// accent on the dark theme, a light one on the light), so that it is seen with any accent.
pub(crate) fn accent_on(p: &Palette) -> Hsla {
    // (what is behind a see-through window is not known: the theme's own opaque surface stands for it)
    let behind = p.card_bg.blend(p.content_bg).blend(p.hover);
    if contrast(p.accent, behind) < SEEN { p.text } else { p.accent }
}

/// The least contrast an icon needs to be made out (WCAG 2.2, 1.4.11).
const SEEN: f32 = 3.0;

/// How far two opaque colours are apart in brightness, 1 (the same) to 21 (WCAG 2.2).
fn contrast(a: Hsla, b: Hsla) -> f32 {
    let luminance = |c: Hsla| {
        let c = gpui::Rgba::from(c);
        let [r, g, b] = [c.r, c.g, c.b].map(|v| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// The surface of a pane.
fn surface(p: &Palette) -> Div {
    v_flex().w_full().rounded(theme::RADIUS).overflow_hidden().bg(p.hover).border(tokens::BORDER).border_color(line(p))
}

/// The surface rows share, with a line between each two.
pub(crate) fn panel(p: &Palette, rows: Vec<AnyElement>) -> AnyElement {
    let line = line(p);
    surface(p).children(rows.into_iter().enumerate().map(|(i, row)| div().w_full().when(i > 0, |d| d.border_t_1().border_color(line)).child(row))).into_any_element()
}

/// A pane: its head folds it, and its rows share the surface under the head.
pub(crate) fn pane(key: &'static str, p: &Palette, icon: L, title: impl Into<SharedString>, starts_open: bool, rows: Vec<AnyElement>) -> AnyElement {
    let mut all = vec![head(key, p, icon, title.into(), None, starts_open)];
    if is_open(key, starts_open) {
        all.extend(rows);
    }
    panel(p, all)
}

/// [`pane`] for the rows of a page's own functions, which draw the line above themselves (`settings_view::shell`), as some of them
/// are headings or nothing at all. `mark` stands after the title.
pub(crate) fn page_pane(key: &'static str, p: &Palette, icon: L, title: SharedString, mark: Option<AnyElement>, starts_open: bool, rows: Vec<AnyElement>) -> Div {
    surface(p).child(head(key, p, icon, title, mark, starts_open)).when(is_open(key, starts_open), |d| d.children(rows))
}

fn head(key: &'static str, p: &Palette, icon: L, title: SharedString, mark: Option<AnyElement>, starts_open: bool) -> AnyElement {
    let open = is_open(key, starts_open);
    h_flex()
        .id(ElementId::Name(format!("pane-{key}").into()))
        .role(Role::Button)
        .aria_label(title.clone())
        .aria_expanded(open)
        .w_full()
        .min_h(px(44.))
        .px(space::LG)
        .py(space::XS)
        .gap(space::SM)
        .items_center()
        .cursor_pointer()
        .tab_index(0)
        .rounded_t(theme::RADIUS)
        .when(!open, |d| d.rounded_b(theme::RADIUS))
        .bg(p.pressed)
        .hover(|s| s.bg(p.selection))
        .on_click(move |_, window, _| {
            turn(key);
            if !open {
                crate::settings_view::aim_at_wide(key);
            }
            window.refresh();
        })
        .child(Icon::new(if open { L::ChevronDown } else { L::ChevronRight }).size(icon::SM).text_color(p.text_secondary))
        .child(Icon::new(icon).size(icon::MD).text_color(accent_on(p)))
        .child(typography::LABEL.apply(div()).text_size(TITLE).min_w_0().whitespace_normal().text_color(p.text).child(title))
        .children(mark)
        .into_any_element()
}

/// The size of a pane's title: larger than a setting's name (`typography::BODY`), smaller than the page's.
const TITLE: gpui::Rems = rems(1.);

/// One setting in a pane: its name, an info button when it needs explaining, its reset arrow when it is changed, and its control.
pub(crate) struct Row {
    pub title: SharedString,
    /// The explanation, behind the info button: most settings need none.
    pub info: Option<SharedString>,
    /// A line that has to be read without asking for it: a warning, or why the row does nothing now.
    pub note: Option<SharedString>,
    /// It belongs to the setting above it and stands under it, indented.
    pub child: bool,
    pub reset: Option<AnyElement>,
    pub control: AnyElement,
}

pub(crate) fn row(p: &Palette, r: Row) -> AnyElement {
    row_with(p, r, Extra::default()).into_any_element()
}

/// What only some rows have.
#[derive(Default)]
pub(crate) struct Extra {
    /// The name as written, where it is not the title the row is found by.
    pub shown: Option<SharedString>,
    /// After the name: a link to its shortcut, the "Experimental" pill, the dot of a new setting.
    pub after: Vec<AnyElement>,
    /// Before the name (the picture a toolbar button has on the bar).
    pub picture: Option<AnyElement>,
}

pub(crate) fn row_with(p: &Palette, mut r: Row, extra: Extra) -> Div {
    let title = r.title.clone();
    let next = hold_next();
    let explained = if next.show_text || always_shown(&title) {
        r.info.take()
    } else {
        r.info.clone().filter(|_| EXPLAINED.with(|e| e.borrow().contains(&title)))
    };
    let texts = explained.into_iter().chain(next.said).chain(r.note);
    let has_picture = extra.picture.is_some();
    let info = r.info.map(|text| info_button(p, r.title.clone(), text));
    let row = h_flex()
        .w_full()
        .min_h(px(44.))
        .pl(px(if r.child { 60. - if has_picture { 26. } else { 0. } } else { 40. }))
        .pr(space::LG)
        .py(space::SM)
        .gap_x(space::MD)
        .gap_y(space::XS)
        .items_center()
        .flex_wrap()
        .child(
            h_flex().flex_1().min_w(px(WORDS_MIN)).gap(px(10.)).items_center().children(extra.picture).child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(name(p, extra.shown.unwrap_or(r.title), info, extra.after))
                    .children(texts.map(|d| typography::CAPTION.apply(div()).min_w_0().whitespace_normal().text_color(p.text_secondary).child(d))),
            ),
        );
    // (a wide control under the name starts where the name does, and the arrow stays at the end of the name's line)
    let row = if next.wide {
        row.children(r.reset.map(beside)).child(div().w_full().min_w_0().child(r.control))
    } else {
        row.child(beside(h_flex().max_w_full().gap(space::SM).items_center().children(r.reset).child(r.control).into_any_element()))
    };
    found_mark(&title, p, row)
}

/// Names shorter than this never wrap in a pane.
const LONG_NAME: usize = 20;

/// A setting's name with its info button and what else follows it. A text that wraps is as wide as the room it had, so the button
/// stood at the far right of a name on two lines: a long name is laid out word by word, with the button held to the last one.
fn name(p: &Palette, text: SharedString, info: Option<AnyElement>, after: Vec<AnyElement>) -> Div {
    let style = |d: Div| typography::BODY.apply(d).min_w_0().whitespace_normal().text_color(p.text);
    let words: Vec<SharedString> = text.split_whitespace().map(|w| w.to_string().into()).collect();
    // (a right-to-left name keeps its one text: Latin words in it are ordered by the text layout, which single words have not)
    if (info.is_none() && after.is_empty()) || words.len() < 2 || text.chars().count() < LONG_NAME || crate::i18n::active().is_rtl() {
        return h_flex().gap(space::XS).items_center().when(!after.is_empty(), |d| d.flex_wrap()).child(style(div()).child(text)).children(info).children(after);
    }
    let last = words.len() - 1;
    let mut info = info;
    h_flex()
        .flex_wrap()
        .gap_x(WORD_GAP)
        .items_center()
        .children(words.into_iter().enumerate().map(|(i, word)| {
            let word = style(div()).child(word);
            if i == last { h_flex().max_w_full().gap(space::XS).items_center().child(word).children(info.take()) } else { word.max_w_full() }
        }))
        .children(after)
}

/// The room of a space in a setting's name (0.27 of the size of the text, in Segoe UI).
const WORD_GAP: gpui::Rems = rems(0.24);

/// The info button after a setting's name: the explanation shows on hover, and a click keeps it open under the name.
pub(crate) fn info_button(p: &Palette, title: SharedString, text: SharedString) -> AnyElement {
    div()
        .id(ElementId::Name(format!("info-{title}").into()))
        .role(Role::Button)
        .aria_label(text.clone())
        .size(px(22.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(theme::RADIUS_SM)
        .cursor_pointer()
        .tab_index(0)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .hover(|s| s.bg(p.pressed))
        .child(Icon::new(L::Info).size(icon::XS).text_color(p.text_secondary))
        .tooltip(move |_, cx| rf_ui::tooltip::text(text.clone(), cx))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            EXPLAINED.with(|e| {
                let mut e = e.borrow_mut();
                if !e.remove(&title) {
                    e.insert(title.clone());
                }
            });
            window.refresh();
        })
        .into_any_element()
}

/// The arrow that puts a changed setting back. Only drawn for a setting that is not on its default; `tip` names the default.
pub(crate) fn reset_arrow(id: impl Into<ElementId>, p: &Palette, tip: impl Into<SharedString>, run: impl Fn(&mut Window, &mut App) + 'static) -> AnyElement {
    let tip: SharedString = tip.into();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(tip.clone())
        .size(px(28.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(theme::RADIUS_SM)
        .cursor_pointer()
        .tab_index(0)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .hover(|s| s.bg(p.pressed))
        .child(Icon::new(L::Undo2).size(icon::SM).text_color(accent_on(p)))
        .tooltip(move |_, cx| rf_ui::tooltip::text(tip.clone(), cx))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            run(window, cx);
        })
        .into_any_element()
}

/// The title of what stands in the right column without a pane of its own (Features, Preview).
pub(crate) fn side_title(p: &Palette, title: impl Into<SharedString>) -> AnyElement {
    typography::LABEL.apply(div()).text_size(TITLE).text_color(p.text).child(title.into()).into_any_element()
}

/// Two columns, `right_share` of the width (0 to 1) for the right one; under [`TWO_COLUMNS_FROM`] the right one goes under the left.
pub(crate) fn columns(width: f32, right_share: f32, left: Vec<AnyElement>, right: Vec<AnyElement>) -> AnyElement {
    let col = |rows: Vec<AnyElement>| v_flex().min_w_0().gap(space::MD).children(rows);
    if width < TWO_COLUMNS_FROM {
        return v_flex().w_full().gap(space::MD).child(col(left).w_full()).child(col(right).w_full()).into_any_element();
    }
    let gap = COLUMN_GAP;
    let right_w = ((width - gap) * right_share).floor();
    h_flex().w_full().items_start().gap(px(gap)).child(col(left).w(px(width - gap - right_w)).flex_shrink_0()).child(col(right).w(px(right_w)).flex_shrink_0()).into_any_element()
}

#[cfg(test)]
mod tests {
    // (explicit names: a glob would bring in the toolkit's `test` attribute)
    use super::{ALWAYS_SHOWN, SEEN, accent_on, always_shown, contrast};
    use crate::theme::Palette;

    /// An accent that can hardly be seen on the pane gives way to the text's colour, in both themes; one that can stays.
    #[test]
    fn a_faint_accent_gives_way_to_the_text() {
        let with = |mut p: Palette, accent: u32| {
            p.accent = gpui::rgb(accent).into();
            p
        };
        for (p, faint, good) in [(Palette::dark(), 0x0A2A5E, 0x60CDFF), (Palette::light(), 0xFFE9A8, 0x005FB8)] {
            let (faint, good) = (with(p, faint), with(p, good));
            assert_eq!(accent_on(&faint), faint.text);
            assert_eq!(accent_on(&good), good.accent);
            assert!(contrast(faint.text, faint.card_bg) >= SEEN);
        }
        assert!((contrast(gpui::black(), gpui::white()) - 21.).abs() < 0.01);
    }

    /// Every title of the list is one a page draws, so a renamed setting does not lose its warning unnoticed.
    #[test]
    fn the_texts_that_are_always_shown_are_on_a_page() {
        let pages = [
            include_str!("settings_view.rs"),
            include_str!("dock_page.rs"),
            include_str!("desktop_page.rs"),
            include_str!("addons_page.rs"),
            include_str!("ferry.rs"),
            include_str!("organizer/page.rs"),
            include_str!("thumb_cache.rs"),
            include_str!("taskbar_pin.rs"),
        ];
        for title in ALWAYS_SHOWN {
            assert!(pages.iter().any(|page| page.contains(&format!("\"{title}\""))), "no page draws {title:?}");
            assert!(always_shown(crate::i18n::t(title)));
        }
        assert!(!always_shown("Tepsi simgesini gizle"));
    }
}
