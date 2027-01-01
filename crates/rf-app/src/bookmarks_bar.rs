//! The bookmarks bar (`crate::bookmarks`, issue 694), under the address bar, as browsers have it: a button per bookmark (a folder of
//! bookmarks opens as a menu), folders and tags dropped on it become bookmarks, and its right-click menu opens, renames, moves and removes
//! them, adds the current folder, and imports or exports the bar as a browser's bookmark file.

use crate::bookmarks::{self, Bookmark};
use crate::fluent_menu::{Item, Menu, MenuIcon};
use rf_ui::size::{RenameSize, rename_frame};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use super::*;
use rf_ui::tokens::icon;

/// The bar's measures: its height, its buttons' and its text's.
#[derive(Clone, Copy)]
pub(super) struct Measures {
    bar: Pixels,
    button: Pixels,
    text: Pixels,
}

impl Measures {
    /// As high as the tab row, with buttons and text as the tabs' (Settings), or as high as the bar's text needs.
    fn now(window: &Window, cx: &App) -> Self {
        if cx.global::<crate::settings::Settings>().bookmarks_bar_tab_height {
            Measures { bar: theme::titlebar_h(), button: px(28.), text: rems(0.875).to_pixels(window.rem_size()) }
        } else {
            let text = rems(0.875).to_pixels(window.rem_size());
            let button = (text + px(12.)).round();
            Measures { bar: button + px(6.), button, text }
        }
    }
}

/// What is carried while a bookmark is dragged: to another place on the bar, into or out of a bookmark folder,
/// or onto the sidebar's pinned folders (it is pinned). It is drawn as the bookmark's own button, following the pointer.
#[derive(Clone)]
pub(super) struct BookmarkDrag {
    /// Path in the bookmarks tree (`[i]` on the bar, `[folder, i]` inside a folder, ...).
    pub(super) path: Vec<usize>,
    name: SharedString,
    target: Option<String>,
    picture: Option<Arc<RenderImage>>,
    folder: bool,
    m: Measures,
}

impl Render for BookmarkDrag {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let tag = self.target.as_deref().and_then(bookmarks::tag_id);
        let icon: AnyElement = match (&self.picture, self.folder, &self.target) {
            _ if tag.is_some() => tag_dot(tag, &p, cx),
            (Some(picture), _, _) => img(picture.clone()).size(px(16.)).flex_shrink_0().into_any_element(),
            (None, true, _) => Icon::new(L::Folder).size(icon::MD).text_color(theme::kind_color(crate::icons::Category::Folder, p.dark)).into_any_element(),
            (None, false, Some(t)) if bookmarks::local_path(t).is_none() => Icon::new(L::Globe).size(icon::MD).text_color(p.text_secondary).into_any_element(),
            _ => div().size(px(16.)).into_any_element(),
        };
        h_flex()
            .h(self.m.button)
            .px_2()
            .gap_1p5()
            .items_center()
            .rounded(theme::RADIUS_SM)
            .bg(p.card_bg)
            .border_1()
            .border_color(p.accent)
            .shadow_md()
            .text_size(self.m.text)
            .text_color(p.text)
            .child(icon)
            .child(div().max_w(px(180.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(self.name.clone()))
    }
}

/// A bookmarked tag's colour, as big as the other bookmarks' icons (grey: the tag is not there any more).
fn tag_dot(id: Option<u32>, p: &Palette, cx: &App) -> AnyElement {
    let color = id.and_then(|id| cx.global::<crate::tags::Tags>().0.def(id)).map_or(p.text_tertiary, |d| crate::tags::color(d.color));
    h_flex().size(px(16.)).flex_shrink_0().justify_center().child(div().size(px(10.)).rounded_full().bg(color)).into_any_element()
}

/// The tag a bookmark leads to, while there is one.
fn tag_of<'a>(b: &Bookmark, cx: &'a App) -> Option<&'a rf_core::tags::TagDef> {
    let Bookmark::Link { target, .. } = b else { return None };
    cx.global::<crate::tags::Tags>().0.def(bookmarks::tag_id(target)?)
}

/// A bookmark's name as it is shown: a tag's own name in the interface's language, as in the sidebar.
fn shown_name(b: &Bookmark, cx: &App) -> String {
    match tag_of(b, cx) {
        Some(tag) if tag.name == b.name() => crate::i18n::td(&tag.name),
        _ => b.name().to_string(),
    }
}

/// The place in a tab a link leads to: a tag's list or a folder (or file), and `None` for a web address.
fn place_of(target: &str) -> Option<Location> {
    bookmarks::tag_id(target).map(Location::Tag).or_else(|| bookmarks::local_path(target).map(Location::Path))
}

/// The width kept at the bar's end for the » button that lists the bookmarks that do not fit.
const OVERFLOW_W: Pixels = px(28.);

/// With "live" dragging (Settings): what is being dragged over the bar and the place it would take there.
#[derive(Clone)]
pub(super) struct DropPreview {
    /// Path of the bookmark being moved (`[i]` on the bar, longer when dragged out of a folder); `None`: something new.
    from: Option<Vec<usize>>,
    /// Its place among the other top-level bookmarks (the bar without the one being moved, if it came from the bar).
    to: usize,
    /// What a new one would be (one folder or file; several make a count).
    new: Option<Bookmark>,
    count: usize,
}

/// Which zone of a bar folder button or popup folder row the pointer is over during a drag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FolderHit {
    Before,
    Into,
    After,
}

/// Open in-window popup stack for a folder on the bookmarks bar (issue 8533).
/// Kept inside the main window so GPUI drag-and-drop works seamlessly into, within, and out of folders.
pub(super) struct FolderPopup {
    /// Path to the deepest open folder; every prefix is shown as one popup level.
    path: Vec<usize>,
    focus: FocusHandle,
    restore: Option<FocusHandle>,
    /// Cached screen-space-relative (window) bounds of each rendered popup level panel.
    panel_rects: Rc<RefCell<Vec<Bounds<Pixels>>>>,
    /// Cached bounds of folder rows inside open popups, used to anchor nested subfolder popups.
    row_rects: Rc<RefCell<HashMap<Vec<usize>, Bounds<Pixels>>>>,
    /// Cached bottom edge of each open popup's last row, so dragging below it appends to the end.
    last_row_bottom: Rc<RefCell<Vec<Option<Pixels>>>>,
    /// Active vertical insertion gap `(level, raw_gap)` while dragging over a popup.
    drop_slot: Option<(usize, usize)>,
    /// Active subfolder target path while dragging over the middle of a folder row inside a popup.
    drop_folder: Option<Vec<usize>>,
}

impl Workspace {
    /// Whether this window has the bar: the setting is on, and in the Open / Save dialog its own setting too.
    pub(super) fn has_bookmarks_bar(&self, cx: &App) -> bool {
        let s = cx.global::<crate::settings::Settings>();
        s.bookmarks_bar && (self.picker.is_none() || s.bookmarks_bar_in_dialogs)
    }

    fn open_bookmark_folder(&mut self, path: Vec<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let restore = self.bookmark_folder.as_ref().and_then(|f| f.restore.clone()).or_else(|| window.focused(cx));
        let focus = self.bookmark_folder.as_ref().map(|f| f.focus.clone()).unwrap_or_else(|| cx.focus_handle());
        window.focus(&focus, cx);
        self.bookmark_folder = Some(FolderPopup {
            path,
            focus,
            restore,
            panel_rects: Default::default(),
            row_rects: Default::default(),
            last_row_bottom: Default::default(),
            drop_slot: None,
            drop_folder: None,
        });
        cx.notify();
    }

    fn close_bookmark_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(folder) = self.bookmark_folder.take() {
            if let Some(restore) = folder.restore {
                window.focus(&restore, cx);
            }
            cx.notify();
        }
    }

    fn clear_popup_drag_state(&mut self) {
        if let Some(folder) = &mut self.bookmark_folder {
            folder.drop_slot = None;
            folder.drop_folder = None;
        }
    }

    fn apply_bookmark_drop(&mut self, from: Vec<usize>, bar_at: Option<usize>, cx: &mut Context<Self>) {
        let into = self.bookmark_folder_drop.take();
        self.bookmark_drop = None;
        self.clear_popup_drag_state();
        self.bookmark_rename = None;
        let (to_folder, to_index) = match into {
            Some(folder_path) => (folder_path, usize::MAX),
            None => (Vec::new(), bar_at.unwrap_or(usize::MAX)),
        };
        if bookmarks::is_same_or_descendant(&from, &to_folder) {
            cx.notify();
            return;
        }
        let mut open_path = self.bookmark_folder.as_ref().map(|f| f.path.clone());
        let valid = {
            let items = bookmarks::items(cx);
            let mut next = (*items).clone();
            if let Some(new_path) = bookmarks::move_item(&mut next, &from, &to_folder, to_index) {
                if let Some(open) = &mut open_path {
                    bookmarks::adjust_path_after_move(open, &from, &new_path);
                }
                true
            } else {
                false
            }
        };
        if !valid {
            cx.notify();
            return;
        }
        if let (Some(folder), Some(open)) = (&mut self.bookmark_folder, open_path) {
            folder.path = open;
        }
        bookmarks::update(cx, move |b| {
            bookmarks::move_item(b, &from, &to_folder, to_index);
        });
    }

    fn apply_new_bookmark_drop(&mut self, list: Vec<Bookmark>, bar_at: Option<usize>, cx: &mut Context<Self>) {
        let into = self.bookmark_folder_drop.take();
        self.bookmark_drop = None;
        self.clear_popup_drag_state();
        let (to_folder, to_index) = match into {
            Some(folder_path) => (folder_path, usize::MAX),
            None => (Vec::new(), bar_at.unwrap_or(usize::MAX)),
        };
        let count = list.len();
        if count == 0 {
            cx.notify();
            return;
        }
        if let Some(folder) = &mut self.bookmark_folder {
            let at = bar_at.unwrap_or(usize::MAX);
            if to_folder.is_empty() {
                for _ in 0..count {
                    bookmarks::adjust_path_after_insert(&mut folder.path, &[], at);
                }
            }
        }
        bookmarks::update(cx, move |b| {
            bookmarks::insert_in_folder(b, &to_folder, to_index, list);
        });
    }

    fn apply_popup_bookmark_drop(&mut self, from: Vec<usize>, to_folder: Vec<usize>, to_index: usize, cx: &mut Context<Self>) {
        self.bookmark_folder_drop = None;
        self.bookmark_drop = None;
        self.clear_popup_drag_state();
        self.bookmark_rename = None;
        if bookmarks::is_same_or_descendant(&from, &to_folder) {
            cx.notify();
            return;
        }
        let mut open_path = self.bookmark_folder.as_ref().map(|f| f.path.clone());
        let valid = {
            let items = bookmarks::items(cx);
            let mut next = (*items).clone();
            if let Some(new_path) = bookmarks::move_item(&mut next, &from, &to_folder, to_index) {
                if let Some(open) = &mut open_path {
                    bookmarks::adjust_path_after_move(open, &from, &new_path);
                }
                true
            } else {
                false
            }
        };
        if !valid {
            cx.notify();
            return;
        }
        if let (Some(folder), Some(open)) = (&mut self.bookmark_folder, open_path) {
            folder.path = open;
        }
        bookmarks::update(cx, move |b| {
            bookmarks::move_item(b, &from, &to_folder, to_index);
        });
    }

    /// The bar, when `has_bookmarks_bar`.
    pub(super) fn render_bookmarks_bar(&mut self, p: &Palette, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.has_bookmarks_bar(cx) {
            self.bookmark_folder = None;
            return None;
        }
        let s = cx.global::<crate::settings::Settings>();
        let explorer_look = s.windows_file_explorer_theme;
        let live = s.bookmarks_live_drag;
        let m = Measures::now(window, cx);
        let items = bookmarks::items(cx);
        let dragging = cx.has_active_drag();
        // (a drag that ended anywhere but on the bar leaves nothing behind)
        if !dragging {
            self.bookmark_folder_drop = None;
            self.clear_popup_drag_state();
        }
        if !live
            || !dragging
            || self.bookmark_drop.as_ref().is_some_and(|pv| pv.from.as_ref().is_some_and(|f| bookmarks::get_at(&items, f).is_none()))
        {
            self.bookmark_drop = None;
        }
        let drop_bg = p.selection;
        let mut bar = h_flex()
            .id("bookmarks-bar")
            .relative()
            .w_full()
            .h(m.bar)
            .flex_shrink_0()
            .px_2()
            .gap_0p5()
            .items_center()
            .overflow_hidden()
            .text_size(m.text)
            .text_color(p.text)
            .when(explorer_look, |d| d.bg(p.toolbar_bg))
            .border_b_1()
            // (the command bar's top edge when it comes right under: the same grey as its other edges)
            .border_color(self.bar_border(p, explorer_look))
            // (without live dragging: the whole bar tinted, and a line or ring on the target bookmark)
            .when(!live, |d| {
                d.drag_over::<ExternalPaths>(move |st, _, _, _| st.bg(drop_bg))
                    .drag_over::<BookmarkDrag>(move |st, _, _, _| st.bg(drop_bg))
                    .drag_over::<PinDrag>(move |st, _, _, _| st.bg(drop_bg))
                    .drag_over::<TagDrag>(move |st, _, _, _| st.bg(drop_bg))
            })
            // live: what comes over the bar gets a place on it, which follows the pointer (`bookmark_drop_over`)
            .when(live, |d| {
                d.on_drag_move::<BookmarkDrag>(cx.listener(|this, ev: &DragMoveEvent<BookmarkDrag>, _, cx| {
                    let inside = ev.bounds.contains(&ev.event.position);
                    if inside {
                        this.clear_popup_drag_state();
                    }
                    let from = ev.drag(cx).path.clone();
                    this.bookmark_drop_track(inside, Some(from), || (None, 1), cx);
                }))
                .on_drag_move::<PinDrag>(cx.listener(|this, ev: &DragMoveEvent<PinDrag>, _, cx| {
                    let inside = ev.bounds.contains(&ev.event.position);
                    if inside {
                        this.clear_popup_drag_state();
                    }
                    let path = ev.drag(cx).path.clone();
                    this.bookmark_drop_track(inside, None, || (Some(Bookmark::for_path(&path)), 1), cx);
                }))
                .on_drag_move::<TagDrag>(cx.listener(|this, ev: &DragMoveEvent<TagDrag>, _, cx| {
                    let inside = ev.bounds.contains(&ev.event.position);
                    if inside {
                        this.clear_popup_drag_state();
                    }
                    let tag = ev.drag(cx).bookmark.clone();
                    this.bookmark_drop_track(inside, None, || (Some(tag), 1), cx);
                }))
                .on_drag_move::<ExternalPaths>(cx.listener(|this, ev: &DragMoveEvent<ExternalPaths>, _, cx| {
                    let inside = ev.bounds.contains(&ev.event.position);
                    if inside {
                        this.clear_popup_drag_state();
                    }
                    let paths = ev.drag(cx).paths().to_vec();
                    this.bookmark_drop_track(inside, None, || (paths.first().map(|p| Bookmark::for_path(p)), paths.len()), cx);
                }))
            })
            // Let go of on the bar: folders and files (from the list, the desktop, Explorer), the sidebar's pinned folders and tags become
            // bookmarks, and bookmarks move into/out of folders or change place.
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                let at = this.bookmark_drop.take().filter(|pv| pv.from.is_none()).map(|pv| pv.to);
                let list: Vec<Bookmark> = paths.paths().iter().map(|p| Bookmark::for_path(p)).collect();
                this.apply_new_bookmark_drop(list, at, cx);
            }))
            .on_drop(cx.listener(|this, d: &BookmarkDrag, _, cx| {
                let from = d.path.clone();
                let at = this.bookmark_drop.take().filter(|pv| pv.from.as_deref() == Some(from.as_slice())).map(|pv| pv.to);
                this.apply_bookmark_drop(from, at, cx);
            }))
            .on_drop(cx.listener(|this, d: &PinDrag, _, cx| {
                let at = this.bookmark_drop.take().filter(|pv| pv.from.is_none()).map(|pv| pv.to);
                this.apply_new_bookmark_drop(vec![Bookmark::for_path(&d.path)], at, cx);
            }))
            .on_drop(cx.listener(|this, d: &TagDrag, _, cx| {
                let at = this.bookmark_drop.take().filter(|pv| pv.from.is_none()).map(|pv| pv.to);
                this.apply_new_bookmark_drop(vec![d.bookmark.clone()], at, cx);
            }))
            .on_click(cx.listener(|this, _, window, cx| {
                this.close_bookmark_folder(window, cx);
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, ev: &MouseDownEvent, window, cx| this.bookmarks_bar_menu(None, ev.position, window, cx)));
        let preview = self.bookmark_drop.clone();
        if items.is_empty() && preview.is_none() && !bookmarks::is_loading(cx) {
            bar = bar.child(
                div()
                    .px_1()
                    .text_xs()
                    .text_color(p.text_tertiary)
                    .whitespace_nowrap()
                    .child(t!("Klasörleri saklamak için buraya sürükleyin ya da yer imlerini içe aktarmak için sağ tıklayın")),
            );
        }
        // Only hide the dragged item from the bar when it came from the top level of the bar itself.
        let hidden_top = preview.as_ref().and_then(|pv| pv.from.as_deref()).filter(|f| f.len() == 1).map(|f| f[0]);
        let others: Vec<usize> = (0..items.len()).filter(|&i| hidden_top != Some(i)).collect();
        let n = others.len();
        // Bookmarks that do not fit, as in a browser: those from `fit` on are left out of sight and listed by a » button at the
        // bar's end.
        let fit = if preview.is_some() { None } else { self.bookmarks_fit.filter(|&f| f < items.len()) };
        let edges: Rc<RefCell<Vec<Option<Pixels>>>> = Rc::new(RefCell::new(vec![None; items.len()]));
        self.bookmark_button_rects.borrow_mut().resize(items.len(), None);
        let btn_rects = self.bookmark_button_rects.clone();
        let bar_rect = self.bookmark_bar_rect.clone();
        let rtl = gpui::layout_rtl();
        for k in 0..=n {
            if let Some(pv) = &preview
                && pv.to.min(n) == k
            {
                let hole = self.bookmark_hole(pv, &items, m, p, cx);
                bar = bar.child(hole);
            }
            if let Some(&i) = others.get(k) {
                let slot = live.then_some((k, k + 1 == n));
                let edge = edges.clone();
                let rects = btn_rects.clone();
                let button = div()
                    .relative()
                    .flex_shrink_0()
                    .when(fit.is_some_and(|f| i >= f), |d| d.invisible())
                    .child(self.bookmark_button(i, &items[i], slot, m, p, cx))
                    .child(
                        canvas(
                            move |b, _, _| {
                                edge.borrow_mut()[i] = Some(end_along(b, rtl));
                                if let Some(slot) = rects.borrow_mut().get_mut(i) {
                                    *slot = Some(b);
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    );
                bar = bar.child(button);
            }
        }
        // (last, so the buttons have been placed: what fits is worked out from where they are)
        let me = cx.entity().downgrade();
        let measuring = preview.is_none();
        bar = bar.child(
            canvas(
                move |bounds, window, cx| {
                    *bar_rect.borrow_mut() = Some(bounds);
                    if !measuring {
                        return;
                    }
                    let end = end_along(bounds, rtl) - px(8.);
                    let fits = bookmarks_that_fit(&edges.borrow(), end, OVERFLOW_W);
                    let _ = me.update(cx, |ws, cx| {
                        if ws.bookmarks_fit != fits {
                            ws.bookmarks_fit = fits;
                            cx.notify();
                            window.request_animation_frame();
                        }
                    });
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        );
        if let Some(f) = fit {
            bar = bar.child(self.bookmarks_overflow_button(f, m, p, cx));
        }
        Some(bar.into_any_element())
    }

    /// The » button at the bar's end, when bookmarks from `from` on do not fit: a click lists them (their folders as submenus).
    fn bookmarks_overflow_button(&mut self, from: usize, m: Measures, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        rf_ui::a11y::menu_button(h_flex().id("bookmarks-overflow"), t!("Daha fazla yer imi"), true)
            .absolute()
            // (an absolute element with a side of its own is not mirrored: it would lie on the first bookmark)
            .map(|d| if gpui::layout_rtl() { d.left(px(4.)) } else { d.right(px(4.)) })
            .top((m.bar - m.button) / 2.)
            .h(m.button)
            .w(OVERFLOW_W - px(4.))
            .justify_center()
            .items_center()
            .rounded(theme::RADIUS_SM)
            .cursor_pointer()
            .hover(|st| st.bg(p.hover))
            .active(|st| st.bg(p.pressed))
            .text_color(p.text_secondary)
            // two chevrons, one over the other, as big as a bookmark's icon (browsers draw it so): a "»" in the bar's text was a speck,
            // and a bigger one sat low, as the glyph does in its line
            .child(Icon::new(L::ChevronRight).size(icon::MD).text_color(p.text_secondary))
            .child(div().ml(px(-10.)).child(Icon::new(L::ChevronRight).size(icon::MD).text_color(p.text_secondary)))
            .tooltip(|_, cx| rf_ui::tooltip::label(t!("Daha fazla yer imi"), cx))
            .on_click(cx.listener(move |_, ev: &ClickEvent, window, cx| {
                let items = bookmarks::items(cx);
                let Some(rest) = items.get(from..) else { return };
                let me = cx.entity().downgrade();
                let pos = point(ev.position().x - px(8.), ev.position().y + px(16.));
                crate::fluent_menu::show(Menu { quick: Vec::new(), items: bookmark_items(me, rest, cx) }, pos, window, cx);
            }))
            .into_any_element()
    }

    /// A bookmark's icon: a folder of bookmarks', the folder's (or file's) own as Windows draws it, a tag's colour, a web address's.
    fn bookmark_icon(&mut self, b: &Bookmark, p: &Palette, cx: &mut Context<Self>) -> (AnyElement, Option<Arc<RenderImage>>) {
        let folder_color = theme::kind_color(crate::icons::Category::Folder, p.dark);
        match b {
            // (the theme's picture for folders, when it has one, as in the file list)
            Bookmark::Folder { .. } => {
                let file = crate::themes::folder_icon_file(false);
                match file.and_then(|f| self.images.update(cx, |im, cx| im.theme_icon(f, crate::image_cache::ui_px(16), cx))) {
                    Some(picture) => (img(picture.clone()).size(px(16.)).flex_shrink_0().into_any_element(), Some(picture)),
                    None => (Icon::new(L::Folder).size(icon::MD).text_color(folder_color).into_any_element(), None),
                }
            }
            Bookmark::Link { target, .. } => match bookmarks::local_path(target) {
                Some(path) => match self.images.update(cx, |im, cx| im.shell_icon_ui(&path.to_string_lossy(), 16, cx)) {
                    Some(picture) => (img(picture.clone()).size(px(16.)).flex_shrink_0().into_any_element(), Some(picture)),
                    None => (Icon::new(L::Folder).size(icon::MD).text_color(folder_color).into_any_element(), None),
                },
                None => match bookmarks::tag_id(target) {
                    tag @ Some(_) => (tag_dot(tag, p, cx), None),
                    None => (Icon::new(L::Globe).size(icon::MD).text_color(p.text_secondary).into_any_element(), None),
                },
            },
        }
    }

    /// The place what is dragged would take (live dragging): the moved bookmark, or the new one, faded on a tinted ground.
    fn bookmark_hole(&mut self, pv: &DropPreview, items: &[Bookmark], m: Measures, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let shown = match &pv.from {
            Some(f) => bookmarks::get_at(items, f).cloned(),
            None => pv.new.clone(),
        };
        let (icon, name): (AnyElement, SharedString) = match (&shown, pv.count) {
            (Some(b), 1) => (self.bookmark_icon(b, p, cx).0, shown_name(b, cx).into()),
            (_, count) => (Icon::new(L::Bookmark).size(icon::MD).text_color(p.accent).into_any_element(), crate::i18n::items(count).into()),
        };
        h_flex()
            .id("bookmark-hole")
            .h(m.button)
            .px_2()
            .gap_1p5()
            .items_center()
            .flex_shrink_0()
            .rounded(theme::RADIUS_SM)
            .bg(p.selection)
            .border_1()
            .border_color(p.selection_border)
            .child(div().opacity(0.45).child(icon))
            .child(div().opacity(0.45).max_w(px(180.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(name))
            .into_any_element()
    }

    /// Something dragged came onto the bar (its place is shown: the moved bookmark's own, or the bar's end until it is over a
    /// bookmark) or left it (a new one's place goes away, a moved top-level bookmark's goes back where it was).
    fn bookmark_drop_track(&mut self, inside: bool, from: Option<Vec<usize>>, new: impl FnOnce() -> (Option<Bookmark>, usize), cx: &mut Context<Self>) {
        match (&mut self.bookmark_drop, inside) {
            (None, true) => {
                let n = bookmarks::items(cx).len();
                let to = match from.as_deref() {
                    Some([top]) => *top,
                    _ => n,
                };
                let (new, count) = new();
                self.bookmark_drop = Some(DropPreview { from, to, new, count });
                cx.notify();
            }
            (Some(pv), false) => {
                if self.bookmark_folder_drop.take().is_some() {
                    cx.notify();
                }
                match pv.from.as_deref() {
                    Some([f]) if pv.to != *f => {
                        pv.to = *f;
                        cx.notify();
                    }
                    Some([_]) => {}
                    _ => {
                        self.bookmark_drop = None;
                        cx.notify();
                    }
                }
            }
            _ => {}
        }
    }

    /// Tracks dragging over a top-level bookmark button. Folder buttons accept drops into their middle 50%
    /// (unless dropping a folder onto itself); their outer 25% edges reorder/insert beside them.
    fn bookmark_bar_item_move(
        &mut self,
        i: usize,
        is_folder: bool,
        allow_into: bool,
        slot: Option<(usize, bool)>,
        bounds: Bounds<Pixels>,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let inside = pos.y >= bounds.top() - px(2.) && pos.y <= bounds.bottom() + px(2.) && pos.x >= bounds.left() && pos.x <= bounds.right();
        if is_folder && inside && allow_into {
            let hit = folder_hit(pos.x, bounds.left(), bounds.size.width, gpui::layout_rtl());
            if hit == FolderHit::Into {
                if self.bookmark_folder_drop.as_deref() != Some(&[i]) {
                    self.bookmark_folder_drop = Some(vec![i]);
                    cx.notify();
                }
                return;
            }
        }
        if self.bookmark_folder_drop.as_deref() == Some(&[i]) {
            self.bookmark_folder_drop = None;
            cx.notify();
        }
        if let Some((k, last)) = slot {
            self.bookmark_drop_over(k, last, bounds, pos, cx);
        }
    }

    /// The pointer, dragging something, is over the bookmark at place `k` among the others (`last`: the one at the bar's end, which takes
    /// the rest of the bar): once past its middle, what is dragged takes the place on its other side. (Past its middle, not just over
    /// it: bookmarks of different widths would otherwise trade places back and forth under a pointer that stands still.)
    fn bookmark_drop_over(&mut self, k: usize, last: bool, bounds: Bounds<Pixels>, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(pv) = self.bookmark_drop.as_mut() else { return };
        if pos.y < bounds.top() - px(2.) || pos.y > bounds.bottom() + px(2.) {
            return;
        }
        let Some(to) = place_over(k, last, pv.to, bounds, pos.x, gpui::layout_rtl()) else { return };
        if to != pv.to {
            pv.to = to;
            cx.notify();
        }
    }

    /// Bookmark `i`'s button; `slot`, with live dragging: its place among the others and whether it is the last.
    fn bookmark_button(&mut self, i: usize, b: &Bookmark, slot: Option<(usize, bool)>, m: Measures, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let (icon, picture) = self.bookmark_icon(b, p, cx);
        let is_folder = matches!(b, Bookmark::Folder { .. });
        let folder_targeted = is_folder && self.bookmark_folder_drop.as_deref() == Some(&[i]);
        let name = shown_name(b, cx);
        let tip: SharedString = match b {
            Bookmark::Link { target, .. } => tag_of(b, cx).map_or_else(|| target.clone(), |tag| crate::i18n::td(&tag.name)).into(),
            Bookmark::Folder { children, .. } => crate::organizer::plural(children.len(), t!("1 yer imi"), t!("{n} yer imi")).into(),
        };
        let accent = p.accent;
        let rtl = gpui::layout_rtl();
        let path = vec![i];
        let drag = BookmarkDrag {
            path: path.clone(),
            name: name.clone().into(),
            target: if let Bookmark::Link { target, .. } = b { Some(target.clone()) } else { None },
            picture,
            folder: is_folder,
            m,
        };
        // (the name being edited: a text field in its place, with the bar's text, in a box that shows it, as a name edited in the list)
        let renaming = self.bookmark_rename.as_ref().is_some_and(|(at, _, _)| *at == path);
        let label: AnyElement = match &self.bookmark_rename {
            Some((at, input, _)) if *at == path => rename_frame(p.card_bg, p.accent)
                .w(px(180.))
                .h(m.button - px(4.))
                .flex()
                .items_center()
                .px(rf_ui::tokens::space::XS)
                .text_size(m.text)
                .text_color(p.text)
                // (a press in it is for the text: it neither drags nor opens the bookmark)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                // Escape leaves the name as it was
                .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                    if ev.keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.bookmark_rename = None;
                        cx.notify();
                    }
                }))
                .child(RenameSize::label(m.text).single(crate::text_menu::input(input).appearance(false)))
                .into_any_element(),
            _ => div().max_w(px(180.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(name.clone()).into_any_element(),
        };
        let folder_open = is_folder && self.bookmark_folder.as_ref().is_some_and(|f| f.path.first() == Some(&i));
        let mut button = rf_ui::a11y::button(h_flex().id(("bookmark", i)), name.clone())
            .relative()
            .h(m.button)
            .px(if renaming { px(4.) } else { px(8.) })
            .gap_1p5()
            .items_center()
            .flex_shrink_0()
            .rounded(theme::RADIUS_SM)
            .cursor_pointer()
            .when(folder_targeted, |d| d.bg(p.selection))
            .when(folder_open && !folder_targeted, |d| d.bg(p.hover))
            .hover(|st| st.bg(p.hover))
            .active(|st| st.bg(p.pressed))
            .tooltip(move |_, cx| rf_ui::tooltip::text(&tip, cx))
            .child(icon)
            .child(label)
            .when(folder_targeted, |d| {
                d.child(div().absolute().inset_0().rounded(theme::RADIUS_SM).border_2().border_color(accent))
            })
            // dragged along the bar it changes place; into a folder it is nested; onto the sidebar's pinned folders it is pinned
            .on_drag(drag, |d: &BookmarkDrag, _, _, cx| cx.new(|_| d.clone()));
        button = match slot {
            // live: the place of what is dragged follows the pointer over the bookmarks (the bar takes the drop)
            Some((k, last)) => button
                .on_drag_move::<BookmarkDrag>(cx.listener(move |this, ev: &DragMoveEvent<BookmarkDrag>, _, cx| {
                    let allow_into = !bookmarks::is_same_or_descendant(&ev.drag(cx).path, &[i]);
                    this.bookmark_bar_item_move(i, is_folder, allow_into, Some((k, last)), ev.bounds, ev.event.position, cx);
                }))
                .on_drag_move::<PinDrag>(cx.listener(move |this, ev: &DragMoveEvent<PinDrag>, _, cx| {
                    this.bookmark_bar_item_move(i, is_folder, true, Some((k, last)), ev.bounds, ev.event.position, cx);
                }))
                .on_drag_move::<TagDrag>(cx.listener(move |this, ev: &DragMoveEvent<TagDrag>, _, cx| {
                    this.bookmark_bar_item_move(i, is_folder, true, Some((k, last)), ev.bounds, ev.event.position, cx);
                }))
                .on_drag_move::<ExternalPaths>(cx.listener(move |this, ev: &DragMoveEvent<ExternalPaths>, _, cx| {
                    this.bookmark_bar_item_move(i, is_folder, true, Some((k, last)), ev.bounds, ev.event.position, cx);
                })),
            // else a line where it will go (or a ring when dropping into a folder's middle), and the drop is the bookmark's
            None => button
                .when(is_folder, |d| {
                    d.on_drag_move::<BookmarkDrag>(cx.listener(move |this, ev: &DragMoveEvent<BookmarkDrag>, _, cx| {
                        let allow_into = !bookmarks::is_same_or_descendant(&ev.drag(cx).path, &[i]);
                        this.bookmark_bar_item_move(i, true, allow_into, None, ev.bounds, ev.event.position, cx);
                    }))
                    .on_drag_move::<PinDrag>(cx.listener(move |this, ev: &DragMoveEvent<PinDrag>, _, cx| {
                        this.bookmark_bar_item_move(i, true, true, None, ev.bounds, ev.event.position, cx);
                    }))
                    .on_drag_move::<TagDrag>(cx.listener(move |this, ev: &DragMoveEvent<TagDrag>, _, cx| {
                        this.bookmark_bar_item_move(i, true, true, None, ev.bounds, ev.event.position, cx);
                    }))
                    .on_drag_move::<ExternalPaths>(cx.listener(move |this, ev: &DragMoveEvent<ExternalPaths>, _, cx| {
                        this.bookmark_bar_item_move(i, true, true, None, ev.bounds, ev.event.position, cx);
                    }))
                })
                .drag_over::<BookmarkDrag>(move |st, d: &BookmarkDrag, _, _| {
                    if folder_targeted {
                        return st;
                    }
                    let forward = d.path.len() == 1 && d.path[0] < i;
                    if forward != rtl { st.border_r_2().border_color(accent) } else { st.border_l_2().border_color(accent) }
                })
                .on_drop(cx.listener(move |this, d: &BookmarkDrag, _, cx| {
                    cx.stop_propagation();
                    let from = d.path.clone();
                    this.apply_bookmark_drop(from, Some(i), cx);
                }))
                .drag_over::<PinDrag>(move |st, _, _, _| {
                    if folder_targeted { st } else if rtl { st.border_r_2().border_color(accent) } else { st.border_l_2().border_color(accent) }
                })
                .on_drop(cx.listener(move |this, d: &PinDrag, _, cx| {
                    cx.stop_propagation();
                    this.apply_new_bookmark_drop(vec![Bookmark::for_path(&d.path)], Some(i), cx);
                }))
                .drag_over::<TagDrag>(move |st, _, _, _| {
                    if folder_targeted { st } else { st.border_l_2().border_color(accent) }
                })
                .on_drop(cx.listener(move |this, d: &TagDrag, _, cx| {
                    cx.stop_propagation();
                    this.apply_new_bookmark_drop(vec![d.bookmark.clone()], Some(i), cx);
                })),
        };
        let rename_path = path.clone();
        button
            .when(is_folder, |d| d.child(Icon::new(L::ChevronDown).size(icon::XS).text_color(p.text_secondary)))
            // a click opens it here (Ctrl, or the setting: in a new tab); a folder opens its interactive popup
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                cx.stop_propagation();
                // (a click into its own name being edited is for the text field)
                if this.bookmark_rename.as_ref().is_some_and(|(at, _, _)| *at == rename_path) {
                    return;
                }
                let items = bookmarks::items(cx);
                let Some(clicked) = items.get(i) else { return };
                match clicked {
                    Bookmark::Link { target, .. } if ev.modifiers().control => {
                        this.bookmark_folder = None;
                        this.open_bookmark(target, Some(ev.modifiers().shift), window, cx);
                    }
                    Bookmark::Link { target, .. } => {
                        this.bookmark_folder = None;
                        this.click_bookmark(target, ev.modifiers().shift, ev.click_count(), window, cx);
                    }
                    Bookmark::Folder { .. } => {
                        if this.bookmark_folder.as_ref().is_some_and(|f| f.path.first() == Some(&i)) {
                            this.close_bookmark_folder(window, cx);
                        } else {
                            this.open_bookmark_folder(vec![i], window, cx);
                        }
                    }
                }
            }))
            // the middle button: in a new tab, as in a browser
            .on_mouse_down(MouseButton::Middle, cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                let items = bookmarks::items(cx);
                if let Some(Bookmark::Link { target, .. }) = items.get(i) {
                    this.bookmark_folder = None;
                    this.open_bookmark(target, Some(ev.modifiers.shift), window, cx);
                }
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.bookmarks_bar_menu(Some(i), ev.position, window, cx);
            }))
            .into_any_element()
    }

    /// Renders the open bookmark folder popup stack inside the window so rows support context menus,
    /// reordering, deleting, and dragging into or out of folders across GPUI (issue 8533).
    pub(super) fn render_bookmark_folder_popups(&mut self, p: &Palette, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.has_bookmarks_bar(cx) {
            self.bookmark_folder = None;
            return None;
        }
        let items = bookmarks::items(cx);
        let (open_path, focus, panel_rects, row_rects, last_row_bottom, drop_slot, drop_folder) = {
            let folder = self.bookmark_folder.as_mut()?;
            if !cx.has_active_drag() {
                folder.drop_slot = None;
                folder.drop_folder = None;
            }
            // Keep only the longest valid folder prefix (in case an external update replaced or shortened the tree).
            let mut valid_len = 0;
            while valid_len < folder.path.len() && bookmarks::folder_children(&items, &folder.path[..=valid_len]).is_some() {
                valid_len += 1;
            }
            folder.path.truncate(valid_len);
            if folder.path.is_empty() {
                self.bookmark_folder = None;
                return None;
            }
            (
                folder.path.clone(),
                folder.focus.clone(),
                folder.panel_rects.clone(),
                folder.row_rects.clone(),
                folder.last_row_bottom.clone(),
                folder.drop_slot,
                folder.drop_folder.clone(),
            )
        };
        let m = Measures::now(window, cx);
        let row_h = (m.text + px(14.)).round().max(px(28.));
        let vp = window.viewport_size();
        let vw = vp.width;
        let vh = vp.height;
        let rtl = gpui::layout_rtl();
        let level_w = px(240.).min((vw - px(16.)).max(px(140.)));
        let card_bg = if self.glass_shown { Hsla { a: 0.94, ..p.content_bg } } else { p.card_bg };
        let prev_row_rects = row_rects.borrow().clone();
        panel_rects.borrow_mut().clear();
        row_rects.borrow_mut().clear();
        *last_row_bottom.borrow_mut() = vec![None; open_path.len()];
        let mut panels: Vec<AnyElement> = Vec::with_capacity(open_path.len());

        for d in 0..open_path.len() {
            let folder_path = open_path[..=d].to_vec();
            let Some(children) = bookmarks::folder_children(&items, &folder_path) else { break };
            let anchor = if d == 0 {
                self.bookmark_button_rects.borrow().get(folder_path[0]).copied().flatten()
            } else {
                prev_row_rects.get(&folder_path).copied()
            };
            let (left, top) = match (d, anchor) {
                (0, Some(a)) => {
                    let x = if rtl { a.right() - level_w } else { a.left() };
                    (x.clamp(px(8.), (vw - level_w - px(8.)).max(px(8.))), a.bottom() + px(2.))
                }
                (0, None) => (px(8.), theme::titlebar_h() + m.bar + px(4.)),
                (_, Some(a)) => {
                    let x = if rtl {
                        let candidate = a.left() - level_w + px(2.);
                        if candidate < px(8.) { a.right() - px(2.) } else { candidate }
                    } else {
                        let candidate = a.right() - px(2.);
                        if candidate > vw - level_w - px(8.) { a.left() - level_w + px(2.) } else { candidate }
                    };
                    (x.clamp(px(8.), (vw - level_w - px(8.)).max(px(8.))), (a.top() - px(4.)).clamp(px(8.), (vh - px(88.)).max(px(8.))))
                }
                (_, None) => (px(16. + d as f32 * 24.), theme::titlebar_h() + m.bar + px(4.)),
            };
            let max_h = (vh - top - px(8.)).max(px(80.));
            let panel_is_empty = children.is_empty();
            let empty_targeted = panel_is_empty && drop_slot == Some((d, 0));

            let mut list = v_flex()
                .id(("bookmark-folder-list", d))
                .w_full()
                .max_h(max_h - px(10.))
                .overflow_y_scroll()
                .gap_0p5();

            if panel_is_empty {
                list = list.child(
                    div()
                        .w_full()
                        .h(row_h)
                        .px_2()
                        .flex()
                        .items_center()
                        .text_size(m.text)
                        .text_color(p.text_tertiary)
                        .child(t!("Boş")),
                );
            } else {
                for (row_ix, child) in children.iter().enumerate() {
                    let mut row_path = folder_path.clone();
                    row_path.push(row_ix);
                    let row_is_folder = matches!(child, Bookmark::Folder { .. });
                    let row_targeted = row_is_folder && drop_folder.as_deref() == Some(row_path.as_slice());
                    let sub_open = row_is_folder && open_path.get(d + 1) == Some(&row_ix);
                    let line_before = drop_slot == Some((d, row_ix));
                    let line_after = row_ix + 1 == children.len() && drop_slot == Some((d, children.len()));
                    let (icon, picture) = self.bookmark_icon(child, p, cx);
                    let name = shown_name(child, cx);
                    let tip: SharedString = match child {
                        Bookmark::Link { target, .. } => tag_of(child, cx).map_or_else(|| target.clone(), |tag| crate::i18n::td(&tag.name)).into(),
                        Bookmark::Folder { children: sub, .. } => crate::organizer::plural(sub.len(), t!("1 yer imi"), t!("{n} yer imi")).into(),
                    };
                    let drag = BookmarkDrag {
                        path: row_path.clone(),
                        name: name.clone().into(),
                        target: if let Bookmark::Link { target, .. } = child { Some(target.clone()) } else { None },
                        picture,
                        folder: row_is_folder,
                        m,
                    };
                    let renaming = self.bookmark_rename.as_ref().is_some_and(|(at, _, _)| *at == row_path);
                    let label: AnyElement = match &self.bookmark_rename {
                        Some((at, input, _)) if *at == row_path => rename_frame(p.card_bg, p.accent)
                            .flex_1()
                            .min_w_0()
                            .h(row_h - px(4.))
                            .flex()
                            .items_center()
                            .px(rf_ui::tokens::space::XS)
                            .text_size(m.text)
                            .text_color(p.text)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                                if ev.keystroke.key == "escape" {
                                    cx.stop_propagation();
                                    this.bookmark_rename = None;
                                    cx.notify();
                                }
                            }))
                            .child(RenameSize::label(m.text).single(crate::text_menu::input(input).appearance(false)))
                            .into_any_element(),
                        _ => div().flex_1().min_w_0().truncate().child(name.clone()).into_any_element(),
                    };
                    let row_rects_cb = row_rects.clone();
                    let last_bottom_cb = last_row_bottom.clone();
                    let rect_path = row_path.clone();
                    let is_last = row_ix + 1 == children.len();
                    let hover_path = row_path.clone();
                    let click_path = row_path.clone();
                    let right_path = row_path.clone();
                    let mid_path = row_path.clone();
                    let move_path = row_path.clone();
                    let move_path_pin = row_path.clone();
                    let move_path_tag = row_path.clone();
                    let move_path_ext = row_path.clone();
                    let accent = p.accent;
                    let row = rf_ui::a11y::button(h_flex().id(("bookmark-folder-row", row_id_hash(&row_path))), name)
                        .relative()
                        .w_full()
                        .h(row_h)
                        .px(if renaming { px(4.) } else { px(8.) })
                        .gap_2()
                        .items_center()
                        .rounded(theme::RADIUS_SM)
                        .text_size(m.text)
                        .text_color(p.text)
                        .cursor_pointer()
                        .when(row_targeted, |el| el.bg(p.selection))
                        .when(sub_open && !row_targeted, |el| el.bg(p.hover))
                        .hover(|st| st.bg(p.hover))
                        .active(|st| st.bg(p.pressed))
                        .tooltip(move |_, cx| rf_ui::tooltip::text(&tip, cx))
                        .child(icon)
                        .child(label)
                        .when(row_is_folder, |el| {
                            el.child(Icon::new(if rtl { L::ChevronLeft } else { L::ChevronRight }).size(icon::XS).text_color(p.text_secondary))
                        })
                        .when(row_targeted, |el| {
                            el.child(div().absolute().inset_0().rounded(theme::RADIUS_SM).border_2().border_color(accent))
                        })
                        .when(line_before, |el| {
                            el.child(div().absolute().top(px(-1.)).left(px(4.)).right(px(4.)).h(px(2.)).rounded_full().bg(accent))
                        })
                        .when(line_after, |el| {
                            el.child(div().absolute().bottom(px(-1.)).left(px(4.)).right(px(4.)).h(px(2.)).rounded_full().bg(accent))
                        })
                        .child(
                            canvas(
                                move |b, _, _| {
                                    row_rects_cb.borrow_mut().insert(rect_path.clone(), b);
                                    if is_last
                                        && let Some(slot) = last_bottom_cb.borrow_mut().get_mut(d)
                                    {
                                        *slot = Some(b.bottom());
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .on_drag(drag, |d: &BookmarkDrag, _, _, cx| cx.new(|_| d.clone()))
                        .on_drag_move::<BookmarkDrag>(cx.listener(move |this, ev: &DragMoveEvent<BookmarkDrag>, _, cx| {
                            let from = ev.drag(cx).path.clone();
                            let allow_into = row_is_folder && !bookmarks::is_same_or_descendant(&from, &move_path);
                            this.popup_row_drag_move(d, row_ix, &move_path, allow_into, ev.bounds, ev.event.position, Some(&from), cx);
                        }))
                        .on_drag_move::<PinDrag>(cx.listener(move |this, ev: &DragMoveEvent<PinDrag>, _, cx| {
                            this.popup_row_drag_move(d, row_ix, &move_path_pin, row_is_folder, ev.bounds, ev.event.position, None, cx);
                        }))
                        .on_drag_move::<TagDrag>(cx.listener(move |this, ev: &DragMoveEvent<TagDrag>, _, cx| {
                            this.popup_row_drag_move(d, row_ix, &move_path_tag, row_is_folder, ev.bounds, ev.event.position, None, cx);
                        }))
                        .on_drag_move::<ExternalPaths>(cx.listener(move |this, ev: &DragMoveEvent<ExternalPaths>, _, cx| {
                            this.popup_row_drag_move(d, row_ix, &move_path_ext, row_is_folder, ev.bounds, ev.event.position, None, cx);
                        }))
                        .when(row_is_folder, |el| {
                            el.on_hover(cx.listener(move |this, &hovered, _, cx| {
                                if hovered && this.bookmark_rename.is_none() && !cx.has_active_drag() && !crate::fluent_menu::is_open(cx)
                                    && let Some(folder) = &mut this.bookmark_folder
                                    && folder.path != hover_path
                                {
                                    folder.path = hover_path.clone();
                                    cx.notify();
                                }
                            }))
                        })
                        .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            if this.bookmark_rename.as_ref().is_some_and(|(at, _, _)| *at == click_path) {
                                return;
                            }
                            let items = bookmarks::items(cx);
                            let Some(clicked) = bookmarks::get_at(&items, &click_path) else { return };
                            match clicked {
                                Bookmark::Link { target, .. } if ev.modifiers().control => {
                                    this.bookmark_folder = None;
                                    this.open_bookmark(target, Some(ev.modifiers().shift), window, cx);
                                }
                                Bookmark::Link { target, .. } => {
                                    this.bookmark_folder = None;
                                    this.click_bookmark(target, ev.modifiers().shift, ev.click_count(), window, cx);
                                }
                                Bookmark::Folder { .. } => {
                                    if let Some(folder) = &mut this.bookmark_folder {
                                        folder.path = click_path.clone();
                                        cx.notify();
                                    }
                                }
                            }
                        }))
                        .on_mouse_down(MouseButton::Middle, cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            let items = bookmarks::items(cx);
                            if let Some(Bookmark::Link { target, .. }) = bookmarks::get_at(&items, &mid_path) {
                                cx.stop_propagation();
                                this.bookmark_folder = None;
                                this.open_bookmark(target, Some(ev.modifiers.shift), window, cx);
                            }
                        }))
                        .on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.bookmark_item_menu(right_path.clone(), ev.position, window, cx);
                        }));
                    list = list.child(row);
                }
            }

            let panel_rects_cb = panel_rects.clone();
            let last_bottom_panel = last_row_bottom.clone();
            let child_count = children.len();
            let drop_folder_bm = folder_path.clone();
            let drop_folder_pin = folder_path.clone();
            let drop_folder_tag = folder_path.clone();
            let drop_folder_ext = folder_path.clone();
            let mut panel = v_flex()
                .id(("bookmark-folder-popup", d))
                .absolute()
                .top(top)
                .left(left)
                .w(level_w)
                .max_h(max_h)
                .p_1()
                .rounded(theme::RADIUS)
                .bg(card_bg)
                .border_1()
                .border_color(if empty_targeted { p.accent } else { p.border })
                .shadow_lg()
                .occlude()
                .when(d == 0, |el| {
                    el.track_focus(&focus)
                        .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                            if ev.keystroke.key == "escape" && this.bookmark_rename.is_none() && !crate::fluent_menu::is_open(cx) {
                                cx.stop_propagation();
                                this.close_bookmark_folder(window, cx);
                            }
                        }))
                        .on_mouse_down_out(cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            if crate::fluent_menu::is_open(cx) || cx.has_active_drag() {
                                return;
                            }
                            if this.bookmark_bar_rect.borrow().is_some_and(|r| r.contains(&ev.position)) {
                                return;
                            }
                            if let Some(folder) = &this.bookmark_folder
                                && folder.panel_rects.borrow().iter().any(|r| r.contains(&ev.position))
                            {
                                return;
                            }
                            this.bookmark_folder = None;
                            cx.notify();
                        }))
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_drag_move::<BookmarkDrag>(cx.listener(move |this, ev: &DragMoveEvent<BookmarkDrag>, _, cx| {
                    this.popup_panel_drag_move(d, child_count, panel_is_empty, ev.bounds, ev.event.position, &last_bottom_panel, cx);
                }))
                .on_drag_move::<PinDrag>(cx.listener({
                    let lb = last_row_bottom.clone();
                    move |this, ev: &DragMoveEvent<PinDrag>, _, cx| {
                        this.popup_panel_drag_move(d, child_count, panel_is_empty, ev.bounds, ev.event.position, &lb, cx);
                    }
                }))
                .on_drag_move::<TagDrag>(cx.listener({
                    let lb = last_row_bottom.clone();
                    move |this, ev: &DragMoveEvent<TagDrag>, _, cx| {
                        this.popup_panel_drag_move(d, child_count, panel_is_empty, ev.bounds, ev.event.position, &lb, cx);
                    }
                }))
                .on_drag_move::<ExternalPaths>(cx.listener({
                    let lb = last_row_bottom.clone();
                    move |this, ev: &DragMoveEvent<ExternalPaths>, _, cx| {
                        this.popup_panel_drag_move(d, child_count, panel_is_empty, ev.bounds, ev.event.position, &lb, cx);
                    }
                }))
                .on_drop(cx.listener(move |this, drag: &BookmarkDrag, _, cx| {
                    cx.stop_propagation();
                    let from = drag.path.clone();
                    let (dest_folder, to_index) = match this.bookmark_folder.as_mut() {
                        Some(f) if f.drop_folder.is_some() => (f.drop_folder.take().unwrap(), usize::MAX),
                        Some(f) => {
                            let raw_gap = f.drop_slot.take().filter(|(lv, _)| *lv == d).map_or(child_count, |(_, g)| g);
                            let same_parent_from = from.split_last().filter(|(_, parent)| *parent == drop_folder_bm.as_slice()).map(|(&ix, _)| ix);
                            (drop_folder_bm.clone(), popup_drop_index(raw_gap, same_parent_from))
                        }
                        None => (drop_folder_bm.clone(), child_count),
                    };
                    this.apply_popup_bookmark_drop(from, dest_folder, to_index, cx);
                }))
                .on_drop(cx.listener(move |this, drag: &PinDrag, _, cx| {
                    cx.stop_propagation();
                    this.popup_new_drop(d, &drop_folder_pin, child_count, vec![Bookmark::for_path(&drag.path)], cx);
                }))
                .on_drop(cx.listener(move |this, drag: &TagDrag, _, cx| {
                    cx.stop_propagation();
                    this.popup_new_drop(d, &drop_folder_tag, child_count, vec![drag.bookmark.clone()], cx);
                }))
                .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                    cx.stop_propagation();
                    let list = paths.paths().iter().map(|p| Bookmark::for_path(p)).collect();
                    this.popup_new_drop(d, &drop_folder_ext, child_count, list, cx);
                }))
                .child(list)
                .child(canvas(move |b, _, _| panel_rects_cb.borrow_mut().push(b), |_, _, _, _| {}).absolute().inset_0());
            if empty_targeted {
                panel = panel.bg(p.selection);
            }
            panels.push(panel.into_any_element());
        }

        Some(deferred(div().absolute().inset_0().children(panels)).with_priority(2).into_any_element())
    }

    fn popup_row_drag_move(
        &mut self,
        level: usize,
        row_ix: usize,
        row_path: &[usize],
        allow_into: bool,
        bounds: Bounds<Pixels>,
        pos: Point<Pixels>,
        drag_from: Option<&[usize]>,
        cx: &mut Context<Self>,
    ) {
        if !bounds.contains(&pos) {
            return;
        }
        self.bookmark_drop = None;
        self.bookmark_folder_drop = None;
        let Some(folder) = &mut self.bookmark_folder else { return };
        if allow_into && folder_hit(pos.y, bounds.top(), bounds.size.height, false) == FolderHit::Into {
            let changed = folder.drop_folder.as_deref() != Some(row_path) || folder.drop_slot.is_some();
            folder.drop_folder = Some(row_path.to_vec());
            folder.drop_slot = None;
            if changed {
                cx.notify();
            }
            return;
        }
        let raw_gap = popup_insert_gap(row_ix, pos.y, bounds);
        let parent = &row_path[..row_path.len() - 1];
        let same_parent_from = drag_from.and_then(|f| f.split_last()).filter(|(_, p)| *p == parent).map(|(&ix, _)| ix);
        let next_slot = if same_parent_from.is_some_and(|from| raw_gap == from || raw_gap == from + 1) {
            None
        } else {
            Some((level, raw_gap))
        };
        let changed = folder.drop_slot != next_slot || folder.drop_folder.is_some();
        folder.drop_folder = None;
        folder.drop_slot = next_slot;
        if changed {
            cx.notify();
        }
    }

    fn popup_panel_drag_move(
        &mut self,
        level: usize,
        child_count: usize,
        is_empty: bool,
        bounds: Bounds<Pixels>,
        pos: Point<Pixels>,
        last_row_bottom: &Rc<RefCell<Vec<Option<Pixels>>>>,
        cx: &mut Context<Self>,
    ) {
        if !bounds.contains(&pos) {
            return;
        }
        self.bookmark_drop = None;
        self.bookmark_folder_drop = None;
        let below_rows = is_empty || last_row_bottom.borrow().get(level).copied().flatten().is_some_and(|b| pos.y > b);
        if below_rows && let Some(folder) = &mut self.bookmark_folder {
            let next_slot = Some((level, child_count));
            if folder.drop_slot != next_slot || folder.drop_folder.is_some() {
                folder.drop_folder = None;
                folder.drop_slot = next_slot;
                cx.notify();
            }
        }
    }

    fn popup_new_drop(&mut self, level: usize, folder_path: &[usize], child_count: usize, list: Vec<Bookmark>, cx: &mut Context<Self>) {
        if list.is_empty() {
            return;
        }
        let (dest_folder, to_index) = match self.bookmark_folder.as_mut() {
            Some(f) if f.drop_folder.is_some() => (f.drop_folder.take().unwrap(), usize::MAX),
            Some(f) => {
                let raw_gap = f.drop_slot.take().filter(|(lv, _)| *lv == level).map_or(child_count, |(_, g)| g);
                (folder_path.to_vec(), raw_gap)
            }
            None => (folder_path.to_vec(), child_count),
        };
        self.clear_popup_drag_state();
        self.bookmark_drop = None;
        self.bookmark_folder_drop = None;
        bookmarks::update(cx, move |b| {
            bookmarks::insert_in_folder(b, &dest_folder, to_index, list);
        });
    }

    /// A plain click on a bookmark: in this tab, or in a new one with Settings → "Open bookmarks in a new tab" on (issue 4478).
    fn click_bookmark(&mut self, target: &str, shift: bool, clicks: usize, window: &mut Window, cx: &mut Context<Self>) {
        let on = cx.global::<crate::settings::Settings>().bookmarks_in_new_tab;
        let in_tab = place_of(target).is_some_and(|loc| self.click_opens_tab(on, &loc, cx));
        // (the second click of a double click: its tab was left behind by the first, and one is enough)
        if in_tab && clicks > 1 {
            return;
        }
        self.open_bookmark(target, in_tab.then_some(shift), window, cx);
    }

    /// Opens a bookmark: a folder or a tag in this tab (or a new one), a file with its program, a web address in the browser.
    /// `new_tab`: `None` opens it in the active tab, `Some(shift)` in a new tab placed as the setting says (see `open_tab_as_set`).
    pub(super) fn open_bookmark(&mut self, target: &str, new_tab: Option<bool>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = bookmarks::tag_id(target) {
            // (the Open / Save dialog has no tabs to add)
            match new_tab.filter(|_| self.picker.is_none()) {
                Some(shift) => self.open_tab_as_set(Location::Tag(id), shift, window, cx),
                None => self.active_tab().update(cx, |tab, cx| tab.open_place(Location::Tag(id), cx)),
            }
            return;
        }
        match bookmarks::local_path(target) {
            Some(path) => {
                // The Open / Save dialog has no tabs to add, and a file there is what is being chosen, not something to start.
                let dialog = self.picker.is_some();
                let new_tab = new_tab.filter(|_| !dialog);
                // Probe and shell-open off the UI thread so unreachable shares or slow disks never freeze the window.
                let target_tab = new_tab.is_none().then(|| {
                    let tab = self.active_tab();
                    (tab.downgrade(), tab.read(cx).location().clone())
                });
                let probe = path.clone();
                let is_file = cx.background_spawn(async move {
                    let is_file = probe.is_file();
                    if is_file && !dialog {
                        if let Err(e) = rf_win::shell::open(&probe) {
                            log::warn!("bookmark: {e:#}");
                        }
                    }
                    is_file
                });
                cx.spawn_in(window, async move |this, cx| {
                    let is_file = is_file.await;
                    if is_file && !dialog {
                        return;
                    }
                    let _ = this.update_in(cx, |ws, window, cx| {
                        if is_file {
                            if let Some((tab, start_loc)) = target_tab
                                && let Some(tab) = tab.upgrade()
                                && tab.read(cx).location() == &start_loc
                            {
                                crate::picker::pick_address_file(ws, tab, path, window, cx);
                            }
                            return;
                        }
                        let loc = Location::Path(path);
                        if let Some(shift) = new_tab {
                            ws.open_tab_as_set(loc, shift, window, cx);
                        } else if let Some((tab, start_loc)) = target_tab
                            && let Some(tab) = tab.upgrade()
                            && tab.read(cx).location() == &start_loc
                        {
                            tab.update(cx, |v, cx| v.open_place(loc, cx));
                        }
                    });
                })
                .detach();
            }
            None => {
                let url = PathBuf::from(target);
                cx.background_spawn(async move {
                    if let Err(e) = rf_win::shell::open(&url) {
                        log::warn!("bookmark: {e:#}");
                    }
                })
                .detach();
            }
        }
    }

    /// The right-click menu of the bar, or of its bookmark `ix`; also the command bar's, which shows the bar again when it is hidden.
    pub(super) fn bookmarks_bar_menu(&mut self, ix: Option<usize>, pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let me = cx.entity().downgrade();
        let now = bookmarks::items(cx);
        let icon = |l: L| MenuIcon::Lucide(l);
        let mut v: Vec<Item> = Vec::new();
        let shown = cx.global::<crate::settings::Settings>().bookmarks_bar;
        if !shown {
            v.push(Item::action(t!("Yer imleri çubuğunu göster"), icon(L::Bookmark), |_, cx| crate::settings::update(cx, |s| s.bookmarks_bar = true)));
            v.push(Item::Separator);
        }
        if let Some(i) = ix
            && let Some(b) = now.get(i)
        {
            if let Bookmark::Link { target, .. } = b {
                let (m, t) = (me.clone(), target.clone());
                v.push(Item::action(t!("Aç"), icon(L::SquareArrowOutUpRight), move |w, cx| {
                    let _ = m.update(cx, |ws, cx| ws.open_bookmark(&t, None, w, cx));
                }));
                if place_of(target).is_some() {
                    let (m, t) = (me.clone(), target.clone());
                    v.push(Item::action(t!("Yeni sekmede aç"), icon(L::Plus), move |w, cx| {
                        let _ = m.update(cx, |ws, cx| ws.open_bookmark(&t, Some(false), w, cx));
                    }));
                }
            }
            let m = me.clone();
            v.push(Item::action(t!("Yeniden adlandır"), icon(L::PencilLine), move |w, cx| {
                let _ = m.update(cx, |ws, cx| ws.start_bookmark_rename(vec![i], w, cx));
            }));
            // right to left the bar's first bookmark is its rightmost one, so the one before is to the right
            let (before, after) = if gpui::layout_rtl() { (t!("Sağa taşı"), t!("Sola taşı")) } else { (t!("Sola taşı"), t!("Sağa taşı")) };
            if i > 0 {
                let m = me.clone();
                v.push(Item::action(before, icon(L::ArrowLeft), move |_, cx| {
                    let _ = m.update(cx, |ws, cx| ws.apply_popup_bookmark_drop(vec![i], Vec::new(), i - 1, cx));
                }));
            }
            if i + 1 < now.len() {
                let m = me.clone();
                v.push(Item::action(after, icon(L::ArrowRight), move |_, cx| {
                    let _ = m.update(cx, |ws, cx| ws.apply_popup_bookmark_drop(vec![i], Vec::new(), i + 1, cx));
                }));
            }
            let m = me.clone();
            v.push(Item::action(t!("Çubuktan kaldır"), icon(L::Trash), move |_, cx| {
                let _ = m.update(cx, |ws, cx| ws.remove_bookmark_at(vec![i], cx));
            }));
            v.push(Item::Separator);
        }
        if let Some(here) = self.active_tab().read(cx).location().path().map(Path::to_path_buf) {
            v.push(Item::action(t!("Bu klasörü çubuğa ekle"), icon(L::Bookmark), move |_, cx| {
                let b = Bookmark::for_path(&here);
                bookmarks::update(cx, |list| list.push(b));
            }));
        }
        let m = me.clone();
        v.push(Item::action(t!("Yer imlerini içe aktar…"), icon(L::Download), move |_, cx| {
            let _ = m.update(cx, |ws, cx| ws.import_bookmarks(cx));
        }));
        let m = me.clone();
        v.push(
            Item::action(t!("Yer imlerini dışa aktar…"), icon(L::Upload), move |_, cx| {
                let _ = m.update(cx, |ws, cx| ws.export_bookmarks(cx));
            })
            .enabled(!bookmarks::is_loading(cx)),
        );
        if shown {
            let tall = cx.global::<crate::settings::Settings>().bookmarks_bar_tab_height;
            v.push(Item::Separator);
            v.push(Item::sub(
                t!("Çubuğun yüksekliği"),
                icon(L::MoveVertical),
                vec![
                    Item::action(t!("Otomatik, yazıya göre"), MenuIcon::None, |_, cx| crate::settings::update(cx, |s| s.bookmarks_bar_tab_height = false)).checked(!tall),
                    Item::action(t!("Sekme satırı kadar"), MenuIcon::None, |_, cx| crate::settings::update(cx, |s| s.bookmarks_bar_tab_height = true)).checked(tall),
                ],
            ));
            v.push(Item::action(t!("Yer imleri çubuğunu gizle"), icon(L::EyeOff), |_, cx| crate::settings::update(cx, |s| s.bookmarks_bar = false)));
        }
        crate::fluent_menu::show(Menu { quick: Vec::new(), items: v }, pos, window, cx);
    }

    /// Right-click menu for a nested bookmark inside a folder popup (issue 8533).
    fn bookmark_item_menu(&mut self, path: Vec<usize>, pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let now = bookmarks::items(cx);
        let Some(b) = bookmarks::get_at(&now, &path) else { return };
        let Some((&ix, parent)) = path.split_last() else { return };
        let sibling_count = bookmarks::folder_children(&now, parent).map_or(0, |list| list.len());
        let me = cx.entity().downgrade();
        let icon = |l: L| MenuIcon::Lucide(l);
        let mut v: Vec<Item> = Vec::new();
        if let Bookmark::Link { target, .. } = b {
            let (m, t) = (me.clone(), target.clone());
            v.push(Item::action(t!("Aç"), icon(L::SquareArrowOutUpRight), move |w, cx| {
                let _ = m.update(cx, |ws, cx| {
                    ws.bookmark_folder = None;
                    ws.open_bookmark(&t, None, w, cx);
                });
            }));
            if place_of(target).is_some() {
                let (m, t) = (me.clone(), target.clone());
                v.push(Item::action(t!("Yeni sekmede aç"), icon(L::Plus), move |w, cx| {
                    let _ = m.update(cx, |ws, cx| {
                        ws.bookmark_folder = None;
                        ws.open_bookmark(&t, Some(false), w, cx);
                    });
                }));
            }
        }
        let (m, p_rename) = (me.clone(), path.clone());
        v.push(Item::action(t!("Yeniden adlandır"), icon(L::PencilLine), move |w, cx| {
            let _ = m.update(cx, |ws, cx| ws.start_bookmark_rename(p_rename.clone(), w, cx));
        }));
        if ix > 0 {
            let (m, p_from, p_parent) = (me.clone(), path.clone(), parent.to_vec());
            v.push(Item::action(t!("Yukarı taşı"), icon(L::ArrowUp), move |_, cx| {
                let _ = m.update(cx, |ws, cx| ws.apply_popup_bookmark_drop(p_from.clone(), p_parent.clone(), ix - 1, cx));
            }));
        }
        if ix + 1 < sibling_count {
            let (m, p_from, p_parent) = (me.clone(), path.clone(), parent.to_vec());
            v.push(Item::action(t!("Aşağı taşı"), icon(L::ArrowDown), move |_, cx| {
                let _ = m.update(cx, |ws, cx| ws.apply_popup_bookmark_drop(p_from.clone(), p_parent.clone(), ix + 1, cx));
            }));
        }
        if let Some((&parent_ix, grandparent)) = parent.split_last() {
            let label = if grandparent.is_empty() { t!("Çubuğa taşı") } else { t!("Üst klasöre taşı") };
            let (m, p_from, p_dest) = (me.clone(), path.clone(), grandparent.to_vec());
            v.push(Item::action(label, icon(L::ArrowUpRight), move |_, cx| {
                let _ = m.update(cx, |ws, cx| ws.apply_popup_bookmark_drop(p_from.clone(), p_dest.clone(), parent_ix + 1, cx));
            }));
        }
        v.push(Item::Separator);
        let (m, p_del) = (me.clone(), path);
        v.push(Item::action(t!("Klasörden kaldır"), icon(L::Trash), move |_, cx| {
            let _ = m.update(cx, |ws, cx| ws.remove_bookmark_at(p_del.clone(), cx));
        }));
        crate::fluent_menu::show(Menu { quick: Vec::new(), items: v }, pos, window, cx);
    }

    fn remove_bookmark_at(&mut self, path: Vec<usize>, cx: &mut Context<Self>) {
        self.bookmark_rename = None;
        if let Some(folder) = &mut self.bookmark_folder
            && !bookmarks::adjust_path_after_remove(&mut folder.path, &path)
            && folder.path.is_empty()
        {
            self.bookmark_folder = None;
        }
        bookmarks::update(cx, move |b| {
            bookmarks::remove_at(b, &path);
        });
        cx.notify();
    }

    /// A bookmark dropped on the sidebar's pinned folders: its folder is pinned (the bookmark stays on the bar).
    pub(super) fn pin_bookmark(&mut self, d: &BookmarkDrag, cx: &mut Context<Self>) {
        let Some(path) = d.target.as_deref().and_then(bookmarks::local_path) else { return };
        let probe = path.clone();
        let is_dir = cx.background_spawn(async move { probe.is_dir() });
        cx.spawn(async move |this, cx| {
            if is_dir.await {
                let _ = this.update(cx, |ws, cx| ws.set_pinned(path, true, cx));
            }
        })
        .detach();
    }

    /// Puts a text field in the place of the bookmark at `path`: Enter, or a click elsewhere, keeps what was typed.
    fn start_bookmark_rename(&mut self, path: Vec<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let name = bookmarks::get_at(&bookmarks::items(cx), &path).map(|b| shown_name(b, cx)).unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |st, cx| st.set_value(name, window, cx));
        let sub = cx.subscribe_in(&input, window, |_, input, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) || matches!(ev, InputEvent::Blur) && !crate::fluent_menu::is_open(cx) {
                let typed = input.read(cx).value().to_string();
                // (after this event: the field and its subscription go away with the edit)
                cx.spawn(async move |this, cx| {
                    let _ = this.update(cx, |ws, cx| ws.finish_bookmark_rename(typed, cx));
                })
                .detach();
            }
        });
        input.update(cx, |st, cx| st.focus(window, cx));
        self.bookmark_rename = Some((path, input, sub));
        cx.notify();
    }

    fn finish_bookmark_rename(&mut self, typed: String, cx: &mut Context<Self>) {
        let Some((path, _, _)) = self.bookmark_rename.take() else { return };
        let name = typed.trim().to_string();
        // (left as it was: a tag's bookmark keeps the tag's own name, and with it follows a rename)
        let as_shown = bookmarks::get_at(&bookmarks::items(cx), &path).is_some_and(|b| shown_name(b, cx) == name);
        if !name.is_empty() && !as_shown {
            bookmarks::update(cx, move |b| {
                bookmarks::rename_at(b, &path, name);
            });
        }
        cx.notify();
    }

    /// Reads a browser's bookmark file into the bar: its bookmarks become the bar when the bar is empty, else a folder of it.
    fn import_bookmarks(&mut self, cx: &mut Context<Self>) {
        let (tx, rx) = futures::channel::oneshot::channel::<Option<PathBuf>>();
        rf_win::sta::run(move |owner| {
            let filters = [(t!("Yer imleri (HTML)"), "*.html;*.htm")];
            let _ = tx.send(rf_win::dialogs::pick(owner, t!("Yer imlerini içe aktar"), rf_win::dialogs::Pick::File { filters: &filters }));
        });
        cx.spawn(async move |_, cx| {
            let Ok(Some(path)) = rx.await else { return };
            let parsed = cx
                .background_executor()
                .spawn(async move {
                    let text = match std::fs::read_to_string(&path) {
                        Ok(text) => text,
                        Err(e) => {
                            log::warn!("bookmarks import: {e}");
                            return None;
                        }
                    };
                    let found = bookmarks::parse_html(text.trim_start_matches('\u{feff}'));
                    log::info!("bookmarks: {} read from {}", found.len(), path.display());
                    (!found.is_empty()).then_some((path, found))
                })
                .await;
            let Some((path, found)) = parsed else { return };
            let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| t!("İçe aktarılanlar").into());
            cx.update(|cx| {
                bookmarks::update(cx, move |b| {
                    if b.is_empty() {
                        *b = found;
                    } else {
                        b.push(Bookmark::Folder { name, children: found });
                    }
                })
            });
        })
        .detach();
    }

    /// Writes the bar as a browser's bookmark file.
    fn export_bookmarks(&mut self, cx: &mut Context<Self>) {
        let html = bookmarks::to_html(&bookmarks::items(cx));
        rf_win::sta::run(move |owner| {
            let filters = [(t!("Yer imleri (HTML)"), "*.html")];
            let picked = rf_win::dialogs::pick(
                owner,
                t!("Yer imlerini dışa aktar"),
                rf_win::dialogs::Pick::Save { filters: &filters, default_name: "rustyfiles-bookmarks.html" },
            );
            if let Some(path) = picked
                && let Err(e) = std::fs::write(&path, html)
            {
                log::warn!("bookmarks: {e:#}");
            }
        });
    }
}

/// Where `b` ends along the bar, a number that grows the way the bar runs: its right edge, or in a right-to-left window its left one
/// counted backwards. There the bookmarks run out at the left, and no right edge ever passed the bar's.
fn end_along(b: Bounds<Pixels>, rtl: bool) -> Pixels {
    if rtl { -b.left() } else { b.right() }
}

/// How many bookmarks fit, from where their buttons end (`end_along`, in order; `None`: not placed), against `end`, the last place a
/// button may reach: `None` when every one fits, else how many fit with `overflow` kept at the end for the » button.
fn bookmarks_that_fit(edges: &[Option<Pixels>], end: Pixels, overflow: Pixels) -> Option<usize> {
    if edges.iter().any(Option::is_none) || edges.iter().flatten().all(|&e| e <= end) {
        return None;
    }
    Some(edges.iter().flatten().take_while(|&&e| e <= end - overflow).count())
}

/// A folder of bookmarks as the rows of its menu (its folders as submenus).
fn bookmark_items(me: WeakEntity<Workspace>, list: &[Bookmark], cx: &App) -> Vec<Item> {
    if list.is_empty() {
        return vec![Item::action(t!("Boş"), MenuIcon::None, |_, _| {}).enabled(false)];
    }
    list.iter()
        .map(|b| match b {
            Bookmark::Link { target, .. } => {
                let (m, t) = (me.clone(), target.clone());
                let icon = match tag_of(b, cx) {
                    Some(tag) => MenuIcon::Dot(crate::tags::color(tag.color)),
                    // (a tag that is not there any more)
                    None if bookmarks::tag_id(target).is_some() => MenuIcon::Lucide(L::Tag),
                    None if bookmarks::local_path(target).is_some() => MenuIcon::Lucide(L::Folder),
                    None => MenuIcon::Lucide(L::Globe),
                };
                Item::action(shown_name(b, cx), icon, move |w, cx| {
                    let _ = m.update(cx, |ws, cx| ws.click_bookmark(&t, false, 1, w, cx));
                })
            }
            Bookmark::Folder { name, children } => Item::sub(name.clone(), MenuIcon::Lucide(L::Folder), bookmark_items(me.clone(), children, cx)),
        })
        .collect()
}

/// Divides a bar folder button or popup folder row into edge reorder zones (25% each) and a middle drop-into zone (50%).
fn folder_hit(pos: Pixels, start: Pixels, len: Pixels, rtl: bool) -> FolderHit {
    if len <= px(0.) {
        return FolderHit::Into;
    }
    let rel = ((pos - start) / len).clamp(0., 1.);
    let rel = if rtl { 1. - rel } else { rel };
    if rel < 0.25 {
        FolderHit::Before
    } else if rel > 0.75 {
        FolderHit::After
    } else {
        FolderHit::Into
    }
}

/// Visual insertion gap `0..=len` while dragging over row `ix` vertically inside a folder popup.
fn popup_insert_gap(ix: usize, pos_y: Pixels, bounds: Bounds<Pixels>) -> usize {
    if pos_y > bounds.center().y { ix + 1 } else { ix }
}

/// Converts a visual gap inside a popup into an insertion index after removing `from_same_parent`.
fn popup_drop_index(raw_gap: usize, from_same_parent: Option<usize>) -> usize {
    match from_same_parent {
        Some(from) if from < raw_gap => raw_gap - 1,
        _ => raw_gap,
    }
}

fn row_id_hash(path: &[usize]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &ix in path {
        h ^= ix as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// The place what is dragged takes with the pointer at `x` over the bookmark at place `k` (`bounds`; `last`: nothing stands after it),
/// when it has the place `to` now. `None`: it keeps it. The pointer's place is never mirrored, and right to left the bar runs to the
/// left: measured from the left there, a bookmark moved on by one went to the bar's end and could not be brought back.
fn place_over(k: usize, last: bool, to: usize, bounds: Bounds<Pixels>, x: Pixels, rtl: bool) -> Option<usize> {
    let x = if rtl { bounds.left() + bounds.right() - x } else { x };
    if (k > 0 && x < bounds.left()) || (!last && x >= bounds.right()) {
        return None;
    }
    let middle = bounds.center().x;
    if k >= to && x > middle {
        Some(k + 1)
    } else if k < to && x < middle {
        Some(k)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{bookmarks_that_fit, end_along};
    use gpui::{Bounds, point, px, size};

    #[test]
    fn a_dragged_bookmark_follows_the_pointer_in_both_directions() {
        use super::place_over;
        use gpui::{Bounds, point, size};
        // three other bookmarks, 100 wide, on a bar 300 wide; `at`: how far along the bar the pointer is
        let over = |k: usize, to: usize, at: f32, rtl: bool| {
            let left = if rtl { 200. - 100. * k as f32 } else { 100. * k as f32 };
            let bounds = Bounds::new(point(px(left), px(0.)), size(px(100.), px(26.)));
            place_over(k, k == 2, to, bounds, px(if rtl { 300. - at } else { at }), rtl)
        };
        for rtl in [false, true] {
            // on past the first one's middle: after it, and not before that
            assert_eq!(over(0, 0, 40., rtl), None, "{rtl}");
            assert_eq!(over(0, 0, 60., rtl), Some(1), "{rtl}");
            // the ones it is not over leave it where it is
            assert_eq!(over(1, 0, 60., rtl), None, "{rtl}");
            assert_eq!(over(2, 0, 60., rtl), None, "{rtl}");
            // past the end of the last: the bar's end; and back again
            assert_eq!(over(2, 1, 340., rtl), Some(3), "{rtl}");
            assert_eq!(over(2, 3, 240., rtl), Some(2), "{rtl}");
            assert_eq!(over(0, 1, 40., rtl), Some(0), "{rtl}");
        }
    }

    #[test]
    fn the_bookmarks_past_the_bars_end_go_behind_the_overflow_button() {
        let edges = |v: &[f32]| v.iter().map(|&e| Some(px(e))).collect::<Vec<_>>();
        // all inside: no button
        assert_eq!(bookmarks_that_fit(&edges(&[100., 200., 300.]), px(300.), px(28.)), None);
        // the last one out: the button takes its room, and the one it covers goes too
        assert_eq!(bookmarks_that_fit(&edges(&[100., 200., 290., 380.]), px(300.), px(28.)), Some(2));
        assert_eq!(bookmarks_that_fit(&edges(&[100., 200., 260., 380.]), px(300.), px(28.)), Some(3));
        // none fits beside the button
        assert_eq!(bookmarks_that_fit(&edges(&[400.]), px(300.), px(28.)), Some(0));
        // not placed yet: nothing decided
        assert_eq!(bookmarks_that_fit(&[Some(px(100.)), None], px(300.), px(28.)), None);
    }

    #[test]
    fn as_many_bookmarks_fit_right_to_left_as_left_to_right() {
        // the same three buttons, 100 wide, in a bar from 50 to `50 + bar`, from its left and from its right
        let fits = |bar: f32, rtl: bool| {
            let at = |x: f32, w: f32| Bounds::new(point(px(x), px(0.)), size(px(w), px(26.)));
            let edges: Vec<_> = (0..3).map(|i| 100. * i as f32).map(|x| Some(end_along(at(if rtl { 50. + bar - x - 100. } else { 50. + x }, 100.), rtl))).collect();
            bookmarks_that_fit(&edges, end_along(at(50., bar), rtl), px(28.))
        };
        for (bar, expected) in [(300., None), (299., Some(2)), (227., Some(1)), (90., Some(0))] {
            assert_eq!(fits(bar, false), expected, "{bar}");
            assert_eq!(fits(bar, true), expected, "{bar} right to left");
        }
    }

    #[test]
    fn folder_hit_splits_edges_and_middle_in_both_directions() {
        use super::{FolderHit, folder_hit};
        assert_eq!(folder_hit(px(10.), px(0.), px(100.), false), FolderHit::Before);
        assert_eq!(folder_hit(px(50.), px(0.), px(100.), false), FolderHit::Into);
        assert_eq!(folder_hit(px(90.), px(0.), px(100.), false), FolderHit::After);
        assert_eq!(folder_hit(px(10.), px(0.), px(100.), true), FolderHit::After);
        assert_eq!(folder_hit(px(50.), px(0.), px(100.), true), FolderHit::Into);
        assert_eq!(folder_hit(px(90.), px(0.), px(100.), true), FolderHit::Before);
        assert_eq!(folder_hit(px(0.), px(0.), px(0.), false), FolderHit::Into);
    }

    #[test]
    fn popup_drop_index_adjusts_for_items_moved_from_the_same_folder() {
        use super::{popup_drop_index, popup_insert_gap};
        let row = Bounds::new(point(px(0.), px(20.)), size(px(200.), px(28.)));
        assert_eq!(popup_insert_gap(1, px(24.), row), 1);
        assert_eq!(popup_insert_gap(1, px(44.), row), 2);
        // Dragging item 0 below item 1 (raw gap 2) lands at index 1 after removing item 0.
        assert_eq!(popup_drop_index(2, Some(0)), 1);
        // Dragging item 2 above item 1 (raw gap 1) lands at index 1.
        assert_eq!(popup_drop_index(1, Some(2)), 1);
        // Dropping an item from outside the folder keeps the raw gap index.
        assert_eq!(popup_drop_index(2, None), 2);
    }
}
