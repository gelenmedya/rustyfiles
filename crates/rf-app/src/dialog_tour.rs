//! Ctrl+G in Windows' own Open / Save windows, tried out (`dialog_jump`): a practice folder in a tab, a Save window of Windows beside it
//! (`rf_win::practice_save`), and a card that says what to do next (`tour`). Started from Settings only; nothing offers it by itself.
//!
//! The Save window goes with the keys, along and by itself as the steps need it, whatever Settings say, and only that window does: another
//! program's keeps its keys (`dialog_jump::goes`, `rf_win::dialog_jump::set`). The last card asks what stays on; no setting changes before.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui::*;
use rf_ui::{IconName as L, v_flex};
use rf_win::practice_save::{self, Said};

use crate::dialog_jump::How;
use crate::settings::{self, Settings};
use crate::t;
use crate::theme::Palette;
use crate::tour::{self, Lesson, Practice, button};

/// The files of the practice folder: name under it, and what stands in it.
const FILES: [(&str, &str); 5] = [
    ("meeting notes.txt", "Notes\n\nOnly a file to practise with.\n"),
    ("shopping list.txt", "Bread, milk, tea\n\nOnly a file to practise with.\n"),
    ("Invoices/invoice 001.txt", "Invoice 001\n\nOnly a file to practise with.\n"),
    ("Invoices/invoice 002.txt", "Invoice 002\n\nOnly a file to practise with.\n"),
    ("Another folder/old letter.txt", "Letter\n\nOnly a file to practise with.\n"),
];
/// The folder to go to.
const FOLDER: &str = "Invoices";
/// Where the Save window opens, as a program does that saved there last.
const START: &str = "Another folder";
const NAME: &str = "my note.txt";
const NOTE: &str = "Only a note to practise with. It was saved with a Save window that went to this folder.\n";
/// The size of the Save window, before the screen's scale.
const SIZE: (f32, f32) = (700., 480.);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd)]
enum Step {
    Open,
    Keys,
    Follow,
    Save,
    Itself,
    Done,
}

const STEPS: [Step; 6] = [Step::Open, Step::Keys, Step::Follow, Step::Save, Step::Itself, Step::Done];

/// What happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Did {
    /// The Save window tells this; which one, counted from the first ([`Progress::nth`]).
    Window(u64, Said),
    /// The Save window was to go to the folder open here: whether it is there.
    Went(How, bool),
    /// Another program holds the keys.
    KeysTaken,
}

/// What the card says instead of its step's own text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hint {
    Stayed,
    KeysTaken,
    Outside,
    There,
    Failed,
}

/// Whether the Save window is on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    No,
    /// Its process is on its way.
    Soon,
    Yes,
}

/// How far the user is.
pub struct Progress {
    root: PathBuf,
    step: usize,
    /// The folder shown in the practice tab, and the one that was when the step began.
    here: PathBuf,
    from: PathBuf,
    shown: Shown,
    hint: Option<Hint>,
    /// What stays on: the keys, by itself, along.
    ticked: [bool; 3],
    /// Counts the Save windows: one that closes late says nothing about the next.
    nth: u64,
    window: Option<practice_save::Window>,
}

impl Progress {
    fn step(&self) -> Step {
        STEPS[self.step]
    }

    fn next(&mut self) {
        self.step = (self.step + 1).min(STEPS.len() - 1);
        self.hint = None;
        self.from = self.here.clone();
    }

    fn skip(&mut self) {
        self.next();
        if self.step() == Step::Itself {
            // (this step opens it anew)
            self.window = None;
            self.shown = Shown::No;
        }
    }

    /// True: something changed on the card.
    fn did(&mut self, did: Did) -> bool {
        let done = match (self.step(), did) {
            (_, Did::Window(nth, _)) if nth != self.nth => return false,
            (step, Did::Window(_, said)) => match said {
                Said::Open => {
                    self.shown = Shown::Yes;
                    step == Step::Open
                }
                Said::Closed => {
                    (self.shown, self.hint) = (Shown::No, None);
                    false
                }
                Said::Saved => step == Step::Save,
                Said::Outside | Said::There | Said::Failed => {
                    self.hint = Some(match said {
                        Said::Outside => Hint::Outside,
                        Said::There => Hint::There,
                        _ => Hint::Failed,
                    });
                    false
                }
            },
            (Step::Keys, Did::KeysTaken) => {
                self.hint = Some(Hint::KeysTaken);
                false
            }
            (Step::Keys, Did::Went(How::Keys, true)) | (Step::Follow, Did::Went(How::Along, true)) | (Step::Itself, Did::Went(How::Itself, true)) => true,
            // (they were quicker with the keys than the window)
            (Step::Follow, Did::Went(How::Keys, true)) => self.here != self.from,
            (Step::Keys, Did::Went(How::Keys, false)) | (Step::Follow, Did::Went(How::Along, false)) | (Step::Itself, Did::Went(How::Itself, false)) => {
                self.hint = Some(Hint::Stayed);
                false
            }
            _ => return false,
        };
        if done {
            self.next();
        }
        true
    }

    /// Ticks a line of the last card, or takes the tick away. The other two need the keys' switch: they are ticked with it, and not without.
    fn tick(&mut self, line: usize) {
        self.ticked[line] = !self.ticked[line];
        match (line, self.ticked[line]) {
            (0, false) => self.ticked = [false; 3],
            (_, true) => self.ticked[0] = true,
            _ => {}
        }
    }

    /// Whether the Save window may go this way in this step.
    fn goes(&self, how: How) -> bool {
        match how {
            How::Keys => true,
            How::Itself => self.step() == Step::Itself,
            How::Along => (Step::Follow..=Step::Save).contains(&self.step()),
        }
    }
}

impl Lesson for Progress {
    const PRACTICE: Practice = Practice { name: "Save window practice", files: &FILES, saved: Some(NOTE) };

    fn flag() -> &'static AtomicBool {
        static RUNS: AtomicBool = AtomicBool::new(false);
        &RUNS
    }

    fn begin(root: PathBuf) -> Progress {
        Progress { here: root.clone(), from: root.clone(), root, step: 0, shown: Shown::No, hint: None, ticked: [true, false, false], nth: 0, window: None }
    }

    fn root(&self) -> &Path {
        &self.root
    }

    fn turned(cx: &mut App) {
        let s = cx.global::<Settings>();
        let on = [true, s.dialog_windows_jump && s.dialog_windows_jump_at_start, s.dialog_windows_jump && s.dialog_windows_follow];
        // (the keys are held for the Save window while the tour runs)
        crate::dialog_jump::sync(s);
        if let Some(progress) = tour::lesson::<Progress>(cx) {
            progress.ticked = on;
        }
    }

    fn finish(&mut self) -> Option<Box<dyn FnOnce() + Send>> {
        let window = self.window.take()?;
        Some(Box::new(move || window.close(Duration::from_secs(3))))
    }
}

pub fn runs() -> bool {
    tour::runs::<Progress>()
}

/// Whether the Save window of the tour may go this way now.
pub fn goes(how: How, cx: &mut App) -> bool {
    tour::lesson::<Progress>(cx).is_some_and(|p| p.goes(how))
}

static TELL: OnceLock<UnboundedSender<Did>> = OnceLock::new();

/// Tells the tour what happened, from any thread.
pub fn tell(did: Did) {
    if let Some(tell) = TELL.get() {
        let _ = tell.unbounded_send(did);
    }
}

/// Begins to listen to [`tell`] (once).
fn listen(cx: &mut App) {
    use futures::StreamExt as _;
    let (tx, mut rx) = unbounded();
    if TELL.set(tx).is_err() {
        return;
    }
    cx.spawn(async move |cx| {
        while let Some(did) = rx.next().await {
            cx.update(|cx| tour::tell(move |p: &mut Progress| p.did(did), cx));
        }
    })
    .detach();
}

/// Opens the Save window beside the card.
fn open(window: &mut Window, cx: &mut App) {
    listen(cx);
    let scale = window.scale_factor();
    let px = |n: f32| (n * scale).round() as i32;
    // (the card: 24 from the left and 400 wide, and a gap)
    let place = practice_save::beside(crate::look::window::hwnd_of(window), px(448.), (px(SIZE.0), px(SIZE.1)), px(12.));
    let (Some(place), Some(progress)) = (place, tour::lesson::<Progress>(cx)) else { return };
    if progress.shown != Shown::No {
        return;
    }
    progress.nth += 1;
    (progress.shown, progress.hint) = (Shown::Soon, None);
    let nth = progress.nth;
    progress.window = Some(practice_save::Window::open(place, t!("Farklı kaydet (alıştırma)"), move |said| tell(Did::Window(nth, said))));
    window.refresh();
}

/// `--practice-save`: the process that shows the Save window. It finds the practice folder itself.
pub fn window_main(args: &[std::ffi::OsString]) -> i32 {
    let Some(root) = Progress::PRACTICE.root() else { return 1 };
    practice_save::helper_main(args, practice_save::Practice { root: &root, start: START, name: NAME, text: NOTE })
}

/// The title and the text of the card.
fn text(p: &Progress, keys: &str) -> (String, String) {
    let step = p.step();
    let title = match step {
        Step::Open => t!("Bir Kaydet penceresi açın"),
        Step::Keys => t!("{keys} tuşlarına basın"),
        Step::Follow => t!("Başka bir klasöre gidin"),
        Step::Save => t!("Dosyayı kaydedin"),
        Step::Itself => t!("Kendiliğinden de gidebilir"),
        Step::Done => t!("Hepsi bu"),
    };
    let line = match (step, p.hint) {
        (Step::Done, _) => t!("Başka programların Aç ve Kaydet pencerelerinde ne açık kalsın?"),
        (_, Some(Hint::Outside)) => t!("Orası alıştırma klasörünün dışında, bu yüzden hiçbir şey kaydedilmedi. {keys} pencereyi geri getirir."),
        (_, Some(Hint::There)) => t!("Bu adda bir dosya zaten var ve olduğu gibi kalır. Başka bir ad yazın."),
        (_, Some(Hint::Failed)) => t!("Dosya kaydedilemedi. Başka bir ad deneyin ya da bu adımı atlayın."),
        (_, Some(Hint::KeysTaken)) => t!("{keys} tuşlarını başka bir program kullanıyor. Bu adımı atlayın ya da Ayarlar'da başka tuşlar seçin."),
        // (one that never went anywhere stays again: Windows did not finish its address bar)
        (Step::Keys | Step::Itself, Some(Hint::Stayed)) => t!("Bu kez olduğu yerde kaldı. Kapatıp yeniden açın."),
        (_, Some(Hint::Stayed)) => t!("Bu kez olduğu yerde kaldı. Yeniden deneyin."),
        (Step::Keys | Step::Follow | Step::Save, _) if p.shown == Shown::No => t!("Kaydet penceresi kapalı. Sürdürmek için yeniden açın."),
        (Step::Open, _) => t!("Dosya › Farklı kaydet'ten sonra her program bir tane gösterir. Bu, alıştırma içindir ve başka bir klasörde açılır."),
        (Step::Keys, _) => t!("Kaydet penceresi başka bir klasörü gösteriyor. Orada {keys} tuşlarına basın: burada açık olan klasöre gider."),
        (Step::Follow, _) if p.from == p.root.join(FOLDER) => t!("Bir klasör yukarı çıkın. Kaydet penceresi de gelir, dosya adı kalır."),
        (Step::Follow, _) => t!("Burada Invoices klasörünü açın. Kaydet penceresi de gelir, dosya adı kalır."),
        (Step::Save, _) => t!("Kaydet penceresinde Kaydet'e basın. Dosya burada, gördüğünüz klasörde belirir."),
        (Step::Itself, _) => t!("Kaydet penceresini bir kez daha açın ve hiçbir şeye dokunmayın: bir saniye içinde klasörünüze geçer."),
    };
    (title.replace("{keys}", keys), line.replace("{keys}", keys))
}

/// What the last card asks about.
fn choices(ticked: [bool; 3], keys: &str, p: &Palette) -> AnyElement {
    let lines = [
        ("dialog-tour-keys", t!("{keys} açık klasöre gider").replace("{keys}", keys)),
        ("dialog-tour-itself", t!("Pencere açılınca kendiliğinden oraya gider").to_string()),
        ("dialog-tour-along", t!("rustyfiles'ta gittiğim klasörü izler").to_string()),
    ];
    let lines = lines.into_iter().enumerate().map(|(i, (id, label))| {
        crate::bulk_rename::checkbox(id, label, ticked[i], p).on_click(move |_, window, cx| {
            if let Some(progress) = tour::lesson::<Progress>(cx) {
                progress.tick(i);
            }
            window.refresh();
        })
    });
    v_flex().gap_2().children(lines).child(div().text_sm().text_color(p.text_secondary).child(t!("Bunu Ayarlar'da istediğiniz zaman değiştirebilirsiniz."))).into_any_element()
}

/// Turns on what is ticked, and off what is not.
fn keep(s: &mut Settings, ticked: [bool; 3]) {
    [s.dialog_windows_jump, s.dialog_windows_jump_at_start, s.dialog_windows_follow] = ticked;
}

/// The card, in the window the tour runs in while its tab shows the practice folder ([`tour::on_show`]).
pub fn card(workspace: EntityId, folder: Option<&Path>, tabs: &[PathBuf], p: &Palette, cx: &mut App) -> Option<AnyElement> {
    let keys = crate::keymap_editor::pretty(&crate::dialog_jump::keys(cx.global::<Settings>()));
    let progress = tour::on_show::<Progress>(workspace, folder, tabs, cx)?;
    if let Some(folder) = folder {
        progress.here = folder.to_path_buf();
    }
    Some(drawn(progress, &keys, p))
}

/// [`card`] for where the user is.
fn drawn(progress: &Progress, keys: &str, p: &Palette) -> AnyElement {
    let step = progress.step();
    let (title, line) = text(progress, keys);
    let end = |id: &'static str, label: &'static str| button(id, label, false, p, tour::end::<Progress>);
    let (sign, more, buttons) = if step == Step::Done {
        let kept = button("dialog-tour-keep", t!("İşaretliler açık kalsın"), true, p, |window, cx| {
            if let Some(ticked) = tour::lesson::<Progress>(cx).map(|p| p.ticked) {
                settings::update(cx, |s| keep(s, ticked));
            }
            tour::end::<Progress>(window, cx);
        });
        (L::CircleCheck, Some(choices(progress.ticked, keys, p)), vec![end("dialog-tour-close", t!("Hayır, kapat")), kept])
    } else {
        let skip = button("dialog-tour-skip", t!("Atla"), false, p, |window, cx| {
            if let Some(progress) = tour::lesson::<Progress>(cx) {
                progress.skip();
            }
            window.refresh();
        });
        let mut buttons = vec![end("dialog-tour-end", t!("Turu bitir")), skip];
        if progress.shown == Shown::No {
            buttons.push(button("dialog-tour-open", t!("Kaydet penceresini aç"), true, p, open));
        }
        (L::Keyboard, None, buttons)
    };
    tour::card("dialog-tour", (progress.step, STEPS.len()), sign, title, line, more, buttons, p)
}

#[cfg(test)]
mod tests {
    // (by name: `gpui::*` brings its own `test`)
    use super::{Did, FILES, FOLDER, Hint, How, Lesson as _, NOTE, Palette, PathBuf, Progress, STEPS, Said, Settings, Shown, Step, drawn, keep, text};

    fn begun() -> Progress {
        Progress { nth: 1, ..Progress::begin(PathBuf::from(r"C:\practice")) }
    }

    fn window(p: &mut Progress, said: Said) -> bool {
        let nth = p.nth;
        p.did(Did::Window(nth, said))
    }

    #[test]
    fn a_step_is_done_when_it_was_done() {
        let mut p = begun();
        assert!(!p.did(Did::Went(How::Keys, true)), "no window is open");
        assert!(window(&mut p, Said::Open));
        assert_eq!(p.step(), Step::Keys);
        assert!(!p.did(Did::Went(How::Along, true)));
        assert!(p.did(Did::Went(How::Keys, false)));
        assert_eq!((p.step(), p.hint), (Step::Keys, Some(Hint::Stayed)));
        assert!(p.did(Did::Went(How::Keys, true)));
        assert_eq!((p.step(), p.hint), (Step::Follow, None));
        assert!(p.did(Did::Went(How::Along, true)));
        assert!(window(&mut p, Said::Outside));
        assert_eq!((p.step(), p.hint), (Step::Save, Some(Hint::Outside)));
        assert!(window(&mut p, Said::Saved) && window(&mut p, Said::Closed));
        assert_eq!((p.step(), p.shown), (Step::Itself, Shown::No));
        p.nth = 2;
        assert!(window(&mut p, Said::Open));
        assert_eq!(p.step(), Step::Itself, "it has not gone yet");
        assert!(p.did(Did::Went(How::Itself, true)));
        assert_eq!(p.step(), Step::Done);
    }

    #[test]
    fn a_window_that_closes_late_says_nothing_about_the_next() {
        let mut p = begun();
        window(&mut p, Said::Open);
        p.nth = 2;
        assert!(!p.did(Did::Window(1, Said::Closed)));
        assert_eq!(p.shown, Shown::Yes);
        assert!(p.did(Did::Window(2, Said::Closed)));
        assert_eq!((p.shown, p.step()), (Shown::No, Step::Keys), "closed without a file: opened again in the same step");
        // (told twice: by the window, and up to 14 seconds later by the end of its process, when the next one may be on its way or open)
        for shown in [Shown::Soon, Shown::Yes] {
            (p.nth, p.shown, p.hint) = (3, shown, Some(Hint::Stayed));
            assert!(!p.did(Did::Window(2, Said::Closed)));
            assert_eq!((p.shown, p.hint, p.step()), (shown, Some(Hint::Stayed), Step::Keys));
        }
    }

    #[test]
    fn the_window_goes_only_the_way_its_step_shows() {
        let mut p = begun();
        let ways = |p: &Progress| [How::Keys, How::Itself, How::Along].map(|h| p.goes(h));
        assert_eq!(ways(&p), [true, false, false]);
        for (step, itself, along) in [(Step::Keys, false, false), (Step::Follow, false, true), (Step::Save, false, true), (Step::Itself, true, false), (Step::Done, false, false)] {
            p.next();
            assert_eq!((p.step(), ways(&p)), (step, [true, itself, along]));
        }
    }

    #[test]
    fn whoever_is_in_the_folder_already_is_sent_up() {
        let mut p = begun();
        p.shown = Shown::Yes;
        p.next();
        p.here = p.root.join(FOLDER);
        assert!(!text(&p, "Ctrl+G").1.contains("{keys}"));
        p.next();
        assert_eq!(p.step(), Step::Follow);
        let up = text(&p, "Ctrl+G");
        p.here = p.root.clone();
        assert_eq!(text(&p, "Ctrl+G"), up, "it does not change as the user goes");
        p.from = p.root.clone();
        assert_ne!(text(&p, "Ctrl+G"), up);
    }

    #[test]
    fn every_card_can_be_drawn() {
        let hints = [None, Some(Hint::Stayed), Some(Hint::KeysTaken), Some(Hint::Outside), Some(Hint::There), Some(Hint::Failed)];
        for step in 0..STEPS.len() {
            for shown in [Shown::No, Shown::Soon, Shown::Yes] {
                for hint in hints {
                    for ticked in [[false; 3], [true; 3]] {
                        drawn(&Progress { step, shown, hint, ticked, ..begun() }, "Ctrl+G", &Palette::dark());
                    }
                }
            }
        }
    }

    #[test]
    fn the_two_others_are_ticked_with_the_keys_and_not_without() {
        let mut p = begun();
        assert_eq!(p.ticked, [true, false, false]);
        p.tick(0);
        assert_eq!(p.ticked, [false; 3]);
        p.tick(2);
        assert_eq!(p.ticked, [true, false, true]);
        p.tick(1);
        p.tick(2);
        assert_eq!(p.ticked, [true, true, false]);
        let mut s = Settings::default();
        keep(&mut s, p.ticked);
        assert!(s.dialog_windows_jump && s.dialog_windows_jump_at_start && !s.dialog_windows_follow);
        p.tick(0);
        assert_eq!(p.ticked, [false; 3]);
    }

    #[test]
    fn the_saved_note_goes_with_the_folder_under_any_name() {
        let root = std::env::temp_dir().join(format!("rf-dialog-tour-{}", std::process::id()));
        Progress::PRACTICE.make(&root).unwrap();
        assert!(FILES.iter().all(|(n, _)| root.join(n).is_file()));
        std::fs::write(root.join(FOLDER).join("a name of my own.txt"), NOTE).unwrap();
        std::fs::write(root.join("my note.txt"), NOTE).unwrap();
        Progress::PRACTICE.remove(&root);
        assert!(!root.exists());
        Progress::PRACTICE.make(&root).unwrap();
        std::fs::write(root.join(FOLDER).join("my note.txt"), format!("{NOTE}and mine")).unwrap();
        Progress::PRACTICE.remove(&root);
        assert_eq!(std::fs::read_dir(root.join(FOLDER)).unwrap().count(), 1, "one the user wrote in is theirs");
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
