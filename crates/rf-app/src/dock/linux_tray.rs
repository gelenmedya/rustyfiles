//! Linux joins the existing strip and overflow panel at the same boundary
//! as the Windows tray host (#4875). Keep picture conversion off the UI thread.
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use futures::StreamExt;
use gpui::{App, Global, RenderImage, ScrollHandle, Task};
use rf_win::dock::panel::CloseCause;
use rf_win::dock::status_notifier::{self, Entry, Item, Picture};
use rf_win::dock::tray_order::StableId;
use rf_win::dock::tray_strip::{NavKey, nav_key};

use super::tray_source::{Bitmap, IconKey, TrayClick, TrayIcon, TraySnapshot};

struct Feed {
    host: status_notifier::Host,
    generation: u64,
    menu: Option<Menu>,
    request: u64,
    icons: Vec<(Item, TrayIcon)>,
    _pump: Task<()>,
    _updates: Task<()>,
}

impl Global for Feed {}

static NEXT: AtomicU64 = AtomicU64::new(1);

fn bitmap(p: &Picture) -> Bitmap {
    Bitmap { width: p.width, height: p.height, rgba: p.rgba.clone() }
}

fn convert(items: Vec<Item>, old: &[(Item, TrayIcon)]) -> Vec<(Item, TrayIcon)> {
    items.into_iter().map(|it| {
        let previous = old.iter().find(|(item, _)| it.same_registration(item));
        if let Some((item, icon)) = previous && item == &it {
            return (it, icon.clone());
        }
        let key = previous.map_or_else(|| NEXT.fetch_add(1, Ordering::Relaxed), |(_, icon)| icon.key);
        let generation = previous.map_or(1, |(_, icon)| icon.generation + 1);
        let picture = it.picture.as_ref().map(|p| Arc::new(bitmap(p)));
        let id = StableId::from_program(&format!("sni:{}", it.id), 0);
        let icon = TrayIcon { key, generation, picture, tip: it.tip.clone(), id };
        (it, icon)
    }).collect()
}

pub fn on_settings(cx: &mut App) {
    if !cx.try_global::<crate::settings::Settings>().is_some_and(|s| s.shell_tray_host && !s.desktop_only)
        || super::tray_source::simulated()
    {
        stop(cx);
        return;
    }
    if cx.has_global::<Feed>() { return; }
    let (tx, mut rx) = futures::channel::mpsc::unbounded();
    let (mut notify, mut changes) = futures::channel::mpsc::channel(8);
    let mut old = Vec::new();
    let Some(host) = status_notifier::subscribe(move |items| {
        old = convert(items, &old);
        let _ = tx.unbounded_send(old.clone());
    }, move |item| { let _ = notify.try_send(item.clone()); }) else { return };
    let pump = cx.spawn(async move |cx| {
        while let Some(mut icons) = rx.next().await {
            while let Ok(latest) = rx.try_recv() { icons = latest; }
            cx.update(|cx| {
                if cx.has_global::<Feed>() {
                    let feed = cx.global_mut::<Feed>();
                    let gone = feed.menu.as_ref().is_some_and(|m| !icons.iter().any(|(it, i)| i.key == m.key && it.same_menu(&m.item)));
                    feed.icons = icons;
                    feed.generation += 1;
                    if gone { super::panel::close(CloseCause::Chosen, cx); }
                    super::tray_strip::layout_changed(cx);
                }
            });
        }
    });
    let updates = cx.spawn(async move |cx| {
        while let Some(item) = changes.next().await {
            // A single action can change several menu properties at once.
            cx.background_executor().timer(std::time::Duration::from_millis(70)).await;
            let Some((request, parent, item)) = cx.update(|cx| {
                let feed = cx.try_global::<Feed>()?;
                let menu = feed.menu.as_ref()?;
                let mut changed = menu.item.same_menu(&item);
                while let Ok(other) = changes.try_recv() { changed |= menu.item.same_menu(&other); }
                changed.then_some((feed.request, *menu.parents.last()?, menu.item.clone()))
            }) else { continue };
            let result = cx.background_executor().spawn(async move { read_menu(&item, parent, false) }).await;
            cx.update(|cx| {
                let Some(feed) = cx.try_global::<Feed>().filter(|f| f.request == request) else { return };
                let Some(menu) = feed.menu.as_ref().filter(|m| m.parents.last() == Some(&parent)) else { return };
                // If the app emptied or withdrew its menu, Enter must not
                // send a command from the previous layout (#4875).
                let Some((rows, images)) = result else { dismiss_menu(cx); return };
                if rows == menu.rows { return; }
                let id = menu.cursor.map(|i| menu.rows[i].id);
                if let Some(menu) = &mut cx.global_mut::<Feed>().menu {
                    menu.rows = rows;
                    menu.restore(id);
                    let old = std::mem::replace(&mut menu.images, images);
                    retire(old, cx);
                }
                super::tray_strip::layout_changed(cx);
            });
        }
    });
    cx.set_global(Feed { host, generation: 0, menu: None, request: 0, icons: Vec::new(), _pump: pump, _updates: updates });
}

pub fn stop(cx: &mut App) {
    if cx.has_global::<Feed>() {
        if super::panel::overflow_rect(cx).is_some() { super::panel::close(CloseCause::Chosen, cx); }
        cx.remove_global::<Feed>();
        super::tray_strip::layout_changed(cx);
    }
}

pub(super) fn snapshot(cx: &App) -> Option<TraySnapshot> {
    let feed = cx.try_global::<Feed>()?;
    Some(TraySnapshot {
        generation: feed.generation,
        icons: feed.icons.iter().map(|(_, icon)| icon.clone()).collect(),
    })
}

pub(super) fn refresh(cx: &App) {
    if let Some(feed) = cx.try_global::<Feed>() { feed.host.refresh(); }
}

fn wheel(delta: gpui::ScrollDelta) -> (i32, bool) {
    // GPUI reports three lines per Linux wheel notch. SNI clients normally
    // expect 120 units, with smaller deltas for a touchpad (#4875).
    let (x, y) = match delta {
        gpui::ScrollDelta::Lines(p) => (p.x, p.y),
        gpui::ScrollDelta::Pixels(p) => (f32::from(p.x) / 16., f32::from(p.y) / 16.),
    };
    let horizontal = x.abs() > y.abs();
    let delta = if horizontal { x } else { y };
    ((delta * 40.).round() as i32, horizontal)
}

pub(super) fn scroll(key: IconKey, delta: gpui::ScrollDelta, cx: &App) -> bool {
    let Some(feed) = cx.try_global::<Feed>() else { return false };
    let Some((item, _)) = feed.icons.iter().find(|(_, icon)| icon.key == key) else { return false };
    let (delta, horizontal) = wheel(delta);
    feed.host.scroll(item, delta, horizontal)
}

#[test]
fn a_notch_and_smooth_horizontal_motion_keep_their_sign_and_axis() {
    use gpui::{ScrollDelta, point, px};
    assert_eq!(wheel(ScrollDelta::Lines(point(0., -3.))), (-120, false));
    assert_eq!(wheel(ScrollDelta::Pixels(point(px(4.), px(0.1)))), (10, true));
}

pub(super) fn opens_menu(key: IconKey, kind: rf_win::dock::tray_strip::ClickKind, cx: &App) -> bool {
    cx.try_global::<Feed>().is_some_and(|feed| feed.icons.iter().any(|(item, icon)| icon.key == key && item.opens_menu(kind)))
}

pub(super) fn deliver(key: IconKey, click: &TrayClick, cx: &mut App) -> bool {
    let Some(feed) = cx.try_global::<Feed>() else { return false };
    let Some((item, _)) = feed.icons.iter().find(|(_, icon)| icon.key == key && icon.id == click.id) else { return false };
    if !item.opens_menu(click.kind) { return feed.host.click(item, click.kind, click.at); }
    open_menu(key, item.clone(), vec![0], click.clone(), cx);
    true
}

type MenuImages = HashMap<i32, Arc<RenderImage>>;

fn read_menu(item: &Item, parent: i32, opening: bool) -> Option<(Vec<Entry>, MenuImages)> {
    let rows = item.menu_rows(parent, opening)?;
    let images = rows.iter().filter_map(|r| {
        let picture = r.picture.as_ref()?;
        Some((r.id, super::tray_strip::to_image(&bitmap(picture))?))
    }).collect();
    Some((rows, images))
}

// The overflow window is reused. Give its old menu pictures back to
// GPUI on each replacement, including the trip to a submenu (#4875).
fn retire(images: MenuImages, cx: &mut App) {
    super::tray_strip::retire(images.into_values().collect(), cx);
}

struct Menu {
    key: IconKey,
    item: Item,
    parents: Vec<i32>,
    click: TrayClick,
    rows: Vec<Entry>,
    images: MenuImages,
    cursor: Option<usize>,
    scroll: ScrollHandle,
    from_grid: bool,
}

impl Menu {
    fn restore(&mut self, id: Option<i32>) {
        self.cursor = None;
        if let Some(i) = self.rows.iter().position(|r| Some(r.id) == id && r.enabled && !r.separator) {
            self.focus(i);
        }
    }

    fn focus(&mut self, index: usize) {
        self.cursor = Some(index);
        self.scroll.scroll_to_item(index + usize::from(self.parents.len() > 1));
    }
}

fn open_menu(key: IconKey, item: Item, parents: Vec<i32>, click: TrayClick, cx: &mut App) {
    let request = NEXT.fetch_add(1, Ordering::Relaxed);
    cx.global_mut::<Feed>().request = request;
    let parent = *parents.last().unwrap_or(&0);
    let queried = item.clone();
    let fetch = cx.background_executor().spawn(async move { read_menu(&queried, parent, true) });
    cx.spawn(async move |cx| {
        let result = fetch.await;
        cx.update(|cx| {
            let Some(feed) = cx.try_global::<Feed>().filter(|f| f.request == request) else { return };
            if !feed.icons.iter().any(|(current, icon)| icon.key == key && current.same_menu(&item)) { return; }
            let Some((rows, images)) = result else {
                if let Some(previous) = feed.menu.as_ref().filter(|m| m.key == key) {
                    if parents.len() < previous.parents.len() { dismiss_menu(cx); }
                } else if parent == 0 {
                    feed.host.click(&item, click.kind, click.at);
                }
                return;
            };
            let previous = feed.menu.as_ref().filter(|m| m.key == key);
            let from_grid = previous.map_or_else(|| super::panel::overflow_rect(cx).is_some(), |m| m.from_grid);
            // Go back to the entry that opened the submenu, even if the
            // application moved it while showing its children (#4875).
            let back = previous.and_then(|m| m.parents.get(parents.len())).copied();
            let mut menu = Menu { key, item, parents, click, rows, images, cursor: None, scroll: ScrollHandle::new(), from_grid };
            menu.restore(back);
            if let Some(old) = cx.global_mut::<Feed>().menu.replace(menu) { retire(old.images, cx); }
            super::tray_tip::block(true, cx);
            if super::panel::overflow_rect(cx).is_none() {
                super::panel::toggle_overflow(cx);
            } else {
                super::tray_strip::layout_changed(cx);
            }
        });
    }).detach();
}

pub(super) fn clear_menu(cx: &mut App) {
    if cx.has_global::<Feed>() {
        let feed = cx.global_mut::<Feed>();
        feed.request = 0;
        if let Some(old) = feed.menu.take() {
            retire(old.images, cx);
            super::tray_tip::block(false, cx);
        }
    }
}

fn dismiss_menu(cx: &mut App) {
    if cx.global::<Feed>().menu.as_ref().is_some_and(|m| m.from_grid) {
        clear_menu(cx);
        super::tray_strip::layout_changed(cx);
    } else {
        super::panel::close(CloseCause::Escape, cx);
    }
}

pub(super) fn menu_size(cx: &App) -> Option<(f32, f32)> {
    let menu = cx.try_global::<Feed>()?.menu.as_ref()?;
    let back = if menu.parents.len() > 1 { 32. } else { 0. };
    let height = menu.rows.iter().map(|r| if r.separator { 9. } else { 32. }).sum::<f32>();
    let limit = super::host::monitor_work(cx).map_or(500., |(s, work)| work.height() as f32 / s - 120.);
    Some((270., (height + 12. + back).min(limit.max(72.))))
}

fn choose(id: Option<i32>, cx: &mut App) {
    let Some(feed) = cx.try_global::<Feed>() else { return };
    let Some(menu) = &feed.menu else { return };
    let Some((item, _)) = feed.icons.iter().find(|(_, icon)| icon.key == menu.key) else { return };
    let mut parents = menu.parents.clone();
    if let Some(id) = id {
        let Some(row) = menu.rows.iter().find(|r| r.id == id && r.enabled && !r.separator) else { return };
        if !row.submenu {
            let (id, item) = (row.id, item.clone());
            super::panel::close(CloseCause::Chosen, cx);
            cx.background_executor().spawn(async move { item.select(id) }).detach();
            return;
        }
        if parents.contains(&row.id) || parents.len() >= 12 { return; }
        parents.push(row.id);
    } else if parents.len() > 1 {
        parents.pop();
    } else {
        dismiss_menu(cx);
        return;
    }
    open_menu(menu.key, item.clone(), parents, menu.click.clone(), cx);
}

#[derive(Debug, PartialEq, Eq)]
enum MenuStep {
    Move(usize),
    Choose(i32),
    Back,
    Stay,
}

fn navigate(rows: &[Entry], cursor: Option<usize>, key: NavKey) -> MenuStep {
    use NavKey::*;
    let active = |row: &Entry| row.enabled && !row.separator;
    match key {
        Left | Escape => MenuStep::Back,
        Activate | Right => cursor.and_then(|i| rows.get(i))
            .filter(|r| active(r) && (key == Activate || r.submenu))
            .map_or(MenuStep::Stay, |r| MenuStep::Choose(r.id)),
        Home | End | Up | Down | ShiftTab | Tab => {
            let backwards = matches!(key, End | Up | ShiftTab);
            let start = cursor.filter(|_| !matches!(key, Home | End))
                .map_or(0, |i| if backwards { i } else { i + 1 });
            let n = rows.len();
            (0..n).map(|i| if backwards { (start + n - 1 - i) % n } else { (start + i) % n })
                .find(|&i| active(&rows[i])).map_or(MenuStep::Stay, MenuStep::Move)
        }
        _ => MenuStep::Stay,
    }
}

fn mnemonic(rows: &[Entry], cursor: Option<usize>, key: &str) -> MenuStep {
    let mut chars = key.chars();
    let (Some(ch), None) = (chars.next(), chars.next()) else { return MenuStep::Stay };
    let mut matches = rows.iter().enumerate().filter(|(_, r)| r.enabled && !r.separator
        && r.mnemonic.is_some_and(|m| m.to_lowercase().eq(ch.to_lowercase())));
    let Some((first, row)) = matches.next() else { return MenuStep::Stay };
    // A repeated mnemonic cycles through the choices. Only a unique
    // enabled mnemonic is enough to execute a command (#4875).
    if matches.clone().next().is_none() { return MenuStep::Choose(row.id); }
    let next = cursor.filter(|&i| i >= first).and_then(|i| matches.find(|(j, _)| *j > i));
    MenuStep::Move(next.map_or(first, |(i, _)| i))
}

pub(super) fn menu_key(stroke: &gpui::Keystroke, cx: &mut App) -> bool {
    let Some(menu) = cx.try_global::<Feed>().and_then(|f| f.menu.as_ref()) else { return false };
    let m = stroke.modifiers;
    let step = match nav_key(&stroke.key, m.shift, m.control, m.alt) {
        Some(key) => navigate(&menu.rows, menu.cursor, key),
        None if !m.control && !m.platform => mnemonic(&menu.rows, menu.cursor, &stroke.key),
        None => MenuStep::Stay,
    };
    match step {
        MenuStep::Move(i) => {
            if let Some(menu) = &mut cx.global_mut::<Feed>().menu { menu.focus(i); }
        }
        MenuStep::Choose(id) => cx.defer(move |cx| choose(Some(id), cx)),
        MenuStep::Back => cx.defer(|cx| choose(None, cx)),
        MenuStep::Stay => {}
    }
    true
}

pub(super) fn menu_view(hover: gpui::Hsla, cx: &App) -> Option<gpui::Div> {
    use gpui::*;
    use rf_ui::FluentBuilder as _;
    let menu = cx.try_global::<Feed>()?.menu.as_ref()?;
    let mut list = div().id("sni-menu").size_full().p(px(6.)).overflow_y_scroll().track_scroll(&menu.scroll);
    if menu.parents.len() > 1 {
        list = list.child(div().id("sni-back").flex().items_center().gap(px(6.)).h(px(32.)).px(px(10.)).cursor_pointer().hover(|d| d.bg(hover))
            .on_click(|_, _, cx| cx.defer(|cx| choose(None, cx))).child("←").child(crate::t!("Geri")));
    }
    for (i, row) in menu.rows.iter().enumerate() {
        if row.separator {
            list = list.child(div().h(px(9.)).py(px(4.)).child(div().h(px(1.)).bg(hover)));
            continue;
        }
        let id = row.id;
        list = list.child(div().id(("sni-row", id as u32 as usize)).flex().items_center().h(px(32.)).px(px(8.)).rounded(px(6.))
            .when(!row.enabled, |d| d.opacity(0.45))
            .when(menu.cursor == Some(i), |d| d.bg(hover))
            .when(row.enabled, |d| d.cursor_pointer().hover(|d| d.bg(hover))
                .on_click(move |_, _, cx| cx.defer(move |cx| choose(Some(id), cx))))
            .child(div().w(px(18.)).flex_shrink_0().child(match (row.radio, row.checked) {
                (true, true) => "●", (true, false) => "○", (false, true) => "✓", _ => "",
            }))
            .when_some(menu.images.get(&id), |d, image| d.child(img(image.clone()).size(px(16.)).flex_shrink_0().mr(px(6.))))
            .child(div().flex_1().min_w_0().truncate().child(row.label.clone()))
            .when(!row.shortcut.is_empty(), |d| d.child(div().ml(px(6.)).max_w(px(112.)).truncate().text_xs().opacity(0.75).child(row.shortcut.clone())))
            .when(row.submenu, |d| d.child("›")));
    }
    Some(div().size_full().child(list))
}

#[cfg(test)]
mod tests {
    use super::*;
    use MenuStep::*;
    use NavKey::*;

    #[test]
    fn menu_navigation_skips_separators_and_disabled_rows_in_both_directions() {
        let row = |id| Entry { id, enabled: true, ..Default::default() };
        let rows = [
            Entry { enabled: false, ..row(1) },
            row(12),
            Entry { separator: true, ..row(2) },
            Entry { submenu: true, ..row(39) },
            Entry { enabled: false, ..row(8) },
        ];
        assert_eq!(navigate(&rows, None, Home), Move(1));
        assert_eq!(navigate(&rows, Some(1), End), Move(3));
        assert_eq!(navigate(&rows, Some(1), ShiftTab), Move(3));
        assert_eq!(navigate(&rows, Some(3), Tab), Move(1));
        assert_eq!(navigate(&rows, Some(1), Down), Move(3));
        assert_eq!(navigate(&rows, Some(3), Up), Move(1));
        assert_eq!(navigate(&rows, Some(1), Right), Stay);
        assert_eq!(navigate(&rows, Some(3), Right), Choose(39));
        assert_eq!(navigate(&rows, Some(1), Activate), Choose(12));
        assert_eq!(navigate(&rows, Some(0), Activate), Stay);
        assert_eq!(navigate(&[], None, End), Stay);
        assert_eq!(navigate(&rows[..1], None, Up), Stay);
        assert_eq!(navigate(&rows, Some(3), Left), Back);
    }

    #[test]
    fn only_a_unique_enabled_mnemonic_opens_a_command() {
        let entry = |id, ch| Entry { id, mnemonic: Some(ch), enabled: true, ..Default::default() };
        let rows = [entry(6, 'O'), entry(9, 'o'), entry(10, 'Я'), Entry { enabled: false, ..entry(12, 'Я') }];
        assert_eq!(mnemonic(&rows, None, "o"), Move(0));
        assert_eq!(mnemonic(&rows, Some(0), "O"), Move(1));
        assert_eq!(mnemonic(&rows, Some(1), "o"), Move(0));
        assert_eq!(mnemonic(&rows, None, "я"), Choose(10));
        assert_eq!(mnemonic(&rows, None, "unknown"), Stay);
    }
}
