//! The last texts that were copied from the screen, and the window that shows them: a text can be put right in it before it is copied.
//! They are kept in memory only, and gone with the process.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::*;
use rf_ui::input::InputState;
use rf_ui::{FluentBuilder as _, Icon, IconName as L, h_flex, v_flex};

use super::plan::TextRead;
use super::{links, notice};
use crate::t;
use crate::theme::{self, Palette};

/// How many texts are kept, and how long one may be (characters).
const MOST: usize = 20;
const LONGEST: usize = 100_000;

static TEXTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static OPEN: AtomicBool = AtomicBool::new(false);

/// Puts a text at the top; one that is there already moves up.
fn add(all: &mut Vec<String>, text: String) {
    if text.trim().is_empty() || text.chars().count() > LONGEST {
        return;
    }
    all.retain(|t| *t != text);
    all.insert(0, text);
    all.truncate(MOST);
}

pub fn remember(text: String) {
    add(&mut TEXTS.lock().unwrap_or_else(|e| e.into_inner()), text);
}

/// Whether the text that was copied is the one the window would open with (one that is too long is not kept).
pub fn is_newest(copied: &TextRead) -> bool {
    let TextRead::Copied { first_line } = copied else { return false };
    let texts = TEXTS.lock().unwrap_or_else(|e| e.into_inner());
    texts.first().and_then(|t| t.lines().find(|l| !l.trim().is_empty())).is_some_and(|l| l == first_line)
}

fn all() -> Vec<String> {
    TEXTS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Whether the window is open: a `--snip` process stays for it.
pub fn is_open() -> bool {
    OPEN.load(Ordering::Relaxed)
}

/// A text in the list: its first line, and how many more there are.
fn title(text: &str) -> String {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let first: String = lines.next().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect();
    match lines.count() {
        0 => first,
        more => format!("{first}  +{more}"),
    }
}

struct Handle(WindowHandle<TextsWindow>);
impl Global for Handle {}

/// Opens the window with the newest text, or brings it to the front.
pub fn open(cx: &mut App) {
    let there = cx.try_global::<Handle>().map(|h| h.0);
    if let Some(h) = there
        && h.update(cx, |v, window, cx| {
            v.show(0, window, cx);
            come_forward(window);
        })
        .is_ok()
    {
        return;
    }
    if OPEN.swap(true, Ordering::Relaxed) {
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, size(px(720.), px(440.)), cx)),
        window_min_size: Some(size(px(520.), px(320.))),
        focus: true,
        show: true,
        window_background: theme::cleartype_material(WindowBackgroundAppearance::MicaBackdrop),
        ..rf_ui::title_bar::window_options()
    };
    let opened = cx.open_window(options, move |window, cx| {
        window.set_window_title(t!("Kopyalanan metinler"));
        window.on_window_should_close(cx, |_, cx| {
            cx.defer(closed);
            true
        });
        cx.new(|cx| TextsWindow::new(window, cx))
    });
    cx.spawn(async move |cx| {
        let opened = opened.await;
        cx.update(|cx| match opened {
            Ok(h) => {
                cx.set_global(Handle(h));
                let _ = h.update(cx, |_, window, _| come_forward(window));
            }
            Err(e) => {
                log::warn!("snip: the window of the copied texts: {e:#}");
                closed(cx);
            }
        });
    })
    .detach();
}

/// The overlay that was up never had the keyboard, so Windows would open this window behind the program the user is in.
fn come_forward(window: &mut Window) {
    let hwnd = crate::look::window::hwnd_of(window);
    rf_win::window::reveal_workspace(hwnd);
    if hwnd == 0 || rf_win::switcher::activate::activate(&mut rf_win::switcher::activate::Win32Ops, hwnd) == rf_win::switcher::activate::Outcome::Gone {
        window.activate_window();
    }
}

fn closed(cx: &mut App) {
    if cx.has_global::<Handle>() {
        cx.remove_global::<Handle>();
    }
    OPEN.store(false, Ordering::Relaxed);
    if super::STANDALONE.load(Ordering::Relaxed) {
        return super::ended(cx);
    }
    if !crate::background::side_process() && !crate::workspace::any_main_window(cx) {
        crate::last_window::settle(cx, false);
    }
}

struct TextsWindow {
    texts: Vec<String>,
    at: usize,
    input: Entity<InputState>,
    /// What became of the last copy.
    said: Option<TextRead>,
    glass: crate::glass_watch::WindowGlass,
    focus: FocusHandle,
}

impl TextsWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let texts = all();
        let input = cx.new(|cx| InputState::new(window, cx).rows(15).default_value(texts.first().cloned().unwrap_or_default()));
        input.update(cx, |s, cx| s.focus(window, cx));
        TextsWindow { texts, at: 0, input, said: None, glass: Default::default(), focus: cx.focus_handle() }
    }

    fn show(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.texts = all();
        self.at = at.min(self.texts.len().saturating_sub(1));
        self.said = None;
        let text = self.texts.get(self.at).cloned().unwrap_or_default();
        self.input.update(cx, |s, cx| {
            s.set_value(text, window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    fn text(&self, cx: &App) -> String {
        // (Windows' own line ends, as the shortcut copies them)
        self.input.read(cx).value().to_string().replace("\r\n", "\n").replace('\n', "\r\n")
    }

    fn copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(cx);
        remember(text.clone());
        self.texts = all();
        self.at = 0;
        cx.spawn_in(window, async move |this, cx| {
            let said = notice::copy(text).await;
            let _ = this.update(cx, |v, cx| {
                v.said = Some(said);
                cx.notify();
            });
        })
        .detach();
    }

    fn one_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = rf_win::ocr::one_line(&self.text(cx));
        self.said = None;
        self.input.update(cx, |s, cx| s.set_value(text, window, cx));
        cx.notify();
    }
}

impl Render for TextsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        self.glass.sync(theme::window_glass(), p.dark, theme::cleartype_material(WindowBackgroundAppearance::MicaBackdrop), window, cx, |w: &mut TextsWindow| &mut w.glass);
        let me = cx.entity().downgrade();
        let act = |f: fn(&mut TextsWindow, &mut Window, &mut Context<TextsWindow>)| {
            let me = me.clone();
            move |window: &mut Window, cx: &mut App| {
                let _ = me.update(cx, |v, cx| f(v, window, cx));
            }
        };
        let list = self.texts.iter().enumerate().map(|(i, text)| {
            let on = i == self.at;
            div()
                .id(("copied-text", i))
                .h(px(32.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded(theme::RADIUS_SM)
                .cursor_pointer()
                .text_sm()
                .when(on, |d| d.bg(p.selection))
                .when(!on, |d| d.hover(|s| s.bg(p.hover)))
                .child(div().truncate().child(title(text)))
                .on_click(cx.listener(move |v, _, window, cx| v.show(i, window, cx)))
        });
        let said = match &self.said {
            Some(TextRead::Copied { .. }) => Some(t!("Metin panoya kopyalandı")),
            Some(TextRead::NotCopied) => Some(t!("Metin kopyalanamadı")),
            _ => None,
        };
        let link = links::link_in(&self.input.read(cx).value());
        v_flex()
            .size_full()
            .bg(p.content_bg)
            .text_color(p.text)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|_, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    cx.stop_propagation();
                    window.remove_window();
                    cx.defer(closed);
                }
            }))
            .child(p.title_bar(theme::TITLEBAR_H, h_flex().gap_2().items_center().text_xs().text_color(p.text_secondary).child(t!("Kopyalanan metinler")).into_any_element()))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(v_flex().id("copied-texts").w(px(210.)).h_full().flex_shrink_0().p(px(8.)).gap(px(2.)).overflow_y_scroll().children(list))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .p(px(10.))
                            .gap(px(10.))
                            .child(div().flex_1().min_h_0().overflow_hidden().child(crate::text_menu::textarea(&self.input, &p, Some(p.border))))
                            .child(
                                h_flex()
                                    .gap(px(8.))
                                    .items_center()
                                    .child(div().flex_1().min_w_0().truncate().text_sm().text_color(p.text_secondary).children(said))
                                    .children(link.map(|link| crate::settings_view::icon_button("texts-link", &p, L::ExternalLink, links::shown(&link), move |_, cx| super::open_address(link.clone(), cx))))
                                    .child(crate::settings_view::icon_button("texts-search", &p, L::Search, t!("Web'de ara"), act(|v, _, cx| super::search_web(&v.text(cx), cx))))
                                    .child(crate::settings_view::button("texts-line", &p, t!("Tek satır"), act(TextsWindow::one_line)))
                                    .child(crate::settings_view::button("texts-copy", &p, t!("Kopyala"), act(TextsWindow::copy))),
                            ),
                    ),
            )
            .when(self.texts.is_empty(), |d| d.child(h_flex().p(px(10.)).gap_2().child(Icon::new(L::Type)).child(t!("Henüz metin kopyalanmadı"))))
    }
}

#[cfg(test)]
mod tests {
    use super::{LONGEST, MOST, add, title};

    #[test]
    fn the_newest_text_is_first_once_and_the_oldest_goes() {
        let mut all = Vec::new();
        for i in 0..MOST + 5 {
            add(&mut all, format!("text {i}"));
        }
        assert_eq!((all.len(), all[0].as_str()), (MOST, "text 24"));
        add(&mut all, "text 10".into());
        assert_eq!((all.len(), all[0].as_str(), all.iter().filter(|t| *t == "text 10").count()), (MOST, "text 10", 1));
        let before = all.clone();
        for nothing in [String::new(), " \r\n\t".into(), "x".repeat(LONGEST + 1)] {
            add(&mut all, nothing);
        }
        assert_eq!(all, before);
    }

    #[test]
    fn a_text_is_listed_by_its_first_line() {
        assert_eq!(title("\r\n  One  line\there \r\nTwo\r\n\r\nThree"), "One line here  +2");
        assert_eq!([title(""), title("مرحبا")], ["".to_string(), "مرحبا".to_string()]);
        assert_eq!(title(&"a".repeat(500)).len(), 80);
    }
}
