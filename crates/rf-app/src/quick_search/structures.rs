//! "fs template" in HyperSearch: a ready set of subfolders and files in the open folder, or with "fs template name" in a new one
//! ("Folder structure").
//!
//! A template is an ordinary folder in `<settings folder>\folder-structures`, and whatever is in it is what the new folder gets. WHY no
//! format and no editor of our own: every file manager, this one included, already makes, renames and copies folders.

use std::path::{Path, PathBuf};

use gpui::*;
use rf_ui::{FluentBuilder as _, h_flex, v_flex};
use rf_win::fileops::{self, Transfer};
use rf_win::wide::exact;

use super::{Item, L, Target};
use super::commands::{Does, does};
use crate::folder_view::FolderView;
use crate::settings::Settings;
use crate::t;
use crate::theme::Palette;
use crate::undo::UndoOp;

/// How much of a template its tree shows: this many items, and folders in folders this deep. The rest is a number.
const LINES: usize = 12;
const DEPTH: usize = 3;
const LINE_H: f32 = 20.;
/// A larger template is not read to its end while you type: it only says that it has more than this.
const MOST: usize = 2000;

/// What a template will make, as its small tree shows it. Read with the rows, so that drawing it asks nothing of the disk.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Shape {
    /// What will be made...
    folders: usize,
    files: usize,
    /// ... and what of the template is in its place already.
    there: usize,
    /// It has more than [`MOST`] items: these are only the first.
    cut: bool,
    /// The folder it goes into, and whether that one is new.
    into: String,
    new: bool,
    lines: Vec<Line>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Line {
    name: String,
    folder: bool,
    there: bool,
    /// For each level from the new folder down to this item: whether something follows on that level.
    more: Vec<bool>,
}

impl Shape {
    fn left(&self) -> usize {
        (self.folders + self.files + self.there).saturating_sub(self.lines.len())
    }

    /// The height of [`tree`].
    pub fn height(&self) -> f32 {
        LINE_H * (1 + self.lines.len() + usize::from(self.left() > 0)) as f32
    }
}

/// The items of `template`. Those nearest to the top are shown first: of a large template its main folders are seen, not all that is in
/// the first one. `folder` is the open one, `name` a new one in it.
fn shape(template: &Path, folder: &Path, name: Option<&str>) -> Shape {
    struct Node {
        name: String,
        folder: bool,
        there: bool,
        depth: usize,
        inside: Vec<usize>,
    }
    let mut nodes = vec![Node { name: String::new(), folder: true, there: name.is_none(), depth: 0, inside: Vec::new() }];
    let mut paths = vec![(template.to_path_buf(), folder.to_path_buf())];
    let into = name.map_or_else(|| rf_core::history::display_name(folder), str::to_string);
    let (mut at, mut out) = (0, Shape { into, new: name.is_some(), ..Default::default() });
    // (level by level, so the first `LINES` are the nearest ones)
    while at < nodes.len() {
        out.cut = nodes.len() > MOST;
        if out.cut {
            break;
        }
        if nodes[at].folder {
            let (folders, files) = listed(&paths[at].0).unwrap_or_default();
            // (of a folder that is not there, nothing in it is either; where a file has its name, nothing will be made)
            let (inside, blocked) = (nodes[at].there, nodes[at].there && !exact(&paths[at].1).is_dir());
            for (name, folder) in folders.into_iter().map(|n| (n, true)).chain(files.into_iter().map(|n| (n, false))) {
                let (path, depth, ix) = ((paths[at].0.join(&name), paths[at].1.join(&name)), nodes[at].depth + 1, nodes.len());
                let there = blocked || inside && there(&path.1);
                *(if there { &mut out.there } else if folder { &mut out.folders } else { &mut out.files }) += 1;
                if ix <= LINES && depth <= DEPTH {
                    nodes[at].inside.push(ix);
                }
                nodes.push(Node { name, folder, there, depth, inside: Vec::new() });
                paths.push(path);
            }
        }
        at += 1;
    }
    fn walk(nodes: &[Node], at: usize, above: &[bool], lines: &mut Vec<Line>) {
        for (i, &ix) in nodes[at].inside.iter().enumerate() {
            let more: Vec<bool> = above.iter().copied().chain([i + 1 < nodes[at].inside.len()]).collect();
            lines.push(Line { name: nodes[ix].name.clone(), folder: nodes[ix].folder, there: nodes[ix].there, more: more.clone() });
            walk(nodes, ix, &more, lines);
        }
    }
    walk(&nodes, 0, &[], &mut out.lines);
    out
}

/// The template a result stands for: the name of the folder it goes into and what will be in it.
pub(super) fn of(target: &Target) -> Option<(&str, &Shape)> {
    match target {
        Target::Command { does: Does::Structure { shape, .. } } => Some((&shape.into, shape)),
        _ => None,
    }
}

/// The small tree: the folder it goes into, what will be in it (paler: is there already), and how much more.
pub(super) fn tree(name: &str, shape: &Shape, p: &Palette) -> Div {
    let line = |icon: L, name: String| {
        h_flex().flex_1().min_w_0().gap_1p5().child(rf_ui::Icon::new(icon).size(px(13.)).text_color(p.text_secondary)).child(div().min_w_0().truncate().child(name))
    };
    let stroke = p.text_tertiary.opacity(0.5);
    v_flex()
        .w_full()
        .text_xs()
        .child(h_flex().h(px(LINE_H)).child(line(if shape.new { L::FolderPlus } else { L::FolderOpen }, name.to_string()).text_color(p.text)))
        .children(shape.lines.iter().map(|l| {
            let last = l.more.len() - 1;
            h_flex()
                .h(px(LINE_H))
                .text_color(p.text_secondary)
                .children(l.more.iter().enumerate().map(|(i, &more)| {
                    div()
                        .relative()
                        .flex_shrink_0()
                        .w(px(18.))
                        .h_full()
                        .when(more || i == last, |d| d.child(div().absolute().left(px(6.)).top_0().w(px(1.)).h(px(if more { LINE_H } else { LINE_H / 2. })).bg(stroke)))
                        .when(i == last, |d| d.child(div().absolute().left(px(6.)).top(px(LINE_H / 2.)).w(px(8.)).h(px(1.)).bg(stroke)))
                }))
                .child(line(if l.folder { L::Folder } else { L::File }, l.name.clone()).when(l.there, |d| d.opacity(0.45)))
        }))
        .when(shape.left() > 0, |d| d.child(h_flex().h(px(LINE_H)).pl(px(18.)).text_color(p.text_tertiary).child(t!("+{n} daha").replace("{n}", &shape.left().to_string()))))
}

fn dir() -> Option<PathBuf> {
    crate::settings::app_dir().map(|d| d.join("folder-structures"))
}

/// What is directly in `dir`, by name: its folders and its files. Links and junctions are left out: they are not followed anywhere here,
/// so a template never brings a copy of what lies outside of it.
fn listed(dir: &Path) -> std::io::Result<(Vec<String>, Vec<String>)> {
    let (mut folders, mut files) = (Vec::new(), Vec::new());
    for e in std::fs::read_dir(exact(dir))? {
        let e = e?;
        let kind = e.file_type()?;
        // (a name that is no text could not be made again under the same one)
        let Ok(name) = e.file_name().into_string() else { continue };
        if kind.is_dir() {
            folders.push(name);
        } else if kind.is_file() {
            files.push(name);
        }
    }
    for names in [&mut folders, &mut files] {
        names.sort_by(|a, b| rf_core::sort::natural_cmp(a, b));
    }
    Ok((folders, files))
}

fn templates_row() -> Item {
    does(t!("Klasör yapısı şablonları").into(), t!("Enter klasörlerini açar. Oraya koyduğunuz her klasör bir şablondur.").into(), Does::Templates)
}

/// The rows of "fs" with `text` after it, for the open `folder`. (reads the disk)
pub(super) fn rows(text: &str, folder: &Path) -> Vec<Item> {
    dir().map(|d| rows_in(&d, text, folder)).unwrap_or_default()
}

/// What `text` asks for: templates, each with the new folder it goes into (None: the open one).
///
/// The longest template that `text` begins with, and the rest is the new folder's name ("photo shoot Lakeside"). Else the templates its
/// first word is found in. When there are none, the whole text is a new folder's name, for any template.
fn meant(names: &[String], text: &str) -> Vec<(String, Option<String>)> {
    let low = |s: &str| s.to_lowercase();
    let typed = low(text);
    // (the templates `word` is in: those that begin with it first)
    let with = |word: &str| {
        let (mut first, mut rest) = (Vec::new(), Vec::new());
        for n in names {
            let l = low(n);
            if l.starts_with(word) {
                first.push(n.clone());
            } else if l.contains(word) {
                rest.push(n.clone());
            }
        }
        first.extend(rest);
        // (the sort is stable)
        first.sort_by_key(|n| low(n) != word);
        first
    };
    let whole: Vec<(String, Option<String>)> = with(&typed).into_iter().map(|n| (n, None)).collect();
    if whole.first().is_some_and(|(n, _)| typed.is_empty() || low(n) == typed) {
        return whole;
    }
    let into = |rest: &str| super::commands::new_name(rest);
    let words = |n: &String| -> Option<String> {
        // (by characters: a letter can be longer in small letters)
        let (head, rest) = text.split_at_checked(text.char_indices().nth(n.chars().count())?.0)?;
        (low(head) == low(n) && rest.starts_with(char::is_whitespace)).then(|| rest.trim().to_string())
    };
    if let Some((n, rest)) = names.iter().filter_map(|n| Some((n, words(n)?))).max_by_key(|(n, _)| n.chars().count()) {
        return into(&rest).map(|new| (n.clone(), Some(new))).into_iter().chain(whole).collect();
    }
    if !whole.is_empty() {
        return whole;
    }
    let (word, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let some = with(&low(word));
    let (some, new) = if some.is_empty() || rest.trim().is_empty() { (names.to_vec(), into(text)) } else { (some, into(rest)) };
    new.map(|new| some.into_iter().map(|n| (n, Some(new.clone()))).collect()).unwrap_or_default()
}

fn rows_in(templates: &Path, text: &str, folder: &Path) -> Vec<Item> {
    let names = listed(templates).map(|(folders, _)| folders).unwrap_or_default();
    if names.is_empty() {
        return vec![templates_row()];
    }
    let row = |(template, name): (String, Option<String>)| {
        let path = templates.join(&template);
        // (a taken name, as "mkdir" says it: nothing is made then, and the item is only selected)
        let taken = name.as_ref().filter(|n| there(&folder.join(n)));
        let shape = taken.map_or_else(|| shape(&path, folder, name.as_deref()), |n| Shape { into: n.clone(), ..Default::default() });
        let detail = match (shape.folders, shape.files) {
            _ if shape.cut => t!("{n} öğeden fazla").replace("{n}", &MOST.to_string()),
            (0, 0) if taken.is_some() || shape.there > 0 => t!("Zaten var").to_string(),
            (folders, 0) => crate::i18n::folders(folders),
            (0, files) => crate::i18n::files(files),
            (folders, files) => format!("{}, {}", crate::i18n::folders(folders), crate::i18n::files(files)),
        };
        does(template, detail, Does::Structure { template: path, name, shape })
    };
    let mut rows: Vec<Item> = meant(&names, text).into_iter().map(row).collect();
    if text.is_empty() {
        rows.push(Item { title: t!("Şablon klasörü").into(), detail: t!("Koyduğunuz her klasör bir şablondur. Enter onu açar.").into(), ..templates_row() });
    }
    rows
}

/// Whether something has this name, a link that leads nowhere included.
fn there(p: &Path) -> bool {
    std::fs::symlink_metadata(exact(p)).is_ok()
}

/// Opens the folder of the templates, which is made only now.
pub(super) fn open_templates(cx: &mut App) {
    let Some(dir) = dir() else { return };
    let made = cx.background_spawn(async move { std::fs::create_dir_all(&dir).map(|()| dir) });
    cx.spawn(async move |cx| match made.await {
        Ok(dir) => cx.update(|cx| crate::workspace::route_ipc(dir.display().to_string(), cx)),
        Err(e) => crate::ops::tell_new_item_failed(e.into(), cx),
    })
    .detach();
}

/// Files of one folder of the template, and the new folder they go into.
type Copies = Vec<(Vec<PathBuf>, PathBuf)>;

/// Makes the folders of `template` in `dir`, or in the new folder `name` in it. What was made goes into `made`, a folder before what is
/// in it, also when a later one fails. The files are left to the caller. What is there already stays as it is: a folder gets what it
/// lacks, a file is passed over. A new folder whose name is taken gets nothing at all.
fn lay_out(template: &Path, dir: &Path, name: Option<&str>, made: &mut Vec<PathBuf>) -> anyhow::Result<Copies> {
    // (read to the end before anything is made: the open folder can be one in the template itself)
    let mut found = vec![(PathBuf::new(), listed(template)?)];
    let mut at = 0;
    while at < found.len() {
        let under = found[at].0.clone();
        for folder in found[at].1.0.clone() {
            let inner = under.join(folder);
            let list = listed(&template.join(&inner))?;
            found.push((inner, list));
        }
        at += 1;
    }
    let mut root = dir.to_path_buf();
    if let Some(name) = name {
        root = dir.join(name);
        let (top, done) = crate::ops::make_path(dir, Path::new(name), true);
        let Some(top) = top else { return done.map(|()| Vec::new()) };
        // (of "2026\Lakeside" both can be new)
        let mut on_the_way: Vec<PathBuf> = root.ancestors().take_while(|p| p.starts_with(&top)).filter(|p| there(p)).map(Path::to_path_buf).collect();
        on_the_way.reverse();
        made.extend(on_the_way);
        done?;
    }
    let mut copies = Copies::new();
    for (under, (folders, files)) in found {
        let to = if under.as_os_str().is_empty() { root.clone() } else { root.join(&under) };
        // (a file has the name of one of the template's folders: nothing goes in there)
        if !exact(&to).is_dir() {
            continue;
        }
        for folder in folders {
            if !there(&to.join(&folder)) {
                made.push(fileops::new_folder(&to, &folder)?);
            }
        }
        let files: Vec<PathBuf> = files.iter().filter(|f| !there(&to.join(f))).map(|f| template.join(&under).join(f)).collect();
        if !files.is_empty() {
            copies.push((files, to));
        }
    }
    Ok(copies)
}

/// Makes what `template` holds in `dir`, or in the new folder `name` in it; `view` shows `dir` (None: the desktop, or an Explorer
/// window). A template of folders only is there at once; files are copied through the Status Center like any others. One Undo for all.
pub(super) fn make(template: PathBuf, name: Option<String>, dir: PathBuf, view: Option<WeakEntity<FolderView>>, cx: &mut App) {
    let first = name.as_ref().and_then(|n| Path::new(n).components().next()).map(|c| c.as_os_str().to_string_lossy().into_owned());
    let title = format!("{}: {}", t!("Klasör yapısı"), name.clone().unwrap_or_else(|| rf_core::history::display_name(&dir)));
    let here = dir.clone();
    let laid = cx.background_spawn(async move {
        let mut made = Vec::new();
        let copies = lay_out(&template, &dir, name.as_deref(), &mut made);
        (made, copies)
    });
    cx.spawn(async move |cx| {
        let (mut made, copies) = laid.await;
        let copies = match copies {
            Ok(copies) => copies,
            Err(e) => {
                remember(made);
                return if view.is_some() { crate::ops::tell_new_item_failed(e, cx) } else { crate::ops::tell_outside(e) };
            }
        };
        if let Some(view) = view {
            let new = made.iter().filter(|p| p.parent() == Some(here.as_path()));
            let files = copies.iter().filter(|(_, to)| *to == here).flat_map(|(files, _)| files);
            let names: Vec<String> = new.chain(files).filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).collect();
            let _ = view.update(cx, |v, cx| match first {
                Some(first) => v.expect_new_item(Some(first), false, cx),
                None if !names.is_empty() => v.select_when_listed(names, cx),
                None => {}
            });
        }
        if copies.is_empty() {
            return remember(made);
        }
        cx.update(|cx| {
            let fast = cx.global::<Settings>().fast_file_ops;
            crate::status_center::start(cx, title, move |t| {
                let mut end = Ok(true);
                for (files, to) in copies {
                    let copy = if fast { rf_win::fastcopy::transfer } else { fileops::transfer_tracked };
                    match copy(Transfer::Copy, &files, &to, t.clone()) {
                        Ok(true) => {}
                        Ok(false) => {
                            end = Ok(false);
                            break;
                        }
                        // (one file that cannot be read does not cost the others)
                        Err(e) => end = end.and(Err(e)),
                    }
                }
                made.extend(t.results.lock().unwrap().iter().map(|(_, new)| new.clone()));
                remember(made);
                end
            });
        });
    })
    .detach();
}

fn remember(made: Vec<PathBuf>) {
    if !made.is_empty() {
        crate::undo::push(UndoOp::CreatedTree { paths: made });
    }
}

#[cfg(all(test, windows))]
mod tests {
    // (by name: `gpui::*` brings its own `test`)
    use super::{Does, Path, PathBuf, lay_out, listed, rows_in};
    use crate::quick_search::{Item, Target};

    fn fresh(what: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rf-structures-{what}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn done(items: &[Item]) -> Vec<Does> {
        items.iter().filter_map(|i| match &i.target { Target::Command { does } => Some(does.clone()), _ => None }).collect()
    }

    #[test]
    fn the_words_after_fs_are_a_template_and_a_new_folder() {
        let names: Vec<String> = ["Film", "Film 2", "Photo shoot", "Short film"].map(String::from).to_vec();
        let meant = |text: &str| super::meant(&names, text).into_iter().map(|(t, n)| n.map_or(t.clone(), |n| format!("{t}>{n}"))).collect::<Vec<_>>();
        assert_eq!(meant(""), names);
        assert_eq!(meant("film"), ["Film", "Film 2", "Short film"]);
        assert_eq!(meant("FILM 2"), ["Film 2"]);
        assert_eq!(meant("film Lakeside"), ["Film>Lakeside"]);
        assert_eq!(meant("film 2 Lakeside"), ["Film 2>Lakeside"]);
        assert_eq!(meant("photo shoot Lake side"), ["Photo shoot>Lake side"]);
        assert_eq!(meant("photo s"), ["Photo shoot"]);
        assert_eq!(meant("pho Lakeside"), ["Photo shoot>Lakeside"]);
        assert_eq!(meant("Lakeside"), ["Film>Lakeside", "Film 2>Lakeside", "Photo shoot>Lakeside", "Short film>Lakeside"]);
        assert!(meant("a?b").is_empty());
    }

    #[test]
    fn each_template_is_a_row_and_says_what_is_there_already() {
        let dir = fresh("rows");
        let (templates, folder) = (dir.join("templates"), dir.join("open"));
        assert_eq!(done(&rows_in(&templates, "Lakeside", &folder)), [Does::Templates], "no templates yet");
        assert!(!templates.exists(), "looking makes nothing");
        for f in ["Film 10", "Film 2/Edit", "Film 2/Assets/Music"] {
            std::fs::create_dir_all(templates.join(f)).unwrap();
        }
        std::fs::write(templates.join("notes.txt"), "no template").unwrap();
        std::fs::write(templates.join("Film 2").join("Brief.txt"), "").unwrap();
        std::fs::create_dir_all(folder.join("Assets")).unwrap();
        let rows = rows_in(&templates, "", &folder);
        assert_eq!(rows[..2].iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), ["Film 2", "Film 10"]);
        assert_eq!(done(&rows[2..]), [Does::Templates]);
        let (into, shape) = super::of(&rows[0].target).unwrap();
        assert_eq!((into, shape.folders, shape.files, shape.there, shape.left()), ("open", 2, 1, 1, 0));
        assert_eq!(rows[1].detail, crate::i18n::folders(0), "an empty template");
        let lines: Vec<_> = shape.lines.iter().map(|l| (l.name.as_str(), l.there, l.more.as_slice())).collect();
        assert_eq!(lines, [("Assets", true, &[true][..]), ("Music", false, &[true, false]), ("Edit", false, &[true]), ("Brief.txt", false, &[false])]);
        // a new folder: nothing is there, and a taken name gets nothing
        assert_eq!(super::of(&rows_in(&templates, "film 2 new", &folder)[0].target).unwrap().1.there, 0);
        assert_eq!(super::of(&rows_in(&templates, "film 2 assets", &folder)[0].target).unwrap().1.lines.len(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_huge_template_is_not_read_to_its_end() {
        let dir = fresh("huge");
        let big = dir.join("templates").join("Big").join("a");
        std::fs::create_dir_all(big.join("deep").join("deeper")).unwrap();
        for i in 0..super::MOST {
            std::fs::write(big.join(format!("{i}.txt")), "").unwrap();
        }
        let rows = rows_in(&dir.join("templates"), "", &dir);
        let (_, shape) = super::of(&rows[0].target).unwrap();
        assert!(shape.cut && shape.lines.len() == super::LINES && !shape.lines.iter().any(|l| l.name == "deeper"));
        assert!(rows[0].detail.contains(&super::MOST.to_string()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn in_the_open_folder_only_what_is_missing_is_made() {
        let dir = fresh("fill");
        let (template, open) = (dir.join("template"), dir.join("open"));
        for f in ["Assets/Music", "Edit/Exports", "Sound"] {
            std::fs::create_dir_all(template.join(f)).unwrap();
        }
        for f in ["Shot list.txt", "Edit/Notes.txt"] {
            std::fs::write(template.join(f), "template").unwrap();
        }
        std::fs::create_dir_all(open.join("Edit")).unwrap();
        std::fs::write(open.join("Shot list.txt"), "mine").unwrap();
        // a file where the template has a folder
        std::fs::write(open.join("Assets"), "mine").unwrap();
        let mut made = Vec::new();
        let copies = lay_out(&template, &open, None, &mut made).unwrap();
        assert_eq!(made, [open.join("Sound"), open.join("Edit").join("Exports")], "a folder that was there is not the command's to undo");
        assert_eq!(copies, [(vec![template.join("Edit").join("Notes.txt")], open.join("Edit"))]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_folders_are_made_and_a_taken_name_is_left_alone() {
        let dir = fresh("make");
        let template = dir.join("template");
        std::fs::create_dir_all(template.join("Assets").join("Sound")).unwrap();
        std::fs::write(template.join("Assets").join("list.txt"), "x").unwrap();
        // a junction in the template is not followed
        let outside = dir.join("outside");
        std::fs::create_dir_all(outside.join("private")).unwrap();
        let linked = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(template.join("Link")).arg(&outside).output().unwrap();
        assert!(linked.status.success());
        assert_eq!(listed(&template).unwrap().0, ["Assets"]);

        let mut made = Vec::new();
        let copies = lay_out(&template, &dir, Some(r"2026\Lakeside"), &mut made).unwrap();
        let root = dir.join("2026").join("Lakeside");
        assert_eq!(made, [dir.join("2026"), root.clone(), root.join("Assets"), root.join("Assets").join("Sound")]);
        assert_eq!(copies, [(vec![template.join("Assets").join("list.txt")], root.join("Assets"))]);
        assert!(root.join("Assets").join("Sound").is_dir() && !root.join("Link").exists());

        let mut again = Vec::new();
        assert!(lay_out(&template, &dir, Some(r"2026\Lakeside"), &mut again).unwrap().is_empty() && again.is_empty());
        // into the template itself: what was in it, once
        let mut inside = Vec::new();
        lay_out(&template, &template.join("Assets"), Some("copy"), &mut inside).unwrap();
        assert!(template.join("Assets").join("copy").join("Assets").join("Sound").is_dir());
        assert!(!template.join("Assets").join("copy").join("Assets").join("copy").exists());
        assert!(lay_out(Path::new(r"C:\rf-no-such-template"), &dir, Some("none"), &mut inside).is_err() && !dir.join("none").exists());
        std::fs::remove_dir(template.join("Link")).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
