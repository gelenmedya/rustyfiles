//! A folder of the sidebar, or of its folder tree, is renamed in its own row: the name becomes a box, as F2 makes it in the file list
//! (`ops::begin_rename`). Enter, Tab and a press elsewhere take the name, Escape leaves it. The rail has no names, and a
//! folder on a server is not renamed by a press elsewhere (`asks_in_dialog`), so there the question is still a dialog
//! (`Workspace::rename_place`).
//!
//! This is a child module of `workspace` (see the `#[path]` line there), as `sidebar_tree.rs` is, so the window file stays small.

use std::cell::Cell;

use gpui::EntityId;
use rf_core::navtree::NodeId;
use rf_ui::size::{RenameSize, row_rename_frame};
use rf_ui::tokens::input::RENAME_SLOT;

use super::*;

/// How long a renamed row may show its new name before the sidebar has read it: a folder nobody watches would keep it for good.
const NEW_NAME_MS: u64 = 3000;

/// The row a folder is renamed in. One folder can stand in several rows (pinned, in a group, below two roots of the tree), so its
/// path does not say which one was meant.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum RenameRow {
    /// A row of the sidebar's lists, by its element's id.
    Place(ElementId),
    /// A row of a folder tree: the Folders section's or a pinned folder's own (each has its own numbers).
    Tree(EntityId, NodeId),
}

enum Stage {
    Typing,
    /// Whether the name is free is asked on another thread. (Dropped with its answer when more is typed, or on Escape.)
    Checking { _task: Task<()> },
    /// The box is gone and the folder is being renamed to this: the row shows it already, as a row of the file list does.
    Renaming(String),
}

/// Where a rename is and how far it got.
struct RowEdit {
    row: RenameRow,
    path: PathBuf,
    stage: Stage,
    /// The row was in the last frame.
    drawn: Cell<bool>,
}

impl RowEdit {
    /// (With the path: a pin that moved has another one's id, and the tree gives a gone folder's number to a new one.)
    fn is_at(&self, row: &RenameRow, path: &Path) -> bool {
        self.row == *row && self.path == path
    }

    /// The row left the sidebar (its section was folded, the folder went, the sidebar was closed) and the rename ends with it: a name
    /// that is half typed must not be taken. One that was already given with Enter is.
    fn ends_with_its_row(&self) -> bool {
        !self.drawn.get() && !matches!(self.stage, Stage::Checking { .. })
    }
}

/// The rename that is going on in a row of the sidebar.
pub(super) struct PlaceRename {
    edit: RowEdit,
    input: Entity<InputState>,
    _sub: Subscription,
}

/// What a row shows in place of its name.
#[derive(Clone)]
pub(super) enum RowName {
    Box(NameBox),
    New { old: String, new: String },
}

impl RowName {
    /// The row's text. A pin with a name of its own keeps it: the folder's name is not what the row shows.
    pub(super) fn label(this: Option<&Self>, label: String) -> String {
        match this {
            Some(Self::New { old, new }) if *old == label => new.clone(),
            _ => label,
        }
    }
}

#[derive(Clone)]
pub(super) struct NameBox {
    input: Entity<InputState>,
    ws: WeakEntity<Workspace>,
}

impl NameBox {
    /// The box over `name`, the row's own text of `font` size on a `line`, `gap` past the icon. The text stays under it, unseen: the
    /// row keeps its height at every text size.
    pub(super) fn over(&self, name: impl IntoElement, font: Pixels, line: DefiniteLength, row_h: f32, gap: f32, p: &Palette) -> Div {
        let (out, keys) = (self.ws.clone(), self.ws.clone());
        // (the box starts before the text, but not on the icon: in a row with a small gap it has less room inside)
        let before = (gap - 1.).min(5.);
        let frame = row_rename_frame(p.card_bg, p.accent)
            .ml(px(-before))
            .pl(px(before - 1.))
            .flex_1()
            .min_w_0()
            .h(px(row_h).min(RENAME_SLOT))
            // (no press in the box is one on the row: it would open the folder, drag the pin or show the row's menu)
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            // a press anywhere else applies the new name, as in the file list (issue 180)
            .on_mouse_down_out(move |_, window, cx| {
                let _ = out.update(cx, |ws, cx| ws.leave_row_name(window, cx));
            })
            .on_key_down(move |ev, window, cx| {
                let k = &ev.keystroke;
                if k.modifiers.modified() {
                    return;
                }
                match k.key.as_str() {
                    "escape" => {
                        let _ = keys.update(cx, |ws, cx| ws.end_row_name(window, cx));
                    }
                    "tab" => {
                        let _ = keys.update(cx, |ws, cx| ws.take_row_name(window, cx));
                    }
                    _ => return,
                }
                cx.stop_propagation();
            })
            .child(RenameSize::label(font).in_row(crate::text_menu::input(&self.input).appearance(false), line));
        div()
            .flex_1()
            .min_w_0()
            .relative()
            .child(div().invisible().child(name))
            .child(div().absolute().inset_0().flex().items_center().child(frame))
    }
}

/// What was typed as a folder's new name.
#[derive(Debug, PartialEq)]
pub(super) enum Typed {
    Empty,
    Same,
    /// Windows takes no such name.
    Bad(String),
    New(String),
}

/// `tidy`: characters Windows does not allow are replaced rather than refused, as in the list's own rename (issue 370).
pub(super) fn typed_name(typed: &str, old: &str, tidy: bool) -> Typed {
    let name = typed.trim();
    // (before the tidying: a press elsewhere takes the name too, and a server's folder may have such characters in the one it has)
    if typed == old || name == old {
        return Typed::Same;
    }
    let name = if tidy { rf_core::rename::tidy_name(name) } else { name.to_string() };
    const INVALID: &[char] = &['\\', '/', ':', '*', '?', '"', '<', '>', '|'];
    if name.is_empty() {
        Typed::Empty
    } else if name == old {
        Typed::Same
    } else if name.contains(INVALID) || name.ends_with('.') {
        Typed::Bad(name)
    } else {
        Typed::New(name)
    }
}

pub(super) fn bad_name() -> &'static str {
    t!("Dosya adı şu karakterleri içeremez: \\ / : * ? \" < > | ve nokta ile bitemez.")
}

pub(super) fn taken_name() -> &'static str {
    t!("Bu adda bir öğe zaten var. Başka bir ad deneyin.")
}

/// Whether another item has the name `path` is to get. (A change of upper and lower case alone finds the folder itself.)
pub(super) fn name_taken(path: &Path, name: &str) -> bool {
    let case_only = path.file_name().is_some_and(|old| old.to_string_lossy().to_lowercase() == name.to_lowercase());
    !case_only && std::fs::symlink_metadata(rf_win::wide::exact(&path.with_file_name(name))).is_ok()
}

/// Whether the new name of `path` is asked in a dialog although it has a row: an FTP or SFTP folder, pinned or not, and a network
/// location: the row clicked was one's (`network_row`), or it is one of `network` (their names and addresses) and not `pinned`, the
/// same rows as `network_menu::location_to_remove` takes for one. WHY: the box in a row takes the name on a press elsewhere too,
/// and what it renames here is a folder on a server, where Ctrl+Z may not bring the old name back; and a network location's row shows
/// the name of the shortcut, not of the folder the new name is for. Pure.
fn asks_in_dialog(path: &Path, network_row: bool, pinned: bool, network: &[(String, PathBuf)]) -> bool {
    rf_win::ftp::is_remote(path) || network_row || (!pinned && network.iter().any(|(_, target)| target == path))
}

impl Workspace {
    /// Renames the folder `path` in the `row` it was asked for in; in a dialog where there is none (Home's cards, the address bar), for
    /// what [`asks_in_dialog`] says, and on the rail, whose rows are icons and whose full sidebar goes in when the pointer leaves it.
    /// Every Rename of the sidebar and its tree comes through here.
    pub(super) fn rename_in_row(&mut self, path: PathBuf, row: Option<RenameRow>, network_row: bool, window: &mut Window, cx: &mut Context<Self>) {
        let pinned = network_pin::pin_of(&self.current_pins(cx), &path).is_some();
        let dialog = self.sidebar_rail || asks_in_dialog(&path, network_row, pinned, &self.places.read(cx).network);
        let Some(row) = row.filter(|_| !dialog) else { return self.rename_place(path, window, cx) };
        // (a drive's root has no name to change)
        let Some(old) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else { return };
        // (a name given with Enter is still being looked up, on a slow share: a new box would drop it unsaid)
        if self.place_rename.as_ref().is_some_and(|r| matches!(r.edit.stage, Stage::Checking { .. })) {
            return;
        }
        if let RenameRow::Tree(tree, id) = row {
            // (the pinned folder that a tree belongs to has no row in there)
            let Some(tree) = self.side_tree.tree(tree).filter(|t| t.read(cx).has_row(id, &path)) else { return self.rename_place(path, window, cx) };
            tree.update(cx, |t, cx| t.show_node(id, cx));
        }
        // the box holds the name in the isolate the row shows it in, as the list's does (issue 3527)
        let (text, at) = crate::rtl::edit_text(&old);
        let input = cx.new(|cx| InputState::new(window, cx).default_value(text));
        let sub = cx.subscribe_in(&input, window, |this, state, ev: &InputEvent, window, cx| match ev {
            InputEvent::Change => {
                crate::rtl::keep_edit_isolate(state, window, cx);
                if let Some(r) = &mut this.place_rename
                    && matches!(r.edit.stage, Stage::Checking { .. })
                {
                    r.edit.stage = Stage::Typing;
                }
            }
            InputEvent::PressEnter { .. } => this.take_row_name(window, cx),
            InputEvent::Blur => this.leave_row_name(window, cx),
            _ => {}
        });
        input.update(cx, |s, cx| {
            s.focus(window, cx);
            s.set_selected_range(at..at + old.len(), cx);
        });
        self.place_rename = Some(PlaceRename { edit: RowEdit { row, path, stage: Stage::Typing, drawn: Cell::new(false) }, input, _sub: sub });
        cx.notify();
    }

    /// The keyboard or the pointer went elsewhere: the name is taken, unless the box only lent the keyboard to its own menu or to a
    /// dialog (the one that says the name cannot be used, for one), which give it back.
    fn leave_row_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !crate::fluent_menu::is_open(cx) && !crate::prompt::is_open(cx) && !self.dialog_keyboard.open {
            self.take_row_name(window, cx);
        }
    }

    fn take_row_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.place_rename.as_mut().filter(|r| matches!(r.edit.stage, Stage::Typing)) else { return };
        let typed = crate::rtl::strip_edit_marks(&r.input.read(cx).value());
        let old = r.edit.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        match typed_name(&typed, &old, cx.global::<crate::settings::Settings>().fix_name_characters) {
            Typed::Empty | Typed::Same => self.end_row_name(window, cx),
            Typed::Bad(name) => self.refuse_row_name(&name, bad_name(), window, cx),
            Typed::New(name) => {
                // (off the interface's thread: a share that is offline takes its time to answer)
                let taken = cx.background_spawn({
                    let (path, name) = (r.edit.path.clone(), name.clone());
                    async move { name_taken(&path, &name) }
                });
                let task = cx.spawn_in(window, async move |this, cx| {
                    let taken = taken.await;
                    let _ = this.update_in(cx, |ws, window, cx| ws.row_name_checked(name, taken, window, cx));
                });
                r.edit.stage = Stage::Checking { _task: task };
            }
        }
    }

    fn row_name_checked(&mut self, name: String, taken: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = &mut self.place_rename else { return };
        if taken {
            r.edit.stage = Stage::Typing;
            return self.refuse_row_name(&name, taken_name(), window, cx);
        }
        r.edit.stage = Stage::Renaming(name.clone());
        let path = r.edit.path.clone();
        self.row_gives_keyboard_back(window, cx);
        Self::rename_folder(cx.weak_entity(), path, name, window.window_handle(), cx);
        cx.notify();
    }

    /// Says why the name cannot be used. The box stays with what was typed, and has the keyboard again when the notice closes.
    fn refuse_row_name(&mut self, name: &str, why: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(r) = &self.place_rename {
            if r.edit.drawn.get() {
                r.input.update(cx, |s, cx| s.focus(window, cx));
            } else {
                self.place_rename = None;
            }
        }
        crate::prompt::notice(t!("Yeniden adlandır"), format!("{name}\n\n{why}"), window, cx);
        cx.notify();
    }

    /// Takes the box away without renaming anything.
    fn end_row_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.row_gives_keyboard_back(window, cx);
        self.place_rename = None;
        cx.notify();
    }

    /// The keyboard goes from the box to the tree it is in, or to the file list, unless something else has taken it already.
    fn row_gives_keyboard_back(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.place_rename.as_ref().filter(|r| r.input.read(cx).focus_handle(cx).is_focused(window)) else { return };
        let tree = match r.edit.row {
            // (one that is not on screen any more takes no keys)
            RenameRow::Tree(tree, _) if r.edit.drawn.get() => self.side_tree.tree(tree).map(|t| t.read(cx).focus.clone()),
            _ => None,
        };
        match tree {
            Some(tree) => window.focus(&tree, cx),
            None => self.focus_active(window, cx),
        }
    }

    /// The rename of `from` is over. A row that was renamed shows its new name until the sidebar has read it, which takes the row
    /// with the old path away.
    pub(super) fn row_renamed(&mut self, from: &Path, done: bool, cx: &mut Context<Self>) {
        let over = |ws: &Self, from: &Path| ws.place_rename.as_ref().is_some_and(|r| r.edit.path == from && matches!(r.edit.stage, Stage::Renaming(_)));
        if !over(self, from) {
            return;
        }
        if !done {
            self.place_rename = None;
            cx.notify();
            return;
        }
        let from = from.to_path_buf();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(NEW_NAME_MS)).await;
            let _ = this.update(cx, |ws, cx| {
                if over(ws, &from) {
                    ws.place_rename = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// What the row shows in place of its name, if it is the one being renamed. Asked while the row is drawn, which is what keeps the
    /// rename going (see [`Self::end_lost_row_name`]).
    fn row_name(&self, is_here: impl FnOnce(&RowEdit) -> bool, cx: &Context<Self>) -> Option<RowName> {
        let r = self.place_rename.as_ref().filter(|r| is_here(&r.edit))?;
        r.edit.drawn.set(true);
        Some(match &r.edit.stage {
            Stage::Renaming(new) => {
                RowName::New { old: r.edit.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), new: new.clone() }
            }
            _ => RowName::Box(NameBox { input: r.input.clone(), ws: cx.weak_entity() }),
        })
    }

    /// [`Self::row_name`] for a row of the sidebar's lists.
    pub(super) fn place_row_name(&self, id: &ElementId, path: Option<&Path>, cx: &Context<Self>) -> Option<RowName> {
        self.row_name(|e| path.is_some_and(|path| e.is_at(&RenameRow::Place(id.clone()), path)), cx)
    }

    /// [`Self::row_name`] for a folder tree, with the node whose row it is. (The tree draws its rows itself, and none that is closed.)
    pub(super) fn tree_row_name(&self, tree: &Entity<sidebar_tree::SidebarTree>, cx: &Context<Self>) -> Option<(NodeId, RowName)> {
        let RenameRow::Tree(of, id) = self.place_rename.as_ref()?.edit.row else { return None };
        self.row_name(|e| of == tree.entity_id() && tree.read(cx).has_row(id, &e.path), cx).map(|name| (id, name))
    }

    /// Before the sidebar is built: its rows say again whether the one being renamed is among them.
    pub(super) fn look_for_renamed_row(&self) {
        if let Some(r) = &self.place_rename {
            r.edit.drawn.set(false);
        }
    }

    /// After the sidebar was built: see [`RowEdit::ends_with_its_row`].
    pub(super) fn end_lost_row_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.place_rename.take_if(|r| r.edit.ends_with_its_row()) else { return };
        if r.input.read(cx).focus_handle(cx).is_focused(window) {
            cx.defer_in(window, |this, window, cx| this.focus_active(window, cx));
        }
    }
}

#[cfg(test)]
mod tests {
    // (by name: gpui has a `test` of its own among all of `super`)
    use std::cell::Cell;
    use std::path::{Path, PathBuf};

    use gpui::{EntityId, Task};

    use super::{RenameRow, RowEdit, RowName, Stage, Typed, asks_in_dialog, name_taken, typed_name};

    fn edit(row: RenameRow, stage: Stage) -> RowEdit {
        RowEdit { row, path: PathBuf::from("top").join("Reports"), stage, drawn: Cell::new(true) }
    }

    #[test]
    fn a_typed_name_is_trimmed_and_checked() {
        let new = |s: &str| Typed::New(s.to_string());
        assert_eq!(typed_name(" Archive ", "Reports", false), new("Archive"));
        assert_eq!(typed_name("reports", "Reports", false), new("reports"), "a change of case is a change");
        assert_eq!(typed_name("Reports", "Reports", false), Typed::Same);
        assert_eq!(typed_name("  ", "Reports", false), Typed::Empty);
        for bad in ["a/b", "a\\b", "a:b", "a*b", "a?b", "a\"b", "a<b", "a>b", "a|b", "ends."] {
            assert_eq!(typed_name(bad, "Reports", false), Typed::Bad(bad.to_string()));
            assert!(matches!(typed_name(bad, "Reports", true), Typed::New(_)), "{bad}: tidied, not refused");
        }
    }

    #[test]
    fn a_name_that_was_not_touched_is_never_a_rename() {
        for old in ["12:30", " Reports", "ends."] {
            for tidy in [false, true] {
                assert_eq!(typed_name(old, old, tidy), Typed::Same, "{old:?}");
            }
        }
    }

    #[test]
    fn only_another_item_takes_a_name() {
        let top = std::env::temp_dir().join(format!("rf-row-name-{}", std::process::id()));
        std::fs::create_dir_all(top.join("Reports")).unwrap();
        std::fs::create_dir_all(top.join("Archive")).unwrap();
        let taken = |name: &str| name_taken(&top.join("Reports"), name);
        let got = (taken("Archive"), taken("REPORTS"), taken("Invoices"));
        std::fs::remove_dir_all(&top).unwrap();
        assert_eq!(got, (true, false, false));
    }

    #[test]
    fn a_dot_at_the_end_makes_another_name() {
        let top = std::env::temp_dir().join(format!("rf-row-name-dot-{}", std::process::id()));
        std::fs::create_dir_all(top.join("Reports")).unwrap();
        std::fs::create_dir_all(top.join("Studio Inc")).unwrap();
        let (with, without) = (top.join("Studio Inc."), top.join("Studio Inc"));
        // (a plain path loses the dot on the way into Windows and finds the folder beside it)
        let before = name_taken(&top.join("Reports"), "Studio Inc.");
        std::fs::create_dir(rf_win::wide::exact(&with)).unwrap();
        let got = (before, name_taken(&top.join("Reports"), "Studio Inc."), name_taken(&with, "Studio Inc"), name_taken(&without, "Studio"));
        std::fs::remove_dir(rf_win::wide::exact(&with)).unwrap();
        std::fs::remove_dir_all(&top).unwrap();
        assert_eq!(got, (false, true, true, false));
    }

    #[test]
    fn a_folder_on_a_server_is_renamed_in_a_dialog() {
        let (site, share) = ("ftp://host/pub", r"\\nas\media\Films");
        let network = [("My site".to_string(), PathBuf::from(site)), ("Films".to_string(), PathBuf::from(share))];
        let asks = |path: &str, pinned: bool| asks_in_dialog(Path::new(path), false, pinned, &network);
        for pinned in [false, true] {
            assert!(!asks(r"C:\Demo\Reports", pinned), "a folder of this PC");
            assert!(!asks(r"\\nas\media\Music", pinned) && !asks(r"Z:\Music", pinned), "a share that is no network location");
            assert!(asks(site, pinned) && asks("ftp://host/pub/inside", pinned) && asks("sftp://host/home/inside", pinned));
        }
        assert!(asks(share, false), "a network location: its row has the shortcut's name");
        assert!(!asks(share, true), "its pin has the folder's");
        assert!(asks_in_dialog(Path::new(share), true, true, &network), "the network location's own row, though it is pinned too");
    }

    #[test]
    fn a_folder_in_two_rows_is_renamed_in_the_one_that_was_clicked() {
        let e = edit(RenameRow::Place(("sb-pin", 1usize).into()), Stage::Typing);
        let path = e.path.clone();
        assert!(e.is_at(&RenameRow::Place(("sb-pin", 1usize).into()), &path));
        assert!(!e.is_at(&RenameRow::Place(("sb-recent", 1usize).into()), &path), "the same folder in another section");
        assert!(!e.is_at(&RenameRow::Tree(EntityId::from(1u64), 1), &path), "the same folder in the tree");
        assert!(!e.is_at(&RenameRow::Place(("sb-pin", 1usize).into()), Path::new("other")), "another pin moved to its place");
    }

    #[test]
    fn a_rename_ends_with_its_row_unless_the_name_was_given() {
        let row = || RenameRow::Tree(EntityId::from(1u64), 4);
        let checking = edit(row(), Stage::Checking { _task: Task::ready(()) });
        let typing = edit(row(), Stage::Typing);
        let renaming = edit(row(), Stage::Renaming("Archive".into()));
        assert!([&typing, &checking, &renaming].iter().all(|e| !e.ends_with_its_row()));
        for e in [&typing, &checking, &renaming] {
            e.drawn.set(false);
        }
        assert!(typing.ends_with_its_row(), "half a name is not taken");
        assert!(renaming.ends_with_its_row(), "the row with the old path went: the new one stands there");
        assert!(!checking.ends_with_its_row(), "Enter was pressed");
    }

    #[test]
    fn a_renamed_row_shows_the_new_name_but_a_pins_own_name_stays() {
        let new = RowName::New { old: "Reports".into(), new: "Archive".into() };
        assert_eq!(RowName::label(Some(&new), "Reports".into()), "Archive");
        assert_eq!(RowName::label(Some(&new), "My work".into()), "My work");
        assert_eq!(RowName::label(None, "Reports".into()), "Reports");
    }
}
