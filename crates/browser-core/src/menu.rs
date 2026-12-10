//! Context-menu model: items and bar menus as data, dispatched without the view.
//!
//! Why data and not callbacks: this module holds no `FolderView`, no GPUI
//! entity, and no `dyn Fn` action. The view owns the dispatch; the menu only
//! names what was chosen. That is what lets `cargo test` exercise enablement
//! and de-duplication on any machine with no window, no disk, and no shell.
//! No system shell menu, git, or COM types live here on purpose.
//!
//! Enablement is a pure function of a [`SelectionSnapshot`]: the same
//! snapshot in, the same enabled flags out, every frame. Nothing here reads
//! the live selection twice, so enablement cannot disagree with itself
//! halfway through building a menu.

/// One immutable selection snapshot: the only input enablement reads.
///
/// Why a snapshot and not a live selection: a menu is built over more than
/// one read (label, shortcut, enabled), and a live selection could change
/// between reads. Taking it once makes the three facts agree by
/// construction.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SelectionSnapshot {
    /// How many entries are selected right now.
    pub selected: usize,
    /// Whether undo is available (for the `undo` command).
    pub can_undo: bool,
    /// Whether redo is available (for the `redo` command).
    pub can_redo: bool,
}

/// One menu row, as data: English label, optional shortcut, and whether it
/// is enabled for the [`SelectionSnapshot`] the menu was built from.
///
/// Why plain fields and not callbacks: the row names a command by `key`;
/// the view maps that key to its own action. Storing a closure here would
/// tie this crate to the view's entity type and make enablement untestable
/// without a window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItem {
    /// The English label, as the front end shows it before translation.
    pub label: &'static str,
    /// The shortcut hint (e.g. `"Ctrl+A"`), or `None` when the item has no
    /// shortcut. An empty string is not used for "no shortcut".
    pub shortcut: Option<&'static str>,
    /// Whether the item can be activated for the snapshot it was built
    /// from. A disabled item is shown greyed, not removed: the layout does
    /// not jump when the selection changes.
    pub enabled: bool,
    /// The stable command key the view dispatches on (e.g. `"selectall"`).
    /// This is also the de-duplication key for `More` (see [`more_items`]).
    pub key: &'static str,
}

/// Whether the command `key` can be activated for `snapshot`.
///
/// Why one predicate and not per-item booleans: the view builds labels and
/// enablement in the same pass, and a single place is where `selectnone`
/// needing a selection (and `undo` needing `can_undo`) is decided once. The
/// rules mirror the More menu's existing ones: `selectnone`/`selectsame`
/// need a selection, `undo`/`redo` follow their own flags, everything else
/// (select all, invert, properties, settings, exit) is always on. An
/// unknown key is enabled: a front end that adds a command without adding
/// its rule does not silently grey it out. [Pure on the snapshot.]
pub fn item_enabled(key: &str, snapshot: &SelectionSnapshot) -> bool {
    match key {
        "selectnone" | "selectsame" => snapshot.selected > 0,
        "undo" => snapshot.can_undo,
        "redo" => snapshot.can_redo,
        _ => true,
    }
}

/// Which bar menu a toolbar button opens, as data.
///
/// Why data and not dispatch: `BarMenu` holds no `FolderView`, no entity,
/// and no closure. The `View` variant carries only the check-mark state the
/// front end draws. Dispatch is passive: the view matches on the value and
/// performs the action itself, so this type compiles without any view crate
/// and a test can name every menu without a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarMenu {
    /// The "New" menu: our own new-item commands.
    New,
    /// The "Sort" menu: sort order and direction.
    Sort,
    /// The "More" menu: undo/redo, selection commands, properties, settings.
    More,
    /// Layout and view toggles; the flags are workspace state the view
    /// renders as check marks.
    View { dual: bool, shelf: bool },
    /// The optional Compress submenu for the selection.
    Compress,
    /// The optional Extract submenu for selected archives.
    Extract,
}

/// The `BarMenu` for a toolbar button `key`, or `None` when no bar menu owns
/// that key. Pure lookup; performing the action is the caller's job.
pub fn bar_menu_for(key: &str) -> Option<BarMenu> {
    match key {
        "new" => Some(BarMenu::New),
        "sort" => Some(BarMenu::Sort),
        "more" => Some(BarMenu::More),
        _ => None,
    }
}

/// The commands the More menu holds, by their stable keys.
///
/// Why a constant: the toolbar, the settings page, and the menu all have to
/// agree on which commands exist, and restating the list in each place lets
/// them drift. `more-exit` is the menu's own Exit, kept under its own key
/// (not under the `more:` prefix) so it can be turned off like any toolbar
/// item without also entering the hidden-by-name list.
pub const MORE_KEYS: [&str; 9] =
    ["undo", "redo", "selectall", "selectnone", "invertsel", "selectsame", "props", "settings", "more-exit"];

/// Whether the More menu leaves the command `key` out.
///
/// Why two lists: a command that stands on the toolbar as a button of its
/// own is not asked for a second time (as Explorer's "See more" has only
/// what its bar has no room for), and a command the user hid from More by
/// name stays out whether or not it is on the bar — a command switched off
/// on the bar must not fall into More by surprise. [Pure on the two lists.]
pub fn more_left_out(key: &str, on_bar: &[&str], hidden: &[&str]) -> bool {
    if hidden.contains(&key) {
        return true;
    }
    on_bar.contains(&key)
}

/// The More menu's items for `snapshot`: the [`MORE_KEYS`] less the ones
/// [`more_left_out`] takes away, in menu order, each with its English
/// label, shortcut, and enablement from [`item_enabled`].
///
/// Why separators live here and not in the item list: a separator is a
/// layout fact, not a command. The returned list contains commands only;
/// the front end inserts separators according to the same key groups it
/// always has (after redo, after select same type), and a menu that drops
/// a whole group renders without stray separators because there is no
/// separator row to orphan. [Pure on the snapshot plus the two lists.]
pub fn more_items(snapshot: &SelectionSnapshot, on_bar: &[&str], hidden: &[&str]) -> Vec<MenuItem> {
    MORE_KEYS
        .iter()
        .filter(|key| !more_left_out(key, on_bar, hidden))
        .map(|key| MenuItem {
            label: more_label(key),
            shortcut: more_shortcut(key),
            enabled: item_enabled(key, snapshot),
            key,
        })
        .collect()
}

/// The English label of a More command key.
fn more_label(key: &str) -> &'static str {
    match key {
        "undo" => "Undo",
        "redo" => "Redo",
        "selectall" => "Select all",
        "selectnone" => "Select none",
        "invertsel" => "Invert selection",
        "selectsame" => "Select same type",
        "props" => "Properties",
        "settings" => "Settings",
        "more-exit" => "Exit",
        _ => "",
    }
}

/// The shortcut hint of a More command key, or `None` when it has none.
fn more_shortcut(key: &str) -> Option<&'static str> {
    match key {
        "undo" => Some("Ctrl+Z"),
        "redo" => Some("Ctrl+Y"),
        "selectall" => Some("Ctrl+A"),
        "settings" => Some("Ctrl+,"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_item_carries_english_label_shortcut_and_enabled_flag() {
        let item = MenuItem { label: "Select all", shortcut: Some("Ctrl+A"), enabled: true, key: "selectall" };
        assert_eq!(item.label, "Select all");
        assert_eq!(item.shortcut, Some("Ctrl+A"));
        assert!(item.enabled, "an enabled item is carried as enabled");
        assert_eq!(item.key, "selectall");
        let disabled = MenuItem { label: "Select none", shortcut: None, enabled: false, key: "selectnone" };
        assert_eq!(disabled.shortcut, None, "an item without a shortcut has none, not an empty string");
        assert!(!disabled.enabled);
    }

    #[test]
    fn enablement_reads_only_the_selection_snapshot() {
        // Empty selection: Select none and Select same type are disabled.
        let empty = SelectionSnapshot::default();
        assert!(!item_enabled("selectnone", &empty), "nothing selected: nothing to deselect");
        assert!(!item_enabled("selectsame", &empty), "nothing selected: no type to match");
        assert!(item_enabled("selectall", &empty), "Select all works with an empty selection");
        assert!(item_enabled("invertsel", &empty), "Invert selection works with an empty selection");
        assert!(item_enabled("props", &empty), "Properties is always available");
        // One selected: the selection commands unlock.
        let one = SelectionSnapshot { selected: 1, can_undo: false, can_redo: false };
        assert!(item_enabled("selectnone", &one));
        assert!(item_enabled("selectsame", &one));
        // Undo/redo follow the snapshot's own flags, not the selection.
        assert!(!item_enabled("undo", &one));
        assert!(!item_enabled("redo", &one));
        let undoable = SelectionSnapshot { selected: 0, can_undo: true, can_redo: false };
        assert!(item_enabled("undo", &undoable));
        assert!(!item_enabled("redo", &undoable));
    }

    #[test]
    fn bar_menu_carries_only_what_the_view_needs_to_decide() {
        // The View variant carries the check-mark state as data; the view
        // reads the flags, the menu does not call back into it.
        let view = BarMenu::View { dual: true, shelf: false };
        assert_eq!(view, BarMenu::View { dual: true, shelf: false });
        assert_ne!(view, BarMenu::View { dual: false, shelf: false });
        assert_eq!(BarMenu::New, BarMenu::New);
        assert_ne!(BarMenu::More, BarMenu::Sort);
        // Passive dispatch: a button key maps to a BarMenu value; the
        // caller (the view) performs the action, never this enum.
        assert_eq!(bar_menu_for("more"), Some(BarMenu::More));
        assert_eq!(bar_menu_for("new"), Some(BarMenu::New));
        assert_eq!(bar_menu_for("sort"), Some(BarMenu::Sort));
        assert_eq!(bar_menu_for("no-such-button"), None, "an unknown key is not a bar menu");
    }

    #[test]
    fn more_drops_commands_the_toolbar_already_has() {
        let snapshot = SelectionSnapshot { selected: 2, can_undo: true, can_redo: false };
        let on_bar = ["selectall", "invertsel", "settings"];
        let items = more_items(&snapshot, &on_bar, &[]);
        let keys: Vec<&str> = items.iter().map(|i| i.key).collect();
        assert_eq!(keys, ["undo", "redo", "selectnone", "selectsame", "props", "more-exit"]);
        assert!(!keys.contains(&"selectall"), "on the bar: not asked for a second time");
        assert!(!keys.contains(&"invertsel"));
        assert!(!keys.contains(&"settings"), "Settings stands in the address row");
        // Undo keeps its shortcut and its enablement from the snapshot.
        let undo = items.iter().find(|i| i.key == "undo").expect("undo is always listed");
        assert_eq!(undo.label, "Undo");
        assert_eq!(undo.shortcut, Some("Ctrl+Z"));
        assert!(undo.enabled);
        let redo = items.iter().find(|i| i.key == "redo").expect("redo is always listed");
        assert!(!redo.enabled, "can_redo is false in this snapshot");
    }

    #[test]
    fn more_drops_commands_hidden_by_name_and_keeps_separators_clean() {
        let snapshot = SelectionSnapshot { selected: 0, can_undo: false, can_redo: false };
        // Hidden from More by name: stays out even off the bar.
        let items = more_items(&snapshot, &[], &["selectnone"]);
        let keys: Vec<&str> = items.iter().map(|i| i.key).collect();
        assert!(!keys.contains(&"selectnone"), "hidden by name");
        assert!(keys.contains(&"selectall"), "only the one named is hidden");
        // Select nothing is greyed on an empty selection.
        let items = more_items(&snapshot, &[], &[]);
        let none = items.iter().find(|i| i.key == "selectnone").expect("selectnone is listed");
        assert!(!none.enabled, "empty selection: Select none is disabled");
        // No stray separators: an empty item list and an all-dropped list
        // both collapse to no rows, and a menu never ends on a separator.
        assert!(more_items(&snapshot, &MORE_KEYS, &[]).is_empty(), "everything off the bar: nothing left");
        let items = more_items(&snapshot, &["undo", "redo", "selectall", "selectnone", "invertsel", "selectsame", "props", "settings"], &[]);
        assert_eq!(items.len(), 1, "only Exit remains");
        assert_eq!(items[0].key, "more-exit");
    }
}
