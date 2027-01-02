//! The form for one of the user's own words of the search (Settings → Search → "Words and commands"; what a word does: `words.rs`).

use std::path::{Path, PathBuf};

use gpui::*;
use rf_settings::quick_command::expand_path;
use rf_settings::search_word::SearchWord;
use rf_ui::dialog::{Colors, Dialog, Form};
use rf_ui::input::InputState;
use rf_ui::{h_flex, v_flex, tokens::{space, typography}};

use crate::settings::{self, Settings};
use crate::settings_view::{button, switch};
use crate::t;
use crate::theme::Palette;

struct WordEditor {
    /// The row it was opened for, and what stood there.
    was: Option<(usize, SearchWord)>,
    word: Entity<InputState>,
    opens: Entity<InputState>,
    arguments: Entity<InputState>,
    admin: bool,
}

pub(crate) fn edit(index: Option<usize>, window: &mut Window, cx: &mut App) {
    let was = index.and_then(|i| Some((i, cx.global::<Settings>().quick_search_own_words.get(i)?.clone())));
    let now = was.as_ref().map(|(_, w)| w.clone()).unwrap_or_default();
    let mut field = |value: String, hint: &'static str| cx.new(|cx| InputState::new(window, cx).default_value(value).placeholder(hint));
    let form = WordEditor {
        word: field(now.word, t!("örneğin: faturalar")),
        opens: field(now.opens, r"C:\Work\Invoices"),
        arguments: field(now.arguments, "{text}"),
        admin: now.admin,
        was,
    };
    crate::workspace::show_dialog(t!("Sözcük"), form, window, cx);
}

pub(crate) fn controls(index: usize, word: SearchWord, p: &Palette) -> impl IntoElement {
    h_flex()
        .gap_2()
        .child(button(("edit-search-word", index), p, t!("Düzenle"), move |window, cx| edit(Some(index), window, cx)))
        .child(button(("remove-search-word", index), p, t!("Kaldır"), move |_, cx| {
            settings::update(cx, |s| {
                // (another window may have changed the list meanwhile)
                if s.quick_search_own_words.get(index) == Some(&word) {
                    s.quick_search_own_words.remove(index);
                }
            });
        }))
}

impl Focusable for WordEditor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.word.focus_handle(cx)
    }
}

impl Form for WordEditor {
    fn field_row(&self, window: &Window, cx: &App) -> Option<usize> {
        [&self.word, &self.opens, &self.arguments].into_iter().position(|f| f.focus_handle(cx).is_focused(window))
    }

    fn body(&self, window: &Window, cx: &mut Context<Dialog<Self>>) -> (Div, Colors) {
        let p = Palette::for_window(window);
        let field = |label: &'static str, input: &Entity<InputState>| v_flex().min_w_0().gap(space::XS).child(label).child(crate::text_menu::input(input));
        let (folder, file) = (self.opens.clone(), self.opens.clone());
        let editor = cx.weak_entity();
        let admin = switch("word-admin", &p, self.admin, move |_, cx| {
            let _ = editor.update(cx, |dialog, cx| {
                dialog.form.admin = !dialog.form.admin;
                cx.notify();
            });
        });
        let rows = v_flex()
            .gap(space::SM)
            .child(field(t!("Yazılan sözcük"), &self.word).flex_none())
            .child(
                h_flex()
                    .flex_none()
                    .gap(space::SM)
                    .items_end()
                    .child(field(t!("Klasör, program, betik ya da web adresi"), &self.opens).flex_1())
                    .child(button("word-folder", &p, t!("Klasör…"), move |window, cx| browse(folder.clone(), true, window, cx)))
                    .child(button("word-file", &p, t!("Dosya…"), move |window, cx| browse(file.clone(), false, window, cx))),
            )
            .child(field(t!("Bağımsız değişkenler (isteğe bağlı)"), &self.arguments).flex_none().child(
                typography::CAPTION.apply(div()).text_color(p.text_secondary).child(t!("{text} sözcükten sonra yazılandır (web adresinde de), {folder} açık klasör, {selection} seçili öğelerdir.")),
            ))
            .child(h_flex().flex_none().pt(space::XS).justify_between().gap(space::MD).child(t!("Yönetici olarak çalıştır")).child(admin));
        (rows, p.dialog_colors())
    }

    fn submit(&self, cx: &mut App) -> Result<(), &'static str> {
        let read = |f: &Entity<InputState>| f.read(cx).value().trim().to_string();
        let new = SearchWord { word: read(&self.word), opens: read(&self.opens).trim_matches('"').to_string(), arguments: read(&self.arguments), admin: self.admin };
        let list = &cx.global::<Settings>().quick_search_own_words;
        check(&new, self.was.as_ref().map(|(i, _)| *i), list)?;
        let was = self.was.clone();
        settings::update(cx, |s| save(&mut s.quick_search_own_words, was, new));
        Ok(())
    }
}

/// Why `new` cannot be kept, at the place `at` of the `list` (None: a new one).
fn check(new: &SearchWord, at: Option<usize>, list: &[SearchWord]) -> Result<(), &'static str> {
    // (with a space in it, what follows the word could not be told from the word)
    if new.word.is_empty() || new.word == "?" || (new.takes_text() && new.word.contains(' ')) {
        return Err(t!("Boşluksuz bir sözcük yazın."));
    }
    if list.iter().enumerate().any(|(i, w)| Some(i) != at && super::fold(&w.word) == super::fold(&new.word)) {
        return Err(t!("Bu sözcük zaten var."));
    }
    let known = super::words::is_address(&new.opens) || Path::new(&expand_path(&new.opens)).is_absolute() || crate::quick_commands::valid_program(&new.opens);
    if known { Ok(()) } else { Err(t!("Tam bir yol, PATH üzerindeki bir programın adını ya da bir web adresi girin.")) }
}

fn save(list: &mut Vec<SearchWord>, was: Option<(usize, SearchWord)>, new: SearchWord) {
    match was {
        // (changed or removed in another window while the form was open: that stays)
        Some((i, old)) => {
            if let Some(row) = list.get_mut(i).filter(|row| **row == old) {
                *row = new;
            }
        }
        None => list.push(new),
    }
}

fn browse(input: Entity<InputState>, folder: bool, window: &Window, cx: &mut App) {
    choose(folder, window, cx, move |path, window, cx| input.update(cx, |input, cx| input.set_value(path.to_string_lossy().into_owned(), window, cx)));
}

/// Asks for a folder, then for the name it comes up under.
pub(crate) fn add_favourite(window: &mut Window, cx: &mut App) {
    choose(true, window, cx, |folder, window, cx| crate::aliases::edit_dialog(folder, window, cx));
}

fn choose(folder: bool, window: &Window, cx: &mut App, then: impl FnOnce(PathBuf, &mut Window, &mut App) + 'static) {
    use rf_win::dialogs::{Pick, pick};
    let window = window.window_handle();
    let (send, receive) = futures::channel::oneshot::channel();
    let (title, all) = (if folder { t!("Bir klasör seçin") } else { t!("Program seçin") }, t!("Tüm dosyalar"));
    rf_win::sta::run(move |owner| {
        let filters = [(all, "*.*")];
        let _ = send.send(pick(owner, title, if folder { Pick::Folder } else { Pick::File { filters: &filters } }));
    });
    cx.spawn(async move |cx| {
        if let Ok(Some(path)) = receive.await {
            let _ = window.update(cx, |_, window, cx| then(path, window, cx));
        }
    })
    .detach();
}

#[cfg(all(test, windows))]
mod tests {
    // (by name: `gpui::*` brings its own `test`)
    use super::{SearchWord, check, save};

    fn word(word: &str, opens: &str) -> SearchWord {
        SearchWord { word: word.into(), opens: opens.into(), ..Default::default() }
    }

    #[test]
    fn only_a_word_that_can_work_is_kept() {
        let list = [word("work", r"C:\Work"), word("web", "https://example.com")];
        for good in [word("a", r"D:\"), word("two words", r"C:\Work"), word("tool", "notepad"), word("temp", "%TEMP%"), word("s", "ms-settings:display")] {
            assert_eq!(check(&good, None, &list), Ok(()), "{good:?}");
        }
        for bad in [word("", r"D:\"), word("?", r"D:\"), word("a", ""), word("a", r"tools\x.exe"), word("WORK", r"D:\"), word("a b", "https://example.com/{text}")] {
            assert!(check(&bad, None, &list).is_err(), "{bad:?}");
        }
        assert_eq!(check(&word("Work", r"D:\"), Some(0), &list), Ok(()), "the word itself, edited");
    }

    #[test]
    fn a_word_changed_elsewhere_meanwhile_is_left_alone() {
        let mut list = vec![word("a", r"C:\")];
        save(&mut list, Some((0, word("a", r"D:\"))), word("b", r"E:\"));
        assert_eq!(list, [word("a", r"C:\")]);
        save(&mut list, Some((0, word("a", r"C:\"))), word("b", r"E:\"));
        save(&mut list, None, word("c", r"E:\"));
        assert_eq!(list, [word("b", r"E:\"), word("c", r"E:\")]);
    }
}
