//! What the tours in Settings share: a practice folder in a tab, and a card in that window that says what to do next. A step is done when
//! the user has done it, not when a button says so. What the steps are is each tour's own ([`Lesson`], `quick_tour`).
//!
//! WHY a folder of its own: the steps name the files they are about, and nothing of the user's can be opened, moved or deleted by trying.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::*;
use rf_ui::{FluentBuilder as _, Icon, IconName, h_flex, tokens::icon, v_flex};

use crate::settings;
use crate::t;
use crate::theme::{self, Palette};
use crate::workspace::Workspace;

/// A practice folder, beside the settings.
pub struct Practice {
    /// (One name in every language: a tour that was cut short is cleaned up at the next start, which may be in another one.)
    pub name: &'static str,
    /// Its files: name under it (at most one folder deep), and what stands in it.
    pub files: &'static [(&'static str, &'static str)],
    /// What stands in the files the user is asked to save in it, under a name of their own.
    pub saved: Option<&'static str>,
}

impl Practice {
    pub fn root(&self) -> Option<PathBuf> {
        Some(settings::app_dir()?.join(self.name))
    }

    /// (a file of the user's that has one of the names is left as it is)
    pub fn make(&self, root: &Path) -> std::io::Result<()> {
        use std::io::Write as _;
        for (name, text) in self.files {
            let path = root.join(name);
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            match std::fs::File::create_new(path) {
                Ok(mut f) => f.write_all(text.as_bytes())?,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Takes away what [`Practice::make`] made, what was saved for practice ([`Practice::saved`]), and nothing else: a file the user put
    /// there or wrote in stays, and its folder with it.
    pub fn remove(&self, root: &Path) {
        // (the length first: a large file of that name is not read)
        let same = |path: &Path, text: &str| std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() == text.len() as u64) && std::fs::read(path).is_ok_and(|b| b == text.as_bytes());
        for (name, text) in self.files {
            let path = root.join(name);
            if same(&path, text) {
                let _ = std::fs::remove_file(path);
            }
        }
        if let Some(text) = self.saved {
            let folders = self.files.iter().filter_map(|(name, _)| Some(root.join(name.split_once('/')?.0)));
            for entry in std::iter::once(root.to_path_buf()).chain(folders).filter_map(|f| std::fs::read_dir(f).ok()).flatten().flatten() {
                if same(&entry.path(), text) {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        for (name, _) in self.files {
            if let Some((folder, _)) = name.split_once('/') {
                let _ = std::fs::remove_dir(root.join(folder));
            }
        }
        let _ = std::fs::remove_dir(root);
    }
}

/// One tour: its folder, and how far the user is in it.
pub trait Lesson: Sized + 'static {
    const PRACTICE: Practice;
    /// Whether it runs, for threads without the app.
    fn flag() -> &'static AtomicBool;
    fn begin(root: PathBuf) -> Self;
    fn root(&self) -> &Path;
    /// It has just begun or ended ([`runs`]).
    fn turned(_: &mut App) {}
    /// What has to end before its files go, waited for on another thread.
    fn finish(&mut self) -> Option<Box<dyn FnOnce() + Send>> {
        None
    }
}

struct Tour<L> {
    workspace: WeakEntity<Workspace>,
    window: AnyWindowHandle,
    /// Its tab was there: from then on a window without it has left the tour.
    seen: bool,
    lesson: L,
}

struct Running<L>(Option<Tour<L>>);
impl<L: 'static> Global for Running<L> {}
impl<L> Default for Running<L> {
    fn default() -> Self {
        Running(None)
    }
}

pub fn runs<L: Lesson>() -> bool {
    L::flag().load(Ordering::Relaxed)
}

/// Whether `folder` is the practice folder, or one in it, of a tour that runs.
pub fn practising<L: Lesson>(folder: Option<&Path>, cx: &App) -> bool {
    runs::<L>() && folder.is_some_and(|f| cx.try_global::<Running<L>>().and_then(|r| r.0.as_ref()).is_some_and(|t| f.starts_with(t.lesson.root())))
}

/// How far the user is in the tour that runs.
pub fn lesson<L: Lesson>(cx: &mut App) -> Option<&mut L> {
    cx.default_global::<Running<L>>().0.as_mut().map(|t| &mut t.lesson)
}

/// The practice folder of a tour that was running when rustyfiles was closed goes (called once, by the main process).
pub fn init<L: Lesson>(cx: &mut App) {
    if let Some(root) = L::PRACTICE.root() {
        cx.background_spawn(async move { L::PRACTICE.remove(&root) }).detach();
    }
}

/// A window was closed: a tour in it has ended.
pub fn window_closed<L: Lesson>(id: WindowId, cx: &mut App) {
    if runs::<L>() && cx.default_global::<Running<L>>().0.as_ref().is_some_and(|t| t.window.window_id() == id) {
        stop::<L>(cx);
    }
}

/// Opens the practice folder in a tab of `workspace` and begins. One that runs already is brought forward instead.
pub fn start<L: Lesson>(workspace: WeakEntity<Workspace>, window: AnyWindowHandle, cx: &mut App) {
    if let Some((window, ws, root)) = cx.default_global::<Running<L>>().0.as_ref().map(|t| (t.window, t.workspace.clone(), t.lesson.root().to_path_buf())) {
        let shown = window.update(cx, |_, window, cx| {
            window.activate_window();
            ws.update(cx, |ws, cx| ws.front_tab_in(&root, window, cx)).is_ok()
        });
        if shown.unwrap_or(false) {
            return;
        }
    }
    // (the files of the tour before go first, or they would take the new ones along)
    let gone = take::<L>(cx).map(|(_, gone)| gone);
    let Some(root) = L::PRACTICE.root() else { return };
    let made = root.clone();
    let files = cx.background_spawn(async move {
        if let Some(gone) = gone {
            gone.await;
        }
        L::PRACTICE.make(&made)
    });
    cx.spawn(async move |cx| {
        if let Err(e) = files.await {
            log::warn!("the practice folder could not be made: {e}");
            let _ = window.update(cx, |_, window, cx| crate::prompt::notice(t!("Alıştırma klasörü oluşturulamadı"), e.to_string(), window, cx));
            return;
        }
        let _ = window.update(cx, |_, window, cx| {
            let Some(ws) = workspace.upgrade() else { return };
            L::flag().store(true, Ordering::Relaxed);
            cx.set_global(Running(Some(Tour { workspace, window: window.window_handle(), seen: false, lesson: L::begin(root.clone()) })));
            L::turned(cx);
            ws.update(cx, |ws, cx| ws.open_tab(rf_core::Location::Path(root), window, cx));
        });
    })
    .detach();
}

/// Ends the tour: its tab closes and its files go.
pub fn end<L: Lesson>(window: &mut Window, cx: &mut App) {
    let Some(tour) = stop::<L>(cx) else { return };
    let _ = tour.workspace.update(cx, |ws, cx| {
        ws.close_tabs_in(tour.lesson.root(), window, cx);
        cx.notify();
    });
}

/// The end without a window: its files go.
fn stop<L: Lesson>(cx: &mut App) -> Option<Tour<L>> {
    let (tour, gone) = take(cx)?;
    gone.detach();
    Some(tour)
}

/// The tour that ran, and the work of taking its files away.
fn take<L: Lesson>(cx: &mut App) -> Option<(Tour<L>, Task<()>)> {
    L::flag().store(false, Ordering::Relaxed);
    let mut tour = cx.default_global::<Running<L>>().0.take()?;
    L::turned(cx);
    let (root, finish) = (tour.lesson.root().to_path_buf(), tour.lesson.finish());
    let gone = cx.background_spawn(async move {
        if let Some(finish) = finish {
            finish();
        }
        L::PRACTICE.remove(&root);
    });
    Some((tour, gone))
}

/// The user did something; `did` says whether that changed the card. Later, not now: it is told from inside the updates of the windows
/// the card is drawn in.
pub fn tell<L: Lesson>(did: impl FnOnce(&mut L) -> bool + 'static, cx: &mut App) {
    if !runs::<L>() {
        return;
    }
    cx.defer(move |cx| {
        let Some(tour) = cx.default_global::<Running<L>>().0.as_mut() else { return };
        let (changed, workspace) = (did(&mut tour.lesson), tour.workspace.clone());
        if workspace.update(cx, |_, cx| if changed { cx.notify() }).is_err() {
            // (its window was closed)
            stop::<L>(cx);
        }
    });
}

/// The tour whose card is to be drawn: the one that runs in this window, while its tab shows the practice folder. `folder`: what the front
/// tab shows, `tabs`: what all of them do. A window whose tabs have all left the folder has ended the tour.
pub fn on_show<'a, L: Lesson>(workspace: EntityId, folder: Option<&Path>, tabs: &[PathBuf], cx: &'a mut App) -> Option<&'a mut L> {
    let tour = cx.default_global::<Running<L>>().0.as_mut().filter(|t| t.workspace.entity_id() == workspace)?;
    let there = tabs.iter().any(|f| f.starts_with(tour.lesson.root()));
    if tour.seen && !there {
        cx.defer(|cx| {
            stop::<L>(cx);
        });
        return None;
    }
    tour.seen |= there;
    if !folder.is_some_and(|f| f.starts_with(tour.lesson.root())) {
        return None;
    }
    cx.default_global::<Running<L>>().0.as_mut().map(|t| &mut t.lesson)
}

/// A button of the card; `main`: the one it is about.
///
/// (one hover either way: an element takes one, a second is a panic in a debug build)
pub fn button(id: &'static str, label: &'static str, main: bool, p: &Palette, run: fn(&mut Window, &mut App)) -> AnyElement {
    div()
        .id(id)
        .px_3()
        .py_1p5()
        .rounded(theme::RADIUS_SM)
        .text_sm()
        .text_color(p.text_secondary)
        .cursor_pointer()
        .map(|d| if main { d.bg(p.accent).text_color(p.accent_text).hover(|d| d.opacity(0.9)) } else { d.hover(|d| d.bg(p.hover)) })
        .child(label)
        .on_click(move |_, window, cx| run(window, cx))
        .into_any_element()
}

/// The card: how far one is (step `at` of `of`), what to do, `more` under it, and the buttons.
#[allow(clippy::too_many_arguments)]
pub fn card(id: &'static str, (at, of): (usize, usize), sign: IconName, title: String, line: String, more: Option<AnyElement>, buttons: Vec<AnyElement>, p: &Palette) -> AnyElement {
    let dots = (0..of).map(|i| div().h(px(4.)).flex_1().rounded_full().bg(if i <= at { p.accent } else { p.border }));
    v_flex()
        .id(id)
        .absolute()
        .left(px(24.))
        .bottom(px(52.))
        .w(px(400.))
        .p_4()
        .gap_2()
        .rounded(theme::RADIUS)
        .bg(p.card_bg)
        .border_1()
        .border_color(p.accent)
        .shadow_lg()
        // (the pointer on the card is not on the row under it)
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(h_flex().w_full().gap_1().children(dots))
        .child(h_flex().gap_2().items_center().child(Icon::new(sign).size(icon::MD).text_color(p.accent)).child(div().font_weight(FontWeight::SEMIBOLD).child(title)))
        .child(div().text_sm().whitespace_normal().text_color(p.text_secondary).child(line))
        .children(more)
        .child(h_flex().gap_1().justify_end().children(buttons))
        .into_any_element()
}
