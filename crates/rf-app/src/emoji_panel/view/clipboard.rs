//! A snapshot contains small previews and stable IDs. All actions apply to the
//! displayed entry even if another program copies something before the next frame.

use super::*;
use crate::emoji_panel::tip;
use rf_ui::input::{InputEvent, InputState};
use crate::clip_panel::{self as clip, Edit, Status, ROW_H, Row};

/// The search box and the space under it.
const SEARCH_ROW: f32 = 36.;
/// How much of the hover's shade every other row gets: enough to tell rows apart, and well under what the pointer draws.
const STRIPE: f32 = 0.4;

#[derive(Clone, Copy, PartialEq)]
enum Stop { List, Pin, Delete, Clear, Action }

pub(super) struct Clipboard {
    rows: Vec<Row>,
    selected: usize,
    /// The rows' list: each row is as tall as what it shows, so the list measures them.
    list: ListState,
    page: usize,
    focus: Stop,
    status: Status,
    revision: u64,
    pending: bool,
    /// Puts the copied files' pictures into the rows as they come. A newer list replaces it, which stops the older one's work.
    pictures: Option<Task<()>>,
    /// The search box, its text, and the text the rows were made for.
    field: Option<Entity<InputState>>,
    query: String,
    shown_query: String,
    /// Enter came before the rows of the typed text did: it picks from them.
    enter_waiting: bool,
    typed: Option<Subscription>,
    /// The panel has the keyboard, so the box takes text.
    focused: bool,
    /// The most lines a row shows.
    lines: usize,
    /// The row under the pointer, and whether the keyboard has moved the selection: either gets a preview.
    hover: Option<u64>,
    moved: bool,
    /// The entry the preview is for, and the wait before it.
    peek_for: Option<u64>,
    peeking: Option<Task<()>>,
}

/// How far PageUp and PageDown go: the number of one-line rows that fit.
fn page(layout: Layout) -> usize {
    clip::page_size(layout.height - 2. * PAD - HEAD - TITLE - SEARCH_ROW, ROW_H)
}

impl Clipboard {
    /// Where the preview of entry `id` goes: beside the pointer when it rests on the row, else beside the panel at the row.
    fn spot(&self, id: u64, layout: Layout) -> Option<tip::Spot> {
        let px = |v: f32| (v * layout.scale).round() as i32;
        if self.hover == Some(id) {
            let (x, y) = panel::cursor()?;
            return Some(tip::Spot { right: x + px(16.), left: x - px(12.), below: y + px(20.), above: y - px(12.) });
        }
        let row = self.list.bounds_for_item(self.rows.iter().position(|r| r.id == id)?)?;
        let y = layout.rect.top + px(f32::from(row.origin.y));
        Some(tip::Spot { right: layout.rect.right + px(4.), left: layout.rect.left - px(4.), below: y, above: y + px(f32::from(row.size.height)) })
    }

    pub(super) fn new(layout: Layout, cx: &App) -> Self {
        let lines = cx.try_global::<crate::settings::Settings>().map_or(1, |s| usize::from(s.clip_row_lines.max(1)));
        let rows_list = ListState::new(0, ListAlignment::Top, px(200.));
        // (the preview belongs to a row that may have left the screen)
        rows_list.set_scroll_handler(|_, _, cx| cx.defer(tip::hide));
        let mut list = Self {
            lines, list: rows_list, hover: None, moved: false, peek_for: None, peeking: None,
            rows: Vec::new(), selected: 0, page: page(layout),
            focus: Stop::List, status: clip::status(cx), revision: 0, pending: false, pictures: None,
            field: None, query: String::new(), shown_query: String::new(), enter_waiting: false, typed: None, focused: false,
        };
        list.enter();
        list
    }

    pub(super) fn enter(&mut self) {
        self.focus = if self.action().is_some() { Stop::Action } else { Stop::List };
    }

    fn action(&self) -> Option<&'static str> {
        match self.status {
            Status::Off | Status::Unavailable => Some(t!("Ayarları aç")),
            Status::Failed => Some(t!("Yeniden dene")),
            _ => None,
        }
    }

    fn refresh(&mut self, rows: Vec<Row>) {
        let id = self.rows.get(self.selected).map(|r| r.id);
        let ids: Vec<_> = rows.iter().map(|r| r.id).collect();
        self.selected = clip::selected_index(&ids, id, self.selected);
        let same = ids.len() == self.rows.len()
            && self.rows.iter().zip(&rows).all(|(a, b)| a.id == b.id && a.shown == b.shown);
        self.rows = rows;
        if !same {
            // Measured rows are forgotten; the list keeps the row that was on top.
            let top = self.list.logical_scroll_top().item_ix.min(self.rows.len().saturating_sub(1));
            self.list.reset(self.rows.len());
            self.list.scroll_to(ListOffset { item_ix: top, offset_in_item: px(0.) });
        }
        if self.rows.is_empty() || self.focus == Stop::Clear && self.rows.iter().all(|r| r.pinned) {
            self.enter();
        }
    }

    pub(super) fn resize(&mut self, layout: Layout) {
        self.page = page(layout);
        self.list.remeasure();
    }

    fn cycle(&mut self, tabs: &mut bool, back: bool) {
        let mut stops = vec![None];
        if self.action().is_some() {
            stops.push(Some(Stop::Action));
        } else if !self.rows.is_empty() {
            if self.rows.iter().any(|r| !r.pinned) { stops.push(Some(Stop::Clear)); }
            stops.extend([Some(Stop::List), Some(Stop::Pin), Some(Stop::Delete)]);
        }
        let i = stops.iter().position(|&s| s == (!*tabs).then_some(self.focus)).unwrap_or(0);
        let next = stops[(i + if back { stops.len() - 1 } else { 1 }) % stops.len()];
        *tabs = next.is_none();
        if let Some(stop) = next { self.focus = stop; }
    }
}

fn file_pictures(generation: u64, cx: &mut Context<Panel>) -> Option<Task<()>> {
    use futures::StreamExt as _;
    let mut made = clip::file_pictures(cx)?;
    Some(cx.spawn(async move |this, cx| {
        while let Some((id, picture)) = made.next().await {
            let shown = this.update(cx, |v, cx| {
                let Some(p) = v.pages.as_mut().filter(|p| p.generation == generation && p.opening) else { return false };
                if let Some(row) = p.clipboard.rows.iter_mut().find(|r| r.id == id) {
                    row.thumb = Some(picture);
                    cx.notify();
                }
                true
            });
            if !shown.unwrap_or(false) { return; }
        }
    }))
}

/// What a key in the focused search box does to the list; `None` leaves it to the box. Left, Right, Home, End and Delete
/// edit the typed text while there is some.
fn search_stroke(key: &str, shift: bool, tabs: bool, empty: bool) -> Option<Stroke> {
    let nav = match key {
        "up" => ClipKey::Up,
        "down" => ClipKey::Down,
        "pageup" => ClipKey::PageUp,
        "pagedown" => ClipKey::PageDown,
        "enter" => ClipKey::Enter,
        "escape" => ClipKey::Esc,
        "tab" if shift => return Some(Stroke::BackTab),
        "tab" => ClipKey::Tab,
        "left" if tabs => ClipKey::Left,
        "right" if tabs => ClipKey::Right,
        "home" if empty && !shift => ClipKey::Home,
        "end" if empty && !shift => ClipKey::End,
        "delete" if empty && !shift => ClipKey::Delete,
        _ => return None,
    };
    (!shift).then_some(Stroke::Nav(nav))
}

impl Panel {
    /// A new opening's search box, and the keys it shares with the list.
    pub(super) fn clip_search_box(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Pano geçmişinde ara")));
        // (the field's own menu needs the main window's root)
        field.update(cx, |f, _| f.set_context_menu_enabled(false));
        let typed = cx.subscribe(&field, |v: &mut Panel, field, event: &InputEvent, cx| {
            if *event == InputEvent::Change {
                let text = field.read(cx).value().to_string();
                v.clip_search(text, cx);
            }
        });
        let Some(p) = &mut self.pages else { return };
        p.clipboard.field = Some(field);
        p.clipboard.typed = Some(typed);
        let (panel, own) = (cx.weak_entity(), window.window_handle());
        self.keys = Some(cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() != own { return; }
            let k = &event.keystroke;
            if k.modifiers.control || k.modifiers.alt || k.modifiers.platform { return; }
            if panel.update(cx, |v, cx| v.clip_search_key(&k.key, k.modifiers.shift, window, cx)).unwrap_or(false) {
                cx.stop_propagation();
            }
        }));
    }

    fn clip_search_key(&mut self, key: &str, shift: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(p) = self.pages.as_ref().filter(|p| p.opening && p.tab == Tab::Clipboard && p.clipboard.focused) else { return false };
        let Some(stroke) = search_stroke(key, shift, p.tabs, p.clipboard.query.is_empty()) else { return false };
        // Esc empties the box first, then closes.
        if stroke == Stroke::Nav(ClipKey::Esc) && !p.clipboard.query.is_empty() {
            if let Some(field) = p.clipboard.field.clone() {
                field.update(cx, |f, cx| f.set_value("", window, cx));
                self.clip_search(String::new(), cx);
            }
            return true;
        }
        self.input(None, stroke, cx);
        true
    }

    fn clip_search(&mut self, text: String, cx: &mut Context<Self>) {
        let Some(p) = &mut self.pages else { return };
        if p.clipboard.query == text { return; }
        p.clipboard.query = text;
        p.clipboard.moved = false;
        p.clipboard.focus = Stop::List;
        p.tabs = false;
        self.refresh_clipboard(cx);
        cx.notify();
    }

    /// Starts the preview of the row the user rests on: the hovered one, else the one the keyboard moved to.
    pub(super) fn aim_preview(&mut self, cx: &mut Context<Self>) {
        let Some(p) = &mut self.pages else { return };
        let c = &mut p.clipboard;
        let aim = (p.tab == Tab::Clipboard && !p.tabs)
            .then(|| c.hover.or_else(|| c.moved.then(|| c.rows.get(c.selected).map(|r| r.id)).flatten()))
            .flatten()
            .filter(|id| c.rows.iter().any(|r| r.id == *id));
        if aim == c.peek_for { return; }
        c.peek_for = aim;
        cx.defer(tip::hide);
        let lines = c.lines;
        c.peeking = aim.map(|id| cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(400)).await;
            let Some(task) = cx.update(|cx| clip::detail(id, lines, cx)) else { return };
            let detail = task.await;
            let _ = this.update(cx, |v, cx| {
                let Some(p) = &v.pages else { return };
                if p.clipboard.peek_for != Some(id) { return; }
                let (Some(detail), Some(spot)) = (detail, p.clipboard.spot(id, p.layout)) else { return };
                cx.defer(move |cx| tip::show(detail, spot, cx));
            });
        }));
    }

    pub(in crate::emoji_panel) fn keyboard(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &mut self.pages else { return };
        p.clipboard.focused = on;
        if on && let Some(field) = p.clipboard.field.clone() {
            field.update(cx, |f, cx| f.focus(window, cx));
        }
        cx.notify();
    }

    pub(in crate::emoji_panel) fn refresh_clipboard(&mut self, cx: &mut Context<Self>) {
        let Some(pages) = &mut self.pages else { return };
        let c = &mut pages.clipboard;
        let status = clip::status(cx);
        if status != c.status {
            c.status = status;
            c.enter();
            cx.notify();
        }
        let revision = clip::revision(cx);
        if c.pending || c.revision == revision && c.shown_query == c.query || status != Status::Ready { return; }
        let query = c.query.clone();
        let Some(rows) = clip::snapshot(&query, cx) else { return };
        let generation = pages.generation;
        c.pending = true;
        cx.spawn(async move |this, cx| {
            let rows = rows.await;
            let _ = this.update(cx, |v, cx| {
                let Some(p) = v.pages.as_mut().filter(|p| p.generation == generation && p.opening) else { return };
                let c = &mut p.clipboard;
                c.pending = false;
                if revision == clip::revision(cx) && query == c.query {
                    c.revision = revision;
                    if c.shown_query != query {
                        // Other words, other rows: the first match is the one selected.
                        c.shown_query = query;
                        c.rows.clear();
                        c.selected = 0;
                        c.list.reset(0);
                    }
                    c.refresh(rows);
                    c.pictures = file_pictures(generation, cx);
                    if std::mem::take(&mut c.enter_waiting) {
                        v.clip_key(Stroke::Nav(ClipKey::Enter), cx);
                    }
                } else {
                    // More was typed, or copied, while these were made.
                    v.refresh_clipboard(cx);
                }
                cx.notify();
            });
        }).detach();
    }

    fn clip_edit(&self, generation: u64, edit: Edit, cx: &App) {
        if self.pages.as_ref().is_some_and(|p| p.generation == generation && p.opening && p.tab == Tab::Clipboard) {
            clip::edit(edit, cx);
        }
    }

    fn clip_action(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.pages.as_ref().filter(|p| p.tab == Tab::Clipboard && p.opening) else { return };
        let generation = p.generation;
        match p.clipboard.status {
            Status::Off | Status::Unavailable => cx.defer(move |cx| host::settings(generation, cx)),
            Status::Failed => {
                clip::sync(cx);
                self.refresh_clipboard(cx);
            }
            _ => {}
        }
    }

    pub(super) fn clip_key(&mut self, stroke: Stroke, cx: &mut Context<Self>) {
        let Some(p) = &mut self.pages else { return };
        let generation = p.generation;
        let c = &mut p.clipboard;
        match stroke {
            Stroke::BackTab | Stroke::Nav(ClipKey::Tab) => c.cycle(&mut p.tabs, matches!(stroke, Stroke::BackTab)),
            Stroke::Nav(ClipKey::Enter) if c.focus == Stop::Action => self.clip_action(cx),
            Stroke::Nav(ClipKey::Enter) if c.shown_query != c.query => c.enter_waiting = true,
            Stroke::Nav(key) if !c.rows.is_empty() => {
                let id = c.rows[c.selected].id;
                match key {
                    ClipKey::Delete => clip::edit(Edit::Delete(id), cx),
                    ClipKey::Enter => match c.focus {
                        Stop::Pin => clip::edit(Edit::Pin(id), cx),
                        Stop::Delete => clip::edit(Edit::Delete(id), cx),
                        Stop::Clear => clip::edit(Edit::Clear, cx),
                        Stop::List => cx.defer(move |cx| host::choose(generation, Tab::Clipboard, host::Choice::Clipboard(id), cx)),
                        Stop::Action => {}
                    },
                    _ => {
                        c.moved = true;
                        c.focus = Stop::List;
                        c.selected = clip::move_selection(c.selected, c.rows.len(), key, c.page);
                        c.list.scroll_to_reveal_item(c.selected);
                    }
                }
            }
            _ => {}
        }
        cx.notify();
    }

    pub(super) fn clip_page(&self, pages: &Pages, palette: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let p = *palette;
        let c = &pages.clipboard;
        let generation = pages.generation;
        let focused = |stop| !pages.tabs && c.focus == stop;
        let mut body = v_flex().w_full().flex_1().min_h_0().overflow_hidden();
        if c.status == Status::Ready && let Some(field) = &c.field {
            body = body.child(div().w_full().h(px(SEARCH_ROW)).flex_none().px(space::BADGE_X)
                .capture_any_mouse_down(cx.listener(move |_, _, _, cx| crate::emoji_panel::host::take_keyboard(generation, cx)))
                .child(
                crate::text_menu::input(field).filled(px(32.), p.address_bg)
                    .prefix(Icon::new(L::Search).size(icon::SM).text_color(p.text_secondary))));
        }
        if c.rows.is_empty() {
            let (title, hint) = match c.status {
                Status::Ready if !c.shown_query.is_empty() => (t!("Eşleşen bir şey yok"), ""),
                Status::Off => (t!("Pano geçmişi kapalı"), t!("Kopyaladıklarınızı burada görmek için Ayarlar’dan pano geçmişini açın.")),
                Status::Unavailable => (t!("Pano geçmişi kullanılamıyor"), t!("Windows tuşuyla rustyfiles Başlat menüsünü açmayı etkinleştirin.")),
                Status::Failed => (t!("Pano geçmişi başlatılamadı"), t!("Yeniden deneyin.")),
                Status::Ready if c.revision != 0 => (t!("Henüz kopyalanan bir şey yok"), t!("Metin, dosya veya resim kopyalamak için Ctrl+C’ye basın.")),
                _ => (t!("Pano geçmişi yükleniyor…"), ""),
            };
            // (centred in the room under the search box: the box stays where it is with nothing to list)
            let empty = v_flex().w_full().flex_1().min_h_0().items_center().justify_center().gap(space::SM).px(space::MD).text_center()
                .when(pages.layout.height > 300., |d| d.child(Icon::new(L::ClipboardPaste).size(px(26.)).text_color(p.text_secondary)))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .child(div().text_color(p.text_secondary).child(hint))
                .when_some(c.action(), |d, action| d.child(div().id("clip-settings").mt(space::BADGE_X).h(px(32.)).px(space::MD)
                    .rounded(radius::MEDIUM).flex().items_center().cursor_pointer().bg(p.selection)
                    .when(focused(Stop::Action), |d| d.border_2().border_color(p.accent))
                    .hover(move |s| s.bg(p.hover)).active(move |s| s.bg(p.pressed)).child(action)
                    .on_click(cx.listener(|v, _, _, cx| v.clip_action(cx)))));
            return body.child(empty).into_any_element();
        }
        let clear = div().id("clip-clear").h(px(TITLE)).px(space::SM).rounded(radius::SMALL).flex().items_center().cursor_pointer()
            .when(focused(Stop::Clear), |d| d.border_2().border_color(p.accent))
            .hover(move |s| s.bg(p.hover)).active(move |s| s.bg(p.pressed))
            .child(div().truncate().child(t!("Tümünü temizle")))
            .tooltip(|_, cx| tooltip::label(t!("Sabitlenenler kalır"), cx))
            .on_click(cx.listener(move |v, _, _, cx| v.clip_edit(generation, Edit::Clear, cx)));
        body = body.child(h_flex().w_full().h(px(TITLE)).flex_none().px(space::BADGE_X).items_center().justify_between()
            .child(div().min_w_0().truncate().text_color(p.text_secondary).child(format!("{} · {}", t!("Pano geçmişi"), c.rows.len())))
            .when(c.rows.iter().any(|r| !r.pinned), |d| d.child(clear)));
        let view = c.list.viewport_bounds().size.height;
        let part = |n: usize| view * (n as f32 / c.page as f32);
        let bar = vertical_indicator(view, part(c.rows.len()), part(c.list.logical_scroll_top().item_ix), px(0.), p.text_secondary);
        let rows = list(c.list.clone(), cx.processor(|this, ix, window, cx| this.clip_row(ix, window, cx))).size_full();
        body.child(div().relative().w_full().flex_1().min_h_0().child(rows).children(bar)).into_any_element()
    }

    /// One row of the list, as tall as its content.
    fn clip_row(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = Palette::for_window(window);
        let Some(pages) = &self.pages else { return div().into_any_element() };
        let (c, generation) = (&pages.clipboard, pages.generation);
        let focused = |stop| !pages.tabs && c.focus == stop;
            let row = &c.rows[i];
            let id = row.id;
            let selected = i == c.selected;
            let (icon, label) = match &row.shown {
                clip::Preview::Text(s) => (L::FileText, s.clone()),
                clip::Preview::File(n) => (L::File, n.clone()),
                clip::Preview::Files(n, first) => (L::Files, format!("{} · {first}", t!("{n} dosya").replace("{n}", &n.to_string()))),
                clip::Preview::Image(Some((w, h))) => (L::Image, t!("Resim {w} x {h}").replace("{w}", &w.to_string()).replace("{h}", &h.to_string())),
                clip::Preview::Image(None) => (L::Image, t!("Resim").to_owned()),
            };
            let small = |name: &'static str, icon: L, hint: &'static str, stop: Stop, edit: Edit, cx: &mut Context<Self>| {
                let color = if stop == Stop::Pin && row.pinned { p.accent } else { p.text_secondary };
                div().id((name, id as usize)).size(px(28.)).flex_none().flex().items_center().justify_center().rounded(radius::SMALL)
                    .when(selected && focused(stop), |d| d.border_2().border_color(p.accent))
                    .hover(move |s| s.bg(p.pressed)).child(Icon::new(icon).size(icon::SM).text_color(color))
                    .tooltip(move |_, cx| tooltip::label(hint, cx))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        cx.stop_propagation();
                        v.clip_edit(generation, edit, cx);
                    }))
            };
            let (pin, hint) = if row.pinned { (L::PinOff, t!("Sabitlemeyi kaldır")) } else { (L::Pin, t!("Sabitle")) };
            let lines = c.lines;
            let wraps = lines > 1 && matches!(row.shown, clip::Preview::Text(_));
            // (from the top: the type's icon stays at a row's top left however many lines the row has; the padding and the 28 px boxes
            // keep a row of one line looking centred)
            h_flex().id(("clip-row", id as usize)).w_full().min_h(px(ROW_H)).py(px(8.)).px(space::SM).gap(space::XS)
                .items_start().rounded(radius::MEDIUM).cursor_pointer()
                // every other row is shaded, so that rows of several lines do not run into each other
                .when(i % 2 == 1 && !selected, |d| d.bg(p.hover.opacity(STRIPE)))
                .when(selected, |d| d.bg(p.selection))
                .when(selected && focused(Stop::List), |d| d.border_2().border_color(p.accent))
                .hover(move |s| s.bg(p.hover)).active(move |s| s.bg(p.pressed))
                .on_hover(cx.listener(move |v, on: &bool, _, cx| {
                    let Some(pages) = &mut v.pages else { return };
                    let c = &mut pages.clipboard;
                    if *on { c.hover = Some(id); } else if c.hover == Some(id) { c.hover = None; }
                    cx.notify();
                }))
                .child(match row.thumb.clone() {
                    // a picture shows itself, at the row's height (its size stays in the label)
                    Some(t) => img(t).flex_none().my(px(-4.)).w(px(64.)).h(px(36.)).object_fit(ObjectFit::Contain).rounded(radius::SMALL).into_any_element(),
                    // (a copied file's picture comes a moment after its row: its room is kept, or the name would jump aside)
                    None if matches!(row.shown, clip::Preview::File(_) | clip::Preview::Files(..)) => h_flex().flex_none().w(px(64.)).h(px(28.)).justify_center()
                        .child(Icon::new(icon).size(icon::MD).text_color(p.text_secondary)).into_any_element(),
                    None => div().flex_none().h(px(28.)).flex().items_center()
                        .child(Icon::new(icon).size(icon::MD).text_color(p.text_secondary)).into_any_element(),
                })
                .child(div().flex_1().min_w_0().py(px(4.)).child(div()
                    .map(|d| if wraps { d.overflow_hidden().line_clamp(lines).text_ellipsis() } else { d.truncate() })
                    .child(label)))
                .child(small("clip-pin", pin, hint, Stop::Pin, Edit::Pin(id), cx))
                .child(small("clip-delete", L::X, t!("Sil"), Stop::Delete, Edit::Delete(id), cx))
                .on_click(cx.listener(move |_, _, _, cx| cx.defer(move |cx| host::choose(generation, Tab::Clipboard, host::Choice::Clipboard(id), cx))))
                .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use gpui::{ListAlignment, ListState};
    use super::{ClipKey, Clipboard, Row, Status, Stop, Stroke, clip, search_stroke};

    #[test]
    fn the_box_keeps_its_editing_keys_while_it_has_text() {
        assert!(search_stroke("up", false, false, false) == Some(Stroke::Nav(ClipKey::Up)));
        assert!(search_stroke("down", false, false, false) == Some(Stroke::Nav(ClipKey::Down)));
        assert!(search_stroke("enter", false, false, false) == Some(Stroke::Nav(ClipKey::Enter)));
        for key in ["left", "right", "home", "end", "delete"] {
            assert!(search_stroke(key, false, false, false).is_none(), "{key} edits the text");
        }
        assert!(search_stroke("delete", false, false, true) == Some(Stroke::Nav(ClipKey::Delete)));
        assert!(search_stroke("left", false, true, true) == Some(Stroke::Nav(ClipKey::Left)), "on the tabs, arrows change tab");
        assert!(search_stroke("delete", true, false, true).is_none());
        assert!(search_stroke("a", false, false, true).is_none());
    }

    fn list(status: Status) -> Clipboard {
        let mut c = Clipboard {
            rows: vec![], selected: 0, page: 2,
            focus: Stop::List, status, revision: 0, pending: false, pictures: None, lines: 1, list: ListState::new(0, ListAlignment::Top, gpui::px(200.)), hover: None, moved: false, peek_for: None, peeking: None,
            field: None, query: String::new(), shown_query: String::new(), enter_waiting: false, typed: None, focused: false,
        };
        c.enter();
        c
    }

    fn rows(ids: &[u64]) -> Vec<Row> {
        ids.iter().map(|&id| Row { id, pinned: id == 1, shown: clip::Preview::Text(id.to_string()), thumb: None }).collect()
    }

    #[test]
    fn a_copy_keeps_the_same_entry_visible_and_clear_leaves_a_pinned_entry() {
        let mut c = list(Status::Ready);
        c.refresh(rows(&[1, 3, 2]));
        c.selected = 1;
        c.refresh(rows(&[1, 4, 3, 2]));
        assert_eq!(c.rows[c.selected].id, 3);
        assert_eq!(c.list.item_count(), 4);
        c.focus = Stop::Clear;
        c.refresh(rows(&[1]));
        assert_eq!(c.rows[c.selected].id, 1);
        assert!(c.focus == Stop::List);
        let mut tabs = true;
        c.cycle(&mut tabs, false);
        assert!(!tabs && c.focus == Stop::List);
    }

    #[test]
    fn tab_walks_only_available_actions_in_both_directions() {
        let mut tabs = true;
        let mut c = list(Status::Ready);
        c.refresh(rows(&[2]));
        for stop in [Stop::Clear, Stop::List, Stop::Pin, Stop::Delete] {
            c.cycle(&mut tabs, false);
            assert!(!tabs && c.focus == stop);
        }
        c.cycle(&mut tabs, false);
        assert!(tabs);
        c.cycle(&mut tabs, true);
        assert!(!tabs && c.focus == Stop::Delete);
        c.refresh(vec![]);
        c.cycle(&mut tabs, false);
        assert!(tabs);
        for status in [Status::Off, Status::Failed, Status::Unavailable] {
            let mut c = list(status);
            c.cycle(&mut tabs, false);
            assert!(!tabs && c.focus == Stop::Action);
            c.cycle(&mut tabs, true);
            assert!(tabs);
        }
    }
}
