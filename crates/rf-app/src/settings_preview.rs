//! The picture at the right of a category of Settings: a small drawn window (or screen) that follows the settings beside it, so a
//! change shows before the page is left.
//!
//! Drawn from the theme's colours with plain boxes: no file, no name and no picture of the person's own is in it. It is only
//! looked at, so nothing in it takes the keyboard or the mouse. What is drawn for which settings is decided in [`Shown::of`] and
//! [`Space::of`], apart from the drawing.
//!
//! In a right-to-left language GPUI mirrors the rows by itself. The Dock's edge is a place on the screen, so it is turned back.

use gpui::{AnyElement, App, Div, Hsla, IntoElement, ParentElement, SharedString, Styled, div, px, relative};
use rf_core::previewpane::PreviewPos;
use rf_ui::tokens::{self, space, typography};
use rf_ui::{FluentBuilder as _, h_flex, v_flex};

use crate::settings::{BackdropPref, DockPosition, GridLines, InactiveTabStyle, Settings, ToolbarIconSize};
use crate::settings_nav::Cat;
use crate::settings_view::SpaceOpens;
use crate::t;
use crate::settings_panes::line;
use crate::theme::{self, Palette};

/// The panel for a category, or none where a picture would say nothing.
pub(crate) fn preview(cat: Cat, p: &Palette, s: &Settings, _cx: &mut App) -> Option<AnyElement> {
    let pictures = match cat {
        Cat::Appearance => vec![window(p, &Shown::of(s), Inside::Files)],
        Cat::Tabs => vec![
            captioned(p, t!("Sekmeler, araç çubuğu ve kenar çubuğu"), window(p, &Shown::of(s), Inside::Files)),
            captioned(p, t!("Çift bölme"), window(p, &Shown::of(s), Inside::TwoPanes)),
        ],
        Cat::Look => {
            let space = Space::of(s);
            vec![window(p, &Shown::of(s), Inside::Previews(space)), caption(p, space.words())]
        }
        Cat::Shell => {
            let picture = screen(p, &DockShown::of(s));
            if s.dock_enabled { vec![picture] } else { vec![picture, caption(p, t!("Dock kapalı: Windows görev çubuğu görünür."))] }
        }
        _ => return None,
    };
    Some(
        v_flex()
            .w_full()
            .min_w_0()
            .gap(space::SM)
            .child(typography::LABEL.apply(div()).text_color(p.text).child(t!("Önizleme")))
            .children(pictures)
            .into_any_element(),
    )
}

/// What the small window is drawn around.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Inside {
    Files,
    TwoPanes,
    Previews(Space),
}

/// What Space does in the file list, as the file list decides it: QuickLook and Seer are asked before DirectLook's own switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Space {
    Opens(&'static str),
    Nothing,
}

impl Space {
    fn of(s: &Settings) -> Self {
        match SpaceOpens::of(s) {
            SpaceOpens::QuickLook => Space::Opens("QuickLook"),
            SpaceOpens::Seer => Space::Opens("Seer"),
            SpaceOpens::DirectLook if s.directlook_enabled => Space::Opens("DirectLook"),
            SpaceOpens::DirectLook => Space::Nothing,
        }
    }

    fn words(self) -> String {
        match self {
            Space::Opens(name) => t!("Boşluk {x} penceresini dosyaların üzerinde açar.").replace("{x}", name),
            Space::Nothing => t!("Boşluk bir şey açmaz.").to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Column {
    None,
    Narrow,
    Full,
}

/// What the small window has in it for these settings, and its measures in the picture's own pixels.
#[derive(Debug, Clone, PartialEq)]
struct Shown {
    /// How much of what is behind the window comes through (0: nothing).
    see_through: f32,
    compact: bool,
    /// The tabs stand in a column at the side.
    tab_column: Column,
    tab_lines: InactiveTabStyle,
    tabs_fit: bool,
    tab_close: bool,
    accent_tab: bool,
    accent_address: bool,
    accent_toolbar: bool,
    toolbar: bool,
    /// The toolbar goes over the sidebar too, not over the files only.
    toolbar_across: bool,
    toolbar_icon: f32,
    toolbar_accent_icons: bool,
    bookmarks: bool,
    sidebar: Column,
    sidebar_row: f32,
    sidebar_icon: f32,
    drive_bars: bool,
    file_row: f32,
    /// The height of a line that stands for text.
    text: f32,
    sidebar_text: f32,
    stripes: bool,
    lines: GridLines,
    name_colors: bool,
    /// How strongly the selected file is filled with the accent colour, 0 to 1 (0: the quiet fill).
    selected: f32,
    scrollbar: bool,
    statusbar: bool,
    pane: Option<PreviewPos>,
    pane_details: bool,
    side_by_side: bool,
    split: f32,
}

/// The height of the line that stands for text at a text size in percent.
fn text_line(percent: u16) -> f32 {
    (4. + (f32::from(percent) - 100.) * 0.08).clamp(3., 6.)
}

impl Shown {
    fn of(s: &Settings) -> Self {
        let text = text_line(s.text_percent);
        Shown {
            see_through: match s.backdrop {
                BackdropPref::Solid | BackdropPref::Mica | BackdropPref::MicaAlt => 0.,
                BackdropPref::Acrylic => 0.25,
                BackdropPref::Glass => 0.5,
            },
            compact: s.compact_window,
            tab_column: match (s.vertical_tabs, s.vertical_tabs_collapsed) {
                (false, _) => Column::None,
                (true, true) => Column::Narrow,
                (true, false) => Column::Full,
            },
            tab_lines: s.inactive_tab_style,
            tabs_fit: s.tabs_fit_names,
            tab_close: s.tab_close_buttons,
            accent_tab: s.accent_active_tab,
            accent_address: s.accent_address_bar,
            accent_toolbar: s.accent_commandbar,
            toolbar: s.show_toolbar,
            toolbar_across: s.windows_file_explorer_theme && !s.commandbar_over_list,
            toolbar_icon: match s.toolbar_icon_size {
                ToolbarIconSize::Small => 6.,
                ToolbarIconSize::Medium => 8.,
                ToolbarIconSize::Large => 10.,
            },
            toolbar_accent_icons: s.toolbar_accent_icons,
            bookmarks: s.bookmarks_bar,
            sidebar: match (s.sidebar_open, s.sidebar_rail) {
                (false, _) => Column::None,
                (true, true) => Column::Narrow,
                (true, false) => Column::Full,
            },
            // (the thinnest wins, as in the sidebar itself)
            sidebar_row: if s.sidebar_extra_compact {
                9.
            } else if s.sidebar_compact {
                11.
            } else if s.sidebar_medium {
                13.
            } else {
                15.
            },
            sidebar_icon: match s.sidebar_icon_px {
                0..=17 => 6.,
                18..=21 => 7.,
                _ => 8.,
            },
            drive_bars: s.sidebar_drive_bars,
            file_row: 12. + f32::from(s.default_row_size.min(4)) * 1.5 - if s.compact_items { 3. } else { 0. },
            text,
            sidebar_text: if s.sidebar_text_percent == 0 { text } else { text_line(s.sidebar_text_percent) },
            stripes: s.alternating_rows,
            lines: s.grid_lines,
            name_colors: s.file_type_colors,
            selected: f32::from(s.selection_accent.min(100)) / 100.,
            scrollbar: s.show_scrollbar,
            statusbar: s.show_statusbar,
            pane: s.preview_open.then_some(s.preview_position),
            pane_details: s.preview_details,
            side_by_side: s.dual_pane_vertical,
            // (the divider stops where the real one does; a broken number is the middle)
            split: if s.dual_pane_split.is_finite() { s.dual_pane_split.clamp(0.15, 0.85) } else { 0.5 },
        }
    }
}

/// The Dock in the small screen.
#[derive(Debug, Clone, PartialEq)]
struct DockShown {
    on: bool,
    edge: DockPosition,
    thick: f32,
    gap: f32,
    corner: f32,
    one_island: bool,
}

impl DockShown {
    fn of(s: &Settings) -> Self {
        #[cfg(windows)]
        let factor = s.dock_size.factor();
        #[cfg(not(windows))]
        let factor = 1.;
        let thick = (18. * factor).clamp(9., 27.);
        DockShown {
            on: s.dock_enabled,
            edge: s.dock_position,
            thick,
            gap: f32::from(s.dock_edge_gap.min(16)) * 0.6,
            corner: (f32::from(s.dock_corner_radius.min(32)) * 0.375 * factor).min(thick / 2.),
            one_island: s.dock_unified,
        }
    }
}

// ---------------------------------------------------------------- drawing

fn ink(p: &Palette) -> Hsla {
    p.text.opacity(0.6)
}

fn faint(p: &Palette) -> Hsla {
    p.text.opacity(0.25)
}

/// A line that stands for text, `share` of its room wide.
fn words(share: f32, h: f32, color: Hsla) -> Div {
    div().w(relative(share)).h(px(h)).rounded_full().bg(color)
}

fn square(size: f32, color: Hsla) -> Div {
    div().size(px(size)).flex_shrink_0().rounded(px(size / 4.)).bg(color)
}

fn caption(p: &Palette, text: impl Into<SharedString>) -> AnyElement {
    typography::CAPTION.apply(div()).min_w_0().whitespace_normal().text_color(p.text_secondary).child(text.into()).into_any_element()
}

fn captioned(p: &Palette, title: impl Into<SharedString>, picture: AnyElement) -> AnyElement {
    v_flex().w_full().gap(space::XS).child(picture).child(caption(p, title)).into_any_element()
}

fn frame(p: &Palette, h: f32) -> Div {
    div().w_full().h(px(h)).relative().overflow_hidden().rounded(theme::RADIUS).border(tokens::BORDER).border_color(line(p)).bg(p.card_bg)
}

/// The small window with its bars, and `inside` where the files are.
fn window(p: &Palette, w: &Shown, inside: Inside) -> AnyElement {
    let behind = (w.see_through > 0.).then(|| {
        div()
            .absolute()
            .inset_0()
            .flex()
            .justify_between()
            .child(div().w(relative(0.4)).h(relative(0.6)).rounded_full().bg(p.accent.opacity(w.see_through)))
            .child(div().w(relative(0.45)).h_full().rounded_full().bg(p.accent.opacity(w.see_through * 0.6)))
    });
    let bar = |across: bool| (w.toolbar && w.toolbar_across == across).then(|| toolbar(p, w));
    let right = v_flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .when(w.tab_column == Column::None, |d| d.child(tab_row(p, w)))
        .child(address_row(p, w))
        .when(w.bookmarks, |d| d.child(h_flex().w_full().h(px(10.)).px_2().gap_2().flex_shrink_0().items_center().children((0..4).map(|_| div().w(px(20.)).h(px(3.)).rounded_full().bg(faint(p))))))
        .children(bar(true))
        .child(
            h_flex().w_full().flex_1().min_h_0().items_start().when(w.sidebar != Column::None, |d| d.child(sidebar(p, w))).child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(p.content_bg)
                    .children(bar(false))
                    .child(div().w_full().flex_1().min_h_0().overflow_hidden().child(files(p, w, inside))),
            ),
        )
        .when(w.statusbar, |d| {
            d.child(h_flex().w_full().h(px(10.)).px_2().flex_shrink_0().items_center().border_t_1().border_color(line(p)).child(words(0.2, 3., faint(p))))
        });
    frame(p, 224.)
        .children(behind)
        .child(h_flex().relative().size_full().items_start().bg(p.window_bg).when(w.tab_column != Column::None, |d| d.child(tab_column(p, w))).child(right))
        .children(match inside {
            Inside::Previews(Space::Opens(_)) => Some(look_window(p)),
            _ => None,
        })
        .into_any_element()
}

fn active_tab_fill(p: &Palette, w: &Shown) -> Hsla {
    // (over the text's own faint colour, or a theme whose active tab is as clear as the row would show none)
    let base = if p.tab_active.a < 0.05 { p.text.opacity(0.08) } else { p.tab_active };
    if w.accent_tab { theme::wash(base, p.accent, theme::accent_wash_amount(p) * 2.) } else { base }
}

fn one_tab(p: &Palette, w: &Shown, active: bool, column: bool) -> Div {
    let narrow = column && w.tab_column == Column::Narrow;
    h_flex()
        .h(px(if w.compact { 11. } else { 14. }))
        .flex_shrink_0()
        .px_1()
        .gap_1()
        .items_center()
        .rounded(px(3.))
        .when(narrow, |d| d.justify_center())
        .when(active, |d| d.bg(active_tab_fill(p, w)))
        .when(!active && w.tab_lines == InactiveTabStyle::Pills, |d| d.bg(p.text.opacity(0.06)))
        .when(!active && w.tab_lines == InactiveTabStyle::Outlines, |d| d.border_1().border_color(faint(p)))
        .child(square(6., if active { p.accent } else { faint(p) }))
        .when(!narrow, |d| {
            d.child(div().flex_1().min_w_0().h(px(3.)).rounded_full().bg(if active { ink(p) } else { faint(p) })).when(w.tab_close, |d| d.child(square(3., faint(p))))
        })
}

fn tab_row(p: &Palette, w: &Shown) -> Div {
    let widths = if w.tabs_fit { [64., 34., 50.] } else { [52.; 3] };
    let divider = match w.tab_lines {
        InactiveTabStyle::Dividers => Some(1.),
        InactiveTabStyle::ThickDividers => Some(2.),
        _ => None,
    };
    h_flex()
        .w_full()
        .h(px(if w.compact { 13. } else { 18. }))
        .flex_shrink_0()
        .px_1()
        .gap(px(3.))
        .items_center()
        .bg(p.titlebar_bg)
        .children(widths.into_iter().enumerate().flat_map(|(i, width)| {
            let between = divider.filter(|_| i == 2).map(|thick| div().w(px(thick)).h(px(8.)).flex_shrink_0().bg(faint(p)));
            [between, Some(one_tab(p, w, i == 0, false).w(px(width)))]
        }).flatten())
}

fn tab_column(p: &Palette, w: &Shown) -> Div {
    v_flex()
        .w(px(if w.tab_column == Column::Narrow { 18. } else { 56. }))
        .h_full()
        .flex_shrink_0()
        .p(px(3.))
        .gap(px(3.))
        .bg(p.titlebar_bg)
        .border_r_1()
        .border_color(line(p))
        .children((0..4).map(|i| one_tab(p, w, i == 0, true).w_full()))
}

fn address_row(p: &Palette, w: &Shown) -> Div {
    let base = p.address_bar_fill();
    let fill = if w.accent_address { theme::wash(base, p.accent, theme::accent_wash_amount(p) * 2.) } else { base };
    h_flex()
        .w_full()
        .h(px(if w.compact { 15. } else { 20. }))
        .flex_shrink_0()
        .px_2()
        .gap(px(5.))
        .items_center()
        .children((0..3).map(|_| square(5., faint(p))))
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .h(px(if w.compact { 10. } else { 13. }))
                .px_2()
                .items_center()
                .rounded_full()
                .border_1()
                .border_color(line(p))
                .bg(fill)
                .child(words(0.35, 3., ink(p))),
        )
}

fn toolbar(p: &Palette, w: &Shown) -> Div {
    let color = if w.toolbar_accent_icons { p.accent } else { ink(p) };
    let base = if w.toolbar_across { p.toolbar_bg } else { gpui::transparent_black() };
    h_flex()
        .w_full()
        .h(px(w.toolbar_icon + if w.compact { 6. } else { 11. }))
        .flex_shrink_0()
        .px_2()
        .gap(px(6.))
        .items_center()
        .border_b_1()
        .border_color(line(p))
        .bg(if w.accent_toolbar { theme::wash(base, p.accent, theme::accent_wash_amount(p) * 2.) } else { base })
        .children((0..6).map(|_| square(w.toolbar_icon, color)))
}

fn sidebar(p: &Palette, w: &Shown) -> Div {
    let narrow = w.sidebar == Column::Narrow;
    let row = |i: usize, share: f32| {
        h_flex()
            .w_full()
            .h(px(w.sidebar_row))
            .flex_shrink_0()
            .px_1()
            .gap(px(5.))
            .items_center()
            .rounded(px(3.))
            .when(narrow, |d| d.justify_center())
            .when(i == 0, |d| d.bg(p.selection))
            .child(square(w.sidebar_icon, if i == 0 { p.accent } else { faint(p) }))
            .when(!narrow, |d| {
                d.child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(words(share, w.sidebar_text, ink(p)))
                        // (the last two rows are drives)
                        .when(w.drive_bars && i >= 5, |d| d.child(div().w_full().h(px(2.)).rounded_full().bg(faint(p)).child(words(0.6, 2., p.accent)))),
                )
            })
    };
    v_flex()
        .w(px(if narrow { 18. } else { 72. }))
        .h_full()
        .flex_shrink_0()
        .overflow_hidden()
        .p(px(3.))
        .bg(p.sidebar_bg)
        .border_r_1()
        .border_color(line(p))
        .children([0.7, 0.5, 0.85, 0.6, 0.75, 0.55, 0.65].into_iter().enumerate().map(|(i, share)| row(i, share)))
}

/// The room of the files: the list, two of them, or the list and the preview pane.
fn files(p: &Palette, w: &Shown, inside: Inside) -> AnyElement {
    let room = |across: bool| div().size_full().flex().when(!across, |d| d.flex_col());
    match (inside, w.pane) {
        (Inside::TwoPanes, _) => {
            let side = |share: f32| if w.side_by_side { div().w(relative(share)).h_full() } else { div().h(relative(share)).w_full() };
            let second = if w.side_by_side { side(1. - w.split).border_l_1() } else { side(1. - w.split).border_t_1() };
            room(w.side_by_side)
                .child(side(w.split).flex_shrink_0().overflow_hidden().child(list(p, w, true)))
                .child(second.flex_shrink_0().overflow_hidden().border_color(line(p)).child(list(p, w, false)))
                .into_any_element()
        }
        (Inside::Previews(_), Some(at)) => {
            let right = at == PreviewPos::Right;
            let pane = if right { div().w(relative(0.36)).h_full().border_l_1() } else { div().h(relative(0.42)).w_full().border_t_1() };
            room(right)
                .child(div().flex_1().min_w_0().min_h_0().overflow_hidden().child(list(p, w, true)))
                .child(pane.flex_shrink_0().overflow_hidden().border_color(line(p)).child(preview_pane(p, w, right)))
                .into_any_element()
        }
        _ => list(p, w, true).into_any_element(),
    }
}

fn list(p: &Palette, w: &Shown, selection: bool) -> Div {
    // (the theme's own colours for file names, asked with made-up names that are never shown)
    let colors = crate::themes::name_colors(w.name_colors, p.dark);
    let kinds = ["", "a.jpg", "a.mp3", "a.zip", "a.txt", "a.mp4", "a.pdf", "a.exe"];
    let shares = [0.55, 0.75, 0.45, 0.65, 0.8, 0.5, 0.7, 0.6];
    let (across, down) = (matches!(w.lines, GridLines::Horizontal | GridLines::Both), matches!(w.lines, GridLines::Vertical | GridLines::Both));
    let row = |i: usize| {
        let kind = kinds[i % kinds.len()];
        let name = colors
            .as_ref()
            .filter(|_| !kind.is_empty())
            .and_then(|c| c.of(&rf_core::Entry::new(kind, rf_core::EntryKind::File, 0, 0, 0, 0)))
            .unwrap_or(ink(p));
        let selected = selection && i == 1;
        h_flex()
            .w_full()
            .h(px(w.file_row))
            .flex_shrink_0()
            .px_1()
            .gap(px(5.))
            .items_center()
            .when(w.stripes && i % 2 == 1, |d| d.bg(p.text.opacity(0.05)))
            .when(selected, |d| d.rounded(px(3.)).bg(if w.selected > 0. { theme::wash(p.selection, p.accent, w.selected) } else { p.selection }))
            .when(across, |d| d.border_b_1().border_color(faint(p)))
            .child(square((w.file_row - 5.).clamp(5., 10.), if i < 1 { p.accent } else { faint(p) }))
            .child(div().flex_1().min_w_0().child(words(shares[i % shares.len()], w.text, name)))
            .child(div().w(relative(0.2)).h_full().flex().items_center().pl_1().when(down, |d| d.border_l_1().border_color(faint(p))).child(words(0.7, w.text, faint(p))))
    };
    h_flex()
        .size_full()
        .items_start()
        .child(v_flex().flex_1().min_w_0().h_full().overflow_hidden().p(px(3.)).children((0..14).map(row)))
        .when(w.scrollbar, |d| d.child(div().w(px(3.)).h(relative(0.4)).mt_1().mr(px(2.)).flex_shrink_0().rounded_full().bg(faint(p))))
}

/// A picture that stands for the file shown.
fn picture(p: &Palette) -> Div {
    div()
        .w_full()
        .rounded(px(4.))
        .overflow_hidden()
        .bg(p.accent.opacity(0.18))
        .flex()
        .items_center()
        .justify_center()
        .child(div().size(px(18.)).rounded_full().bg(p.accent.opacity(0.7)))
}

fn preview_pane(p: &Palette, w: &Shown, right: bool) -> Div {
    let details = || v_flex().gap(px(4.)).children([0.8, 0.55, 0.65].map(|share| words(share, w.text, faint(p))));
    div()
        .size_full()
        .flex()
        .when(right, |d| d.flex_col())
        .p(px(5.))
        .gap(px(6.))
        .child(if right { picture(p).h(relative(0.5)).flex_shrink_0() } else { picture(p).flex_1().min_w_0().h_full() })
        .when(w.pane_details, |d| d.child(if right { details().w_full() } else { details().w(relative(0.4)).flex_shrink_0() }))
}

/// The window Space opens, over the files.
fn look_window(p: &Palette) -> Div {
    div().absolute().inset_0().flex().items_center().justify_center().child(
        v_flex()
            .w(relative(0.52))
            .h(relative(0.62))
            .rounded(theme::RADIUS)
            .overflow_hidden()
            .border_1()
            .border_color(p.accent)
            .bg(p.card_bg)
            .child(h_flex().w_full().h(px(14.)).px_2().flex_shrink_0().items_center().justify_between().child(words(0.4, 3., ink(p))).child(square(4., faint(p))))
            .child(div().w_full().flex_1().min_h_0().px(px(5.)).pb(px(5.)).child(picture(p).h_full())),
    )
}

/// A small screen with the Dock at its edge, or Windows' taskbar while the Dock is off.
fn screen(p: &Palette, d: &DockShown) -> AnyElement {
    let upright = d.on && matches!(d.edge, DockPosition::Left | DockPosition::Right);
    let icons = |n: usize, color: Hsla| {
        let size = (d.thick - 8.).clamp(4., 16.);
        (0..n).map(move |_| square(size, color))
    };
    let island = |n: usize, color: Hsla| {
        let long = div().flex().when(upright, |x| x.flex_col()).items_center().justify_center().flex_shrink_0().gap(px(4.)).children(icons(n, color));
        if upright { long.w(px(d.thick)).py(px(5.)) } else { long.h(px(d.thick)).px(px(5.)) }
    };
    let surface = |x: Div| x.rounded(px(d.corner)).bg(p.card_bg).border_1().border_color(line(p));
    let bar = if !d.on {
        h_flex().w_full().h(px(16.)).flex_shrink_0().gap(px(5.)).items_center().justify_center().bg(p.card_bg).border_t_1().border_color(line(p)).children((0..5).map(|_| square(7., faint(p))))
    } else {
        let islands = [island(2, faint(p)), island(4, p.accent), island(2, faint(p))];
        let room = div().flex().flex_shrink_0().justify_between().when(upright, |x| x.flex_col().h_full()).when(!upright, |x| x.w_full());
        // (the gap is to the dock's own edge; along it the islands keep a little room of their own)
        let held = if d.one_island { surface(room).children(islands) } else { room.children(islands.map(surface)) };
        let outer = div().flex_shrink_0().child(held);
        match d.edge {
            DockPosition::Bottom => outer.w_full().px_2().pb(px(d.gap)),
            DockPosition::Top => outer.w_full().px_2().pt(px(d.gap)),
            DockPosition::Left => outer.h_full().py_2().pl(px(d.gap)),
            DockPosition::Right => outer.h_full().py_2().pr(px(d.gap)),
        }
    };
    let desk = div().flex_1().min_w_0().min_h_0().flex().items_center().justify_center().child(
        v_flex()
            .w(relative(0.5))
            .h(relative(0.6))
            .rounded(px(5.))
            .border_1()
            .border_color(line(p))
            .bg(p.card_bg)
            .p(px(5.))
            .gap(px(5.))
            .child(words(0.4, 3., ink(p)))
            .child(words(0.8, 3., faint(p)))
            .child(words(0.6, 3., faint(p))),
    );
    // a row is mirrored in a right-to-left language, and the left edge of the screen is the left one there too
    let first = match d.edge {
        _ if !d.on => false,
        DockPosition::Top => true,
        DockPosition::Bottom => false,
        DockPosition::Left => !gpui::layout_rtl(),
        DockPosition::Right => gpui::layout_rtl(),
    };
    let all = div().size_full().flex().when(!upright, |x| x.flex_col()).bg(p.accent.opacity(0.1));
    frame(p, 190.).child(if first { all.child(bar).child(desk) } else { all.child(desk).child(bar) }).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(change: impl FnOnce(&mut Settings)) -> Shown {
        let mut s = Settings::default();
        change(&mut s);
        Shown::of(&s)
    }

    /// Each of these settings changes the small window: a field that stops reaching the picture would leave it standing still.
    #[test]
    fn the_small_window_follows_each_setting() {
        let changes: &[(&str, fn(&mut Settings))] = &[
            ("backdrop", |s| s.backdrop = if s.backdrop == BackdropPref::Glass { BackdropPref::Solid } else { BackdropPref::Glass }),
            ("compact_window", |s| s.compact_window = !s.compact_window),
            ("vertical_tabs", |s| s.vertical_tabs = !s.vertical_tabs),
            ("tabs_fit_names", |s| s.tabs_fit_names = !s.tabs_fit_names),
            ("tab_close_buttons", |s| s.tab_close_buttons = !s.tab_close_buttons),
            ("inactive_tab_style", |s| s.inactive_tab_style = InactiveTabStyle::Pills),
            ("accent_active_tab", |s| s.accent_active_tab = !s.accent_active_tab),
            ("accent_address_bar", |s| s.accent_address_bar = !s.accent_address_bar),
            ("accent_commandbar", |s| s.accent_commandbar = !s.accent_commandbar),
            ("show_toolbar", |s| s.show_toolbar = !s.show_toolbar),
            ("toolbar_icon_size", |s| s.toolbar_icon_size = ToolbarIconSize::Large),
            ("toolbar_accent_icons", |s| s.toolbar_accent_icons = !s.toolbar_accent_icons),
            ("bookmarks_bar", |s| s.bookmarks_bar = !s.bookmarks_bar),
            ("sidebar_open", |s| s.sidebar_open = !s.sidebar_open),
            ("sidebar_drive_bars", |s| s.sidebar_drive_bars = !s.sidebar_drive_bars),
            ("compact_items", |s| s.compact_items = !s.compact_items),
            ("text_percent", |s| s.text_percent = 125),
            ("alternating_rows", |s| s.alternating_rows = !s.alternating_rows),
            ("grid_lines", |s| s.grid_lines = GridLines::Both),
            ("file_type_colors", |s| s.file_type_colors = !s.file_type_colors),
            ("selection_accent", |s| s.selection_accent = 60),
            ("show_scrollbar", |s| s.show_scrollbar = !s.show_scrollbar),
            ("show_statusbar", |s| s.show_statusbar = !s.show_statusbar),
            ("preview_open", |s| s.preview_open = !s.preview_open),
            ("preview_details", |s| s.preview_details = !s.preview_details),
            ("dual_pane_vertical", |s| s.dual_pane_vertical = !s.dual_pane_vertical),
        ];
        let before = shown(|_| ());
        for (name, change) in changes {
            assert_ne!(shown(change), before, "{name} does not reach the picture");
        }
    }

    #[test]
    fn a_narrow_sidebar_is_drawn_only_while_the_sidebar_is_open() {
        let sidebar = |open, rail| shown(|s| (s.sidebar_open, s.sidebar_rail) = (open, rail)).sidebar;
        assert_eq!((sidebar(true, false), sidebar(true, true)), (Column::Full, Column::Narrow));
        assert_eq!((sidebar(false, false), sidebar(false, true)), (Column::None, Column::None));
    }

    /// The thinnest of the sidebar's row settings wins, and its text follows the window's until it has a size of its own.
    #[test]
    fn the_sidebars_rows_and_text_follow_their_settings() {
        let rows = [
            shown(|s| s.sidebar_extra_compact = true),
            shown(|s| (s.sidebar_compact, s.sidebar_medium) = (true, true)),
            shown(|s| (s.sidebar_compact, s.sidebar_medium, s.sidebar_extra_compact) = (false, true, false)),
        ]
        .map(|w| w.sidebar_row);
        assert!(rows[0] < rows[1] && rows[1] < rows[2], "{rows:?}");
        let big = shown(|s| (s.text_percent, s.sidebar_text_percent) = (125, 0));
        assert_eq!(big.text, big.sidebar_text);
        let own = shown(|s| (s.text_percent, s.sidebar_text_percent) = (125, 87));
        assert!(own.sidebar_text < own.text);
    }

    #[test]
    fn a_broken_split_is_drawn_in_the_middle_and_a_far_one_is_held() {
        assert_eq!(shown(|s| s.dual_pane_split = f32::NAN).split, 0.5);
        assert_eq!(shown(|s| s.dual_pane_split = 2.).split, 0.85);
    }

    /// As the file list: QuickLook and Seer open with DirectLook off too, and DirectLook off alone opens nothing.
    #[test]
    fn space_is_drawn_as_the_file_list_reads_it() {
        let space = |directlook, opens: SpaceOpens| {
            let mut s = Settings { directlook_enabled: directlook, ..Default::default() };
            opens.write(&mut s);
            Space::of(&s)
        };
        assert_eq!(space(true, SpaceOpens::DirectLook), Space::Opens("DirectLook"));
        assert_eq!(space(false, SpaceOpens::DirectLook), Space::Nothing);
        assert_eq!(space(false, SpaceOpens::QuickLook), Space::Opens("QuickLook"));
        assert_eq!(space(true, SpaceOpens::Seer), Space::Opens("Seer"));
    }

    #[cfg(windows)]
    #[test]
    fn the_dock_keeps_its_edge_and_grows_with_its_size() {
        let dock = |permille| {
            DockShown::of(&Settings { dock_position: DockPosition::Left, dock_size: rf_settings::size_pref::DockSizePref::from_permille(permille), ..Default::default() })
        };
        let (small, big) = (dock(500), dock(1500));
        assert_eq!(small.edge, DockPosition::Left);
        assert!(small.thick < big.thick);
        assert!(big.corner <= big.thick / 2.);
    }
}
