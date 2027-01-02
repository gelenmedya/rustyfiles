//! QuickSearch, tried out: a practice folder with a few files, and a card in that window that says what to do next (`tour`). Started from
//! Settings only; nothing offers it by itself.
//!
//! In that folder typing opens QuickSearch, forgives typos and has a preview shortcut whatever Settings say
//! ([`practising`]), so it can be tried before it is turned on. The last card asks whether it stays on; no setting changes before.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use gpui::*;
use rf_ui::IconName as L;

use crate::settings::{self, Settings};
use crate::theme::Palette;
use crate::tour::{self, Lesson, Practice, button};
use crate::t;

/// The files of the practice folder: name under it, and what stands in it.
const FILES: [(&str, &str); 8] = [
    ("project-report.md", "# Project report\n\nOnly a file to practise with. You found it although you did not type its whole name.\n"),
    ("report January.txt", "January\n\nOnly a file to practise with.\n"),
    ("report February.txt", "February\n\nOnly a file to practise with.\n"),
    ("report March.txt", "March\n\nOnly a file to practise with.\n"),
    ("meeting notes.txt", "Notes\n\nOnly a file to practise with.\n"),
    ("shopping list.txt", "Bread, milk, tea\n\nOnly a file to practise with.\n"),
    ("Invoices/invoice 001.txt", "Invoice 001\n\nOnly a file to practise with.\n"),
    ("Invoices/invoice 002.txt", "Invoice 002\n\nOnly a file to practise with.\n"),
];
const FOLDER: &str = "Invoices";
/// The preview's keys while practising, for whoever has not chosen any.
const PREVIEW_KEYS: &str = "shift-space";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Type,
    Move,
    Preview,
    Close,
    Typo,
    Enter,
    Done,
}

const STEPS: [Step; 7] = [Step::Type, Step::Move, Step::Preview, Step::Close, Step::Typo, Step::Enter, Step::Done];

/// What the user did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Did {
    /// The list for this text came, with this name at its top.
    Found { query: String, first: Option<String> },
    /// An arrow (or Tab) went to another row.
    Moved,
    PreviewOpened,
    PreviewClosed,
    SearchClosed,
    /// The folder shown in the practice tab changed to this one.
    WentTo(PathBuf),
}

/// How far the user is, apart from the window: what the tests drive.
#[derive(Clone, Debug)]
pub struct Progress {
    root: PathBuf,
    step: usize,
    /// How much of the step is done, for one that takes doing something twice.
    part: u8,
}

impl Progress {
    fn step(&self) -> Step {
        STEPS[self.step]
    }

    fn next(&mut self) {
        self.step = (self.step + 1).min(STEPS.len() - 1);
        self.part = 0;
    }

    /// True: something changed on the card.
    fn did(&mut self, did: &Did) -> bool {
        let done = match (self.step(), did) {
            (Step::Type, Did::Found { query, first: Some(_) }) => query.trim().chars().count() >= 3,
            (Step::Move, Did::Moved) => {
                self.part += 1;
                self.part >= 2
            }
            // (the card says how it closes once it is open)
            (Step::Preview, Did::PreviewOpened) => {
                self.part = 1;
                return true;
            }
            (Step::Preview, Did::PreviewClosed) => self.part == 1,
            // (Esc did both at once, or the search was closed another way)
            (Step::Preview, Did::SearchClosed) if self.part == 1 => {
                self.next();
                true
            }
            (Step::Close, Did::SearchClosed) => true,
            (Step::Typo, Did::Found { query, first: Some(first) }) => first == FILES[0].0 && !first.contains(&query.trim().to_lowercase()),
            (Step::Enter, Did::WentTo(path)) => *path == self.root.join(FOLDER),
            _ => false,
        };
        if done {
            self.next();
        }
        done
    }
}

impl Lesson for Progress {
    const PRACTICE: Practice = Practice { name: "QuickSearch practice", files: &FILES, saved: None };

    fn flag() -> &'static AtomicBool {
        static RUNS: AtomicBool = AtomicBool::new(false);
        &RUNS
    }

    fn begin(root: PathBuf) -> Progress {
        Progress { root, step: 0, part: 0 }
    }

    fn root(&self) -> &Path {
        &self.root
    }
}

/// Whether the tour runs, for the search's own threads.
pub fn runs() -> bool {
    tour::runs::<Progress>()
}

/// Whether `folder` is the practice folder, or one in it, of a tour that runs.
pub fn practising(folder: Option<&Path>, cx: &App) -> bool {
    tour::practising::<Progress>(folder, cx)
}

/// The preview's keys in QuickSearch: the user's own, or those of the tour while it runs.
pub fn preview_keys(cx: &App) -> String {
    let own = cx.global::<Settings>().quick_search_preview_keys.clone();
    if own.is_empty() && runs() { PREVIEW_KEYS.into() } else { own }
}

/// The user did something.
pub fn tell(did: Did, cx: &mut App) {
    tour::tell(move |p: &mut Progress| p.did(&did), cx);
}

fn text(step: Step, part: u8, keys: &str) -> (&'static str, String) {
    match step {
        Step::Type => (t!("Yazarak bulun"), t!("Hiçbir yere tıklamadan klavyede “rep” yazın. Bu klasörde bulunanlar köşede açılır.").into()),
        Step::Move => (t!("Sonuçlarda gezin"), t!("Aşağı ve yukarı oka basın. Aynı dosya arkadaki klasörde de seçilir.").into()),
        Step::Preview if part == 0 => (t!("Açmadan bakın"), t!("{keys} tuşlarına basın: seçili dosyanın önizlemesi açılır.").replace("{keys}", keys)),
        Step::Preview => (t!("Açmadan bakın"), t!("Esc ya da yine {keys} önizlemeyi kapatır. Tuşları basılı tutarsanız önizleme yalnızca o kadar görünür.").replace("{keys}", keys)),
        Step::Close => (t!("Aramayı kapatın"), t!("Esc'ye basın. Dosya klasörde seçili kalır; F2, Ctrl+C ya da Delete ile sürdürebilirsiniz.").into()),
        Step::Typo => (t!("Yanlış yazmak sorun değil"), t!("“projrep” yazın. Adı böyle yazılmasa da project-report.md bulunur.").into()),
        Step::Enter => (t!("Klasöre girin"), t!("Esc'ye basın, sonra “inv” yazıp Enter'a basın: Invoices klasörü açılır.").into()),
        Step::Done => (t!("Hepsi bu"), t!("QuickSearch, bir klasörde yazınca açılsın mı? Ayarlar'da “Klasörde yazınca” ile istediğiniz zaman kapatabilirsiniz. Yazım yanlışları ve önizleme kısayolu için anahtarlar Ayarlar'ın HyperSearch sayfasındadır.").into()),
    }
}

/// QuickSearch turned on for good, as the last card asks, and nothing it does not ask about: not the shortcuts of HyperSearch for whoever
/// had it off, as another program may have those keys.
fn keep(s: &mut Settings) {
    if !s.quick_search {
        s.quick_search = true;
        s.quick_search_keys.clear();
        s.quick_search_win_key = false;
    }
    s.type_to_hypersearch = true;
    s.type_to_search = false;
    s.type_to_filter = false;
    s.filter_arrow_navigation = false;
}

/// The card, in the window the tour runs in while its tab shows the practice folder ([`tour::on_show`]).
pub fn card(workspace: EntityId, folder: Option<&Path>, tabs: &[PathBuf], p: &Palette, cx: &mut App) -> Option<AnyElement> {
    let progress = tour::on_show::<Progress>(workspace, folder, tabs, cx)?.clone();
    if progress.step() == Step::Enter && let Some(f) = folder {
        tell(Did::WentTo(f.to_path_buf()), cx);
    }
    Some(drawn(&progress, &crate::keymap_editor::pretty(&preview_keys(cx)), p))
}

/// [`card`] for a step; `keys`: the preview's.
fn drawn(progress: &Progress, keys: &str, p: &Palette) -> AnyElement {
    let step = progress.step();
    let (title, line) = text(step, progress.part, keys);
    let buttons = if step == Step::Done {
        vec![
            button("tour-close", t!("Hayır, kapat"), false, p, tour::end::<Progress>),
            button("tour-keep", t!("Açık kalsın"), true, p, |window, cx| {
                settings::update(cx, keep);
                tour::end::<Progress>(window, cx);
            }),
        ]
    } else {
        vec![
            button("tour-end", t!("Turu bitir"), false, p, tour::end::<Progress>),
            button("tour-skip", t!("Atla"), false, p, |window, cx| {
                if let Some(progress) = tour::lesson::<Progress>(cx) {
                    progress.next();
                }
                window.refresh();
            }),
        ]
    };
    let sign = if step == Step::Done { L::CircleCheck } else { L::Keyboard };
    tour::card("quick-tour", (progress.step, STEPS.len()), sign, title.to_string(), line, None, buttons, p)
}

#[cfg(test)]
mod tests {
    // (by name: `gpui::*` brings its own `test`)
    use super::{Did, FILES, FOLDER, Lesson as _, Palette, PathBuf, Progress, STEPS, Settings, Step, drawn, keep};

    fn found(query: &str, first: &str) -> Did {
        Did::Found { query: query.into(), first: (!first.is_empty()).then(|| first.to_string()) }
    }

    fn begun() -> Progress {
        Progress { root: PathBuf::from(r"C:\practice"), step: 0, part: 0 }
    }

    #[test]
    fn a_step_is_done_when_it_was_done() {
        let mut p = begun();
        assert!(!p.did(&found("re", "report March.txt")) && !p.did(&found("zzz", "")) && !p.did(&Did::Moved));
        assert!(p.did(&found("rep", "report March.txt")));
        assert_eq!(p.step(), Step::Move);
        assert!(!p.did(&Did::Moved) && p.did(&Did::Moved));
        assert!(!p.did(&Did::PreviewClosed), "none was open");
        assert!(p.did(&Did::PreviewOpened));
        assert_eq!((p.step(), p.part), (Step::Preview, 1));
        assert!(p.did(&Did::PreviewClosed));
        assert!(!p.did(&found("rep", "report March.txt")));
        assert!(p.did(&Did::SearchClosed));
        assert!(!p.did(&found("proj", FILES[0].0)), "typed as it is written");
        assert!(p.did(&found("projrep", FILES[0].0)));
        assert!(!p.did(&Did::WentTo(p.root.clone())));
        assert!(p.did(&Did::WentTo(p.root.join(FOLDER))));
        assert_eq!(p.step(), Step::Done);
        assert!(!p.did(&Did::SearchClosed));
    }

    #[test]
    fn a_search_that_closes_with_its_preview_does_not_hold_the_tour_up() {
        let mut p = Progress { step: 2, ..begun() };
        p.did(&Did::PreviewOpened);
        assert!(p.did(&Did::SearchClosed));
        assert_eq!(p.step(), Step::Typo, "both steps are behind");
    }

    #[test]
    fn the_folder_goes_with_its_files_and_stays_with_the_users() {
        let root = std::env::temp_dir().join(format!("rf-tour-{}", std::process::id()));
        Progress::PRACTICE.make(&root).unwrap();
        assert!(FILES.iter().all(|(n, _)| root.join(n).is_file()));
        Progress::PRACTICE.remove(&root);
        assert!(!root.exists());
        Progress::PRACTICE.make(&root).unwrap();
        std::fs::write(root.join("mine.txt"), "x").unwrap();
        // one of ours that the user wrote in is theirs, and the next tour does not write over it
        std::fs::write(root.join("shopping list.txt"), "my own").unwrap();
        Progress::PRACTICE.remove(&root);
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 2);
        Progress::PRACTICE.make(&root).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("shopping list.txt")).unwrap(), "my own");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_file_of_the_typing_step_is_near_what_it_says() {
        let near = rf_core::loose::Loose::new("projrep").unwrap();
        assert!(near.rank(FILES[0].0).is_some());
        assert_eq!(FILES.iter().filter(|(n, _)| near.rank(n).is_some()).count(), 1);
    }

    /// The last card gave one button two hovers, which ends a debug build of the program.
    #[test]
    fn every_card_can_be_drawn() {
        for step in 0..STEPS.len() {
            for part in 0..2 {
                drawn(&Progress { step, part, ..begun() }, "Shift+Space", &Palette::dark());
            }
        }
    }

    #[test]
    fn it_is_off_until_it_is_kept() {
        let mut s = Settings { quick_search: true, quick_search_keys: "alt-space".into(), ..Default::default() };
        assert!(!s.type_to_hypersearch);
        keep(&mut s);
        assert!(s.type_to_hypersearch && s.quick_search_keys == "alt-space" && !s.quick_search_typos && s.quick_search_preview_keys.is_empty());
        let mut off = Settings { quick_search: false, ..s };
        keep(&mut off);
        assert!(off.quick_search && off.quick_search_keys.is_empty(), "no shortcut is taken that was not asked about");
    }
}
