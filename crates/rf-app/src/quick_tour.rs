//! QuickSearch, tried out: a practice folder with a few files, and a card in that window that says what to do next. A step is done
//! when the user has done it, not when a button says so. Started from Settings only; nothing offers it by itself.
//!
//! WHY a folder of its own: the steps name the files they look for ("type rep"), and nothing of the user's can be opened, moved or
//! deleted by trying. In that folder typing opens QuickSearch, forgives typos and has a preview shortcut whatever Settings say
//! ([`practising`]), so it can be tried before it is turned on. The last card asks whether it stays on; no setting changes before.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::*;
use rf_ui::{Icon, IconName as L, h_flex, tokens::icon, v_flex};

use crate::settings::{self, Settings};
use crate::theme::{self, Palette};
use crate::workspace::Workspace;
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
/// The practice folder, beside the settings. (One name in every language: a tour that was cut short is cleaned up at the next start,
/// which may be in another one.)
const ROOT: &str = "QuickSearch practice";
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
struct Progress {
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

struct Tour {
    workspace: WeakEntity<Workspace>,
    window: AnyWindowHandle,
    /// Its tab was there: from then on a window without it has left the tour.
    seen: bool,
    progress: Progress,
}

#[derive(Default)]
struct Running(Option<Tour>);
impl Global for Running {}

/// Whether a tour runs, for the search's own threads.
static RUNS: AtomicBool = AtomicBool::new(false);

pub fn runs() -> bool {
    RUNS.load(Ordering::Relaxed)
}

/// Whether `folder` is the practice folder, or one in it, of a tour that runs.
pub fn practising(folder: Option<&Path>, cx: &App) -> bool {
    runs() && folder.is_some_and(|f| cx.try_global::<Running>().and_then(|r| r.0.as_ref()).is_some_and(|t| f.starts_with(&t.progress.root)))
}

/// The preview's keys in QuickSearch: the user's own, or those of the tour while it runs.
pub fn preview_keys(cx: &App) -> String {
    let own = cx.global::<Settings>().quick_search_preview_keys.clone();
    if own.is_empty() && runs() { PREVIEW_KEYS.into() } else { own }
}

fn root() -> Option<PathBuf> {
    Some(settings::app_dir()?.join(ROOT))
}

/// (a file of the user's that has one of the names is left as it is)
fn make(root: &Path) -> std::io::Result<()> {
    use std::io::Write as _;
    for (name, text) in FILES {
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

/// Takes away what [`make`] made and nothing else: a file the user put there or wrote in stays, and its folder with it.
fn remove(root: &Path) {
    for (name, text) in FILES {
        let path = root.join(name);
        // (the length first: a large file of that name is not read)
        let same = std::fs::metadata(&path).is_ok_and(|m| m.len() == text.len() as u64) && std::fs::read(&path).is_ok_and(|b| b == text.as_bytes());
        if same {
            let _ = std::fs::remove_file(path);
        }
    }
    let _ = std::fs::remove_dir(root.join(FOLDER));
    let _ = std::fs::remove_dir(root);
}

/// The practice folder of a tour that was running when rustyfiles was closed goes (called once, by the main process).
pub fn init(cx: &mut App) {
    if let Some(root) = root() {
        cx.background_spawn(async move { remove(&root) }).detach();
    }
}

/// A window was closed: a tour in it has ended.
pub fn window_closed(id: WindowId, cx: &mut App) {
    if runs() && cx.default_global::<Running>().0.as_ref().is_some_and(|t| t.window.window_id() == id) {
        stop(cx);
    }
}

/// Opens the practice folder in a tab of `workspace` and begins. One that runs already is brought forward instead.
pub fn start(workspace: WeakEntity<Workspace>, window: AnyWindowHandle, cx: &mut App) {
    if let Some((window, ws, root)) = cx.default_global::<Running>().0.as_ref().map(|t| (t.window, t.workspace.clone(), t.progress.root.clone())) {
        let shown = window.update(cx, |_, window, cx| {
            window.activate_window();
            ws.update(cx, |ws, cx| ws.front_tab_in(&root, window, cx)).is_ok()
        });
        if shown.unwrap_or(false) {
            return;
        }
    }
    // (the files of the tour before go first, or they would take the new ones along)
    let gone = take(cx).map(|(_, gone)| gone);
    let Some(root) = root() else { return };
    let made = root.clone();
    let files = cx.background_spawn(async move {
        if let Some(gone) = gone {
            gone.await;
        }
        make(&made)
    });
    cx.spawn(async move |cx| {
        if let Err(e) = files.await {
            log::warn!("the practice folder could not be made: {e}");
            let _ = window.update(cx, |_, window, cx| crate::prompt::notice(t!("Alıştırma klasörü oluşturulamadı"), e.to_string(), window, cx));
            return;
        }
        let _ = window.update(cx, |_, window, cx| {
            let Some(ws) = workspace.upgrade() else { return };
            RUNS.store(true, Ordering::Relaxed);
            cx.set_global(Running(Some(Tour { workspace, window: window.window_handle(), seen: false, progress: Progress { root: root.clone(), step: 0, part: 0 } })));
            ws.update(cx, |ws, cx| ws.open_tab(rf_core::Location::Path(root), window, cx));
        });
    })
    .detach();
}

/// Ends the tour: its tab closes and its files go.
fn end(window: &mut Window, cx: &mut App) {
    let Some(tour) = stop(cx) else { return };
    let _ = tour.workspace.update(cx, |ws, cx| {
        ws.close_tabs_in(&tour.progress.root, window, cx);
        cx.notify();
    });
}

/// The end without a window: its files go.
fn stop(cx: &mut App) -> Option<Tour> {
    let (tour, gone) = take(cx)?;
    gone.detach();
    Some(tour)
}

/// The tour that ran, and the work of taking its files away.
fn take(cx: &mut App) -> Option<(Tour, Task<()>)> {
    RUNS.store(false, Ordering::Relaxed);
    let tour = cx.default_global::<Running>().0.take()?;
    let root = tour.progress.root.clone();
    let gone = cx.background_spawn(async move { remove(&root) });
    Some((tour, gone))
}

/// The user did something. Later, not now: it is told from inside the updates of the windows the card is drawn in.
pub fn tell(did: Did, cx: &mut App) {
    if !runs() {
        return;
    }
    cx.defer(move |cx| {
        let Some(tour) = cx.default_global::<Running>().0.as_mut() else { return };
        let (changed, workspace) = (tour.progress.did(&did), tour.workspace.clone());
        if workspace.update(cx, |_, cx| if changed { cx.notify() }).is_err() {
            // (its window was closed)
            stop(cx);
        }
    });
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

/// What the card of `step` ends with.
fn buttons(step: Step, p: &Palette) -> Div {
    // (each with a hover of its own: an element takes one, a second is a panic in a debug build)
    let link = |id: &'static str, label: &'static str, run: fn(&mut Window, &mut App)| {
        let look = div().id(id).px_3().py_1p5().rounded(theme::RADIUS_SM).text_sm().text_color(p.text_secondary).cursor_pointer();
        look.child(label).on_click(move |_, window, cx| run(window, cx))
    };
    let row = h_flex().gap_1().justify_end();
    if step == Step::Done {
        let keep_it = link("tour-keep", t!("Açık kalsın"), |window, cx| {
            settings::update(cx, keep);
            end(window, cx);
        });
        row.child(link("tour-close", t!("Hayır, kapat"), end).hover(|d| d.bg(p.hover)))
            .child(keep_it.bg(p.accent).text_color(p.accent_text).hover(|d| d.opacity(0.9)))
    } else {
        let skip = link("tour-skip", t!("Atla"), |window, cx| {
            if let Some(t) = cx.default_global::<Running>().0.as_mut() {
                t.progress.next();
            }
            window.refresh();
        });
        row.child(link("tour-end", t!("Turu bitir"), end).hover(|d| d.bg(p.hover))).child(skip.hover(|d| d.bg(p.hover)))
    }
}

/// The card, in the window the tour runs in while its tab shows the practice folder. `folder`: what the front tab shows, `tabs`: what
/// all of them do. A window whose tabs have all left the folder has ended the tour.
pub fn card(workspace: EntityId, folder: Option<&Path>, tabs: &[PathBuf], p: &Palette, cx: &mut App) -> Option<AnyElement> {
    let tour = cx.default_global::<Running>().0.as_mut().filter(|t| t.workspace.entity_id() == workspace)?;
    let there = tabs.iter().any(|f| f.starts_with(&tour.progress.root));
    if tour.seen && !there {
        cx.defer(|cx| {
            stop(cx);
        });
        return None;
    }
    tour.seen |= there;
    if !folder.is_some_and(|f| f.starts_with(&tour.progress.root)) {
        return None;
    }
    let (at, part, step) = (tour.progress.step, tour.progress.part, tour.progress.step());
    if step == Step::Enter && let Some(f) = folder {
        tell(Did::WentTo(f.to_path_buf()), cx);
    }
    let (title, line) = text(step, part, &crate::keymap_editor::pretty(&preview_keys(cx)));
    let dots = STEPS.iter().enumerate().map(|(i, _)| div().h(px(4.)).flex_1().rounded_full().bg(if i <= at { p.accent } else { p.border }));
    Some(
        v_flex()
            .id("quick-tour")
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
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(Icon::new(if step == Step::Done { L::CircleCheck } else { L::Keyboard }).size(icon::MD).text_color(p.accent))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title)),
            )
            .child(div().text_sm().whitespace_normal().text_color(p.text_secondary).child(line))
            .child(buttons(step, p))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    // (by name: `gpui::*` brings its own `test`)
    use super::{Did, FILES, FOLDER, Palette, PathBuf, Progress, STEPS, Settings, Step, buttons, keep, make, remove};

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
        make(&root).unwrap();
        assert!(FILES.iter().all(|(n, _)| root.join(n).is_file()));
        remove(&root);
        assert!(!root.exists());
        make(&root).unwrap();
        std::fs::write(root.join("mine.txt"), "x").unwrap();
        // one of ours that the user wrote in is theirs, and the next tour does not write over it
        std::fs::write(root.join("shopping list.txt"), "my own").unwrap();
        remove(&root);
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 2);
        make(&root).unwrap();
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
    fn every_card_has_its_buttons() {
        for step in STEPS {
            buttons(step, &Palette::dark());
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
