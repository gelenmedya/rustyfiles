//! The user's own words in HyperSearch (`Settings::quick_search_words`): a favourite folder, a web address, a program or a script, and
//! the folder aliases of the address bar, which name favourite folders too. They come before everything: they were set up to be there.

use std::path::{Path, PathBuf};

use gpui::*;
use rf_settings::quick_command::expand_path;
use rf_settings::search_word::SearchWord;

use super::commands::{self, Commands, Does, Here};
use super::{Item, Section, Target, fold};
use crate::program_launch::{Arg, accepts_program};
use crate::settings::Settings;
use crate::t;

/// How many letters of an own word bring it up; a shorter word is found when it is all there.
const FIRST_LETTERS: usize = 2;
const MAX_OWN: usize = 5;

/// The user's words with the folder aliases, which name favourite folders too; a word goes before an alias of the same name.
pub(super) fn own(s: &Settings) -> Vec<SearchWord> {
    let aliases = s.folder_aliases.iter().map(|(name, folder)| SearchWord { word: name.clone(), opens: folder.display().to_string(), ..Default::default() });
    s.quick_search_own_words.iter().cloned().chain(aliases).collect()
}

fn row(title: String, detail: String, target: Target) -> Item {
    Item { target, title, detail, section: Section::Word, score: 0 }
}

fn does(title: String, detail: String, does: Does) -> Item {
    row(title, detail, Target::Command { does })
}

/// "https://…", "mailto:…", "ms-settings:display": a scheme of two letters or more, so that a drive is none.
pub(super) fn is_address(s: &str) -> bool {
    s.split_once(':').is_some_and(|(scheme, _)| {
        scheme.len() > 1 && scheme.starts_with(|c: char| c.is_ascii_alphabetic()) && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    })
}

fn encoded(text: &str) -> String {
    text.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn is_script(program: &str) -> bool {
    Path::new(program).extension().is_some_and(|e| e.eq_ignore_ascii_case("ps1"))
}

/// The place on this computer that a word opens. None for one on the network too: a server that is off holds the answer back for many
/// seconds, and with it every row of the search. What is there is seen when the word is used ([`start`]).
fn local_place(w: &SearchWord) -> Option<PathBuf> {
    let path = PathBuf::from(expand_path(&w.opens));
    (!is_address(&w.opens) && path.is_absolute() && !rf_win::drives::is_network_path(&path)).then_some(path)
}

fn is_gone(w: &SearchWord) -> bool {
    local_place(w).is_some_and(|path| !path.exists())
}

/// The row of an own word (looks at the disk: not on the interface's thread).
fn own_row(w: &SearchWord, text: &str) -> Item {
    let title = if text.is_empty() { w.word.clone() } else { format!("{} {text}", w.word) };
    if w.takes_text() && text.is_empty() {
        return does(format!("{} …", w.word), w.opens.clone(), Does::Fill(format!("{} ", w.word)));
    }
    if is_address(&w.opens) {
        let url = w.opens.replace("{text}", &encoded(text));
        return row(title, url.clone(), Target::Url { url });
    }
    let start = || Does::Start { word: w.clone(), text: text.to_string() };
    if let Some(path) = local_place(w) {
        let Ok(there) = std::fs::metadata(&path) else {
            return does(title, format!("{}: {}", t!("Bulunamadı"), path.display()), start());
        };
        if there.is_dir() || (w.arguments.trim().is_empty() && !w.admin && !is_script(&w.opens)) {
            return row(title, path.display().to_string(), Target::Path { path, dir: there.is_dir() });
        }
    }
    does(title, format!("{} {}", w.opens, w.arguments.replace("{text}", text)).trim().to_string(), start())
}

/// The rows of the user's `own` words for `query`, and those of the commands (`None`: they are off). Looks at the disk: not on the
/// interface's thread.
pub(super) fn found(query: &str, own: &[SearchWord], here: Option<Option<&Here>>) -> (Vec<Item>, Commands) {
    let typed = query.trim();
    let q = fold(typed);
    let commands = || here.map(|here| commands::found(query, here)).unwrap_or_default();
    if own.is_empty() || q.is_empty() {
        return (Vec::new(), commands());
    }
    if typed == "?" {
        return (own.iter().map(|w| own_row(w, "")).collect(), Commands { alone: true, ..commands() });
    }
    // the user's own: the whole word first, then the ones that begin so
    let mut mine: Vec<(bool, &SearchWord, &str)> = Vec::new();
    for w in own {
        let word = fold(w.word.trim());
        if word == q {
            mine.push((false, w, ""));
        } else if w.takes_text()
            && let Some((first, text)) = typed.split_once(' ')
            && fold(first) == word
        {
            mine.push((false, w, text.trim()));
        } else if word.starts_with(&q) && q.chars().count() >= FIRST_LETTERS {
            mine.push((true, w, ""));
        }
    }
    mine.sort_by_key(|(begins, ..)| *begins);
    let whole = mine.first().is_some_and(|(begins, ..)| !begins);
    // (a text after the word: nothing else is meant, so nothing is looked for)
    let alone = mine.first().is_some_and(|(begins, _, text)| !begins && !text.is_empty());
    let mut rows: Vec<Item> = Vec::new();
    for (begins, w, text) in mine.into_iter().take(MAX_OWN) {
        // (typed in full it says that it is gone; before that it would only stand over what there is)
        if begins && is_gone(w) {
            continue;
        }
        let row = own_row(w, text);
        if !rows.iter().any(|r| r.target.key() == row.target.key()) {
            rows.push(row);
        }
    }
    // (a word of the user's own takes the place of the command of that name)
    (rows, if whole { Commands { alone, ..Default::default() } } else { commands() })
}

/// `words` before the rows of the search, which do not list once more what a word opens.
pub(super) fn before(words: Vec<Item>, mut found: Vec<Item>) -> Vec<Item> {
    found.retain(|i| !words.iter().any(|w| w.target.key() == i.target.key()));
    found.splice(0..0, words);
    found
}

/// Starts the program of a word, for the folder the search was opened from.
pub(super) fn run(word: SearchWord, text: String, here: Option<&Here>, cx: &mut App) {
    let folder = here.map(|h| h.folder.clone()).filter(|f| crate::ctx_menu::can_open_terminal(f));
    start(word, text, folder, here.map(|h| h.selection.to_vec()).unwrap_or_default(), cx);
}

/// The arguments an own word's program gets.
fn arguments(word: &SearchWord, text: &str, folder: Option<&Path>, selection: &[PathBuf]) -> anyhow::Result<Vec<Arg>> {
    let args = crate::quick_commands::arguments(&word.arguments, folder, selection)?;
    // (put in after the line is split: a text with spaces or quotes stays the one argument it was meant to be. As a path from then on,
    // for the same checks: what is typed or pasted there is no more a part of the command than a file's name is)
    Ok(args.into_iter().map(|a| match a {
        Arg::Text(t) if t.to_string_lossy().contains("{text}") => Arg::Path(t.to_string_lossy().replace("{text}", text).into()),
        other => other,
    }).collect())
}

fn start(word: SearchWord, text: String, folder: Option<PathBuf>, selection: Vec<PathBuf>, cx: &mut App) {
    let run = move || -> anyhow::Result<Option<PathBuf>> {
        let mut args = arguments(&word, &text, folder.as_deref(), &selection)?;
        let mut program = expand_path(&word.opens);
        let own_folder = Path::new(&program).parent().filter(|p| p.is_absolute()).map(Path::to_path_buf);
        if is_script(&program) {
            // (a double click on one opens it in an editor; here it is meant to run, whatever scripts Windows lets run by itself)
            let file = Arg::Path(std::mem::replace(&mut program, "powershell.exe".into()).into());
            let before = ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"].map(|a| Arg::Text(a.into()));
            args.splice(0..0, before.into_iter().chain([file]));
        }
        let path = PathBuf::from(&program);
        // (one on the network, which nobody asked before now)
        if path.is_absolute() && path.is_dir() {
            return Ok(Some(path));
        }
        if path.is_absolute() && !accepts_program(&path) && !word.admin {
            // (a file that is no program, with arguments or gone since: opened as a double click would)
            rf_win::openrules::open(&path)?;
            return Ok(None);
        }
        let exe = crate::quick_commands::find_program(program)?;
        let dir = folder.or(own_folder);
        if word.admin {
            return crate::program_launch::launch_elevated(exe, args, dir);
        }
        crate::program_launch::launch(exe, args, dir)
    };
    let (send, result) = futures::channel::oneshot::channel();
    super::launch(move || {
        let _ = send.send(run());
    });
    cx.spawn(async move |cx| match result.await {
        Ok(Ok(Some(folder))) => {
            cx.update(|cx| crate::workspace::route_ipc(folder.to_string_lossy().into_owned(), cx));
        }
        Ok(Err(e)) => {
            log::warn!("quick search: a word's program: {e:#}");
            cx.update(|cx| {
                if let Some(w) = cx.active_window() {
                    let _ = w.update(cx, |_, window, cx| crate::program_launch::launch_error(e, window, cx));
                }
            });
        }
        _ => {}
    })
    .detach();
}

#[cfg(all(test, windows))]
mod tests {
    // (by name: `gpui::*` brings its own `test`)
    use super::{Arg, Does, Item, Path, SearchWord, Target, arguments, before, found, is_address};

    fn word(word: &str, opens: &str, arguments: &str) -> SearchWord {
        SearchWord { word: word.into(), opens: opens.into(), arguments: arguments.into(), admin: false }
    }

    fn done(items: &[Item]) -> Vec<Does> {
        items.iter().filter_map(|i| match &i.target { Target::Command { does } => Some(does.clone()), _ => None }).collect()
    }

    #[test]
    fn a_favourite_comes_up_with_its_first_letters_and_the_whole_word_goes_first() {
        let temp = std::env::temp_dir();
        let own = [word("invoices", temp.to_str().unwrap(), ""), word("inv", "https://example.com", ""), word("g", "https://example.com/?q={text}", "")];
        let gone = [word("letters", r"C:\rf-test-no-such-folder", "")];
        assert_eq!((found("let", &gone, None).0.len(), done(&found("letters", &gone, None).0).len()), (0, 1), "one that is gone only when it is asked for");
        let titles = |q: &str| found(q, &own, None).0.into_iter().map(|i| i.title).collect::<Vec<_>>();
        assert_eq!(titles("inv"), ["inv", "invoices"]);
        assert_eq!(titles("INVO"), ["invoices"]);
        assert!(titles("f").is_empty() && titles("invoices2").is_empty() && titles(" ").is_empty());
        let folder = found("invoi", &own, None).0.remove(0);
        assert_eq!(folder.target, Target::Path { path: temp, dir: true });
    }

    /// A server that is off keeps whoever asks for its files waiting: the row is there without asking.
    #[test]
    fn a_place_on_the_network_is_not_looked_at_while_typing() {
        let nas = [word("nas", r"\\rf-test-no-such-server\share", "")];
        let at = std::time::Instant::now();
        let rows = found("na", &nas, None).0;
        assert_eq!(done(&rows), [Does::Start { word: nas[0].clone(), text: String::new() }]);
        assert!(at.elapsed() < std::time::Duration::from_millis(500), "{:?}", at.elapsed());
    }

    #[test]
    fn a_text_after_a_word_goes_into_its_address() {
        let own = [word("g", "https://example.com/?q={text}", "")];
        let (rows, commands) = found("g cats & dogs", &own, None);
        assert!(commands.alone);
        assert_eq!(rows[0].target, Target::Url { url: "https://example.com/?q=cats%20%26%20dogs".into() });
        assert_eq!(done(&found("g", &own, None).0), [Does::Fill("g ".into())]);
        assert!(found("get cats", &own, None).0.is_empty());
    }

    #[test]
    fn a_text_stays_one_argument_of_the_program() {
        let w = word("note", "tool.exe", "--say \"{text}\" {folder}");
        let args = arguments(&w, "two \"words\"", Some(Path::new(r"C:\A b")), &[]).unwrap();
        assert_eq!(args, [Arg::Text("--say".into()), Arg::Path("two \"words\"".into()), Arg::Path(r"C:\A b".into())]);
    }

    #[test]
    fn an_own_word_takes_the_place_of_the_command_of_that_name() {
        let home = |own: &[SearchWord]| found("~", own, Some(None)).1.rows.len();
        assert_eq!((home(&[]), home(&[word("~", "https://example.com", "")])), (1, 0));
        // "?" lists both
        let (own, all) = found("?", &[word("x", "https://example.com", "")], Some(None));
        assert_eq!((own.len(), all.rows.len(), all.alone), (1, 1, true));
    }

    #[test]
    fn what_a_word_opens_is_listed_once() {
        let temp = std::env::temp_dir();
        let row = found("invoices", &[word("invoices", temp.to_str().unwrap(), "")], None).0.remove(0);
        let file = Item { title: "found".into(), ..row.clone() };
        assert_eq!(before(vec![row], vec![file]).into_iter().map(|i| i.title).collect::<Vec<_>>(), ["invoices"]);
    }

    #[test]
    fn an_address_is_told_from_a_drive() {
        assert!(is_address("https://example.com") && is_address("ms-settings:display"));
        assert!(!is_address(r"C:\Work") && !is_address("notepad"));
    }
}
