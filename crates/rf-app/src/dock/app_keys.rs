//! The keyboard on the Dock's icons (issue 8043): which icon the ring is on and what a key does to it. Pure; the middle island
//! (`middle.rs`) takes the foreground for it, draws the ring and gives the keyboard back.
//!
//! A click never activates an island, so that it leaves the keyboard with the program in front (`rf_win::dock::island`). Only Tab on the
//! desktop brings the keyboard here: the desktop had it, so no program loses it. The way in and out is the tray strip's
//! (`tray_strip.rs`, THE KEYBOARD). One thing differs: the icon with the ring has the toolkit's own focus, so Enter and Space click it
//! like any button, and a screen reader says its name.

use rf_win::dock::DockItem;
use rf_win::dock::panel::lost_foreground;
use rf_win::dock::tray_strip::NavKey;

use super::middle::same_item;

/// The icon the keyboard is on: its place, and the item itself, because apps come and go beside it.
pub(super) struct Ring {
    at: usize,
    on: DockItem,
    /// Tab was pressed here and is still down.
    tab: bool,
}

/// What a key did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Did {
    Nothing,
    Moved,
    /// The keyboard goes back to the desktop.
    Leave,
}

fn is_stop(item: &DockItem) -> bool {
    !matches!(item, DockItem::Separator)
}

impl Ring {
    /// On the first icon. `None` on an island without icons.
    pub(super) fn first(items: &[DockItem]) -> Option<Ring> {
        items.iter().position(is_stop).map(|at| Ring { at, on: items[at].clone(), tab: false })
    }

    /// The place of the icon among the island's items.
    pub(super) fn at(&self) -> usize {
        self.at
    }

    /// The island has other items now: the ring stays on its icon, or goes to the nearest one when its icon is gone. False: no icon is
    /// left. (The nearest of its name too: two pins can have the same one.)
    pub(super) fn follow(&mut self, items: &[DockItem]) -> bool {
        let nearest = |fits: &dyn Fn(&DockItem) -> bool| (0..items.len()).filter(|&i| fits(&items[i])).min_by_key(|i| i.abs_diff(self.at));
        let Some(at) = nearest(&|i| same_item(i, &self.on)).or_else(|| nearest(&is_stop)) else { return false };
        *self = Ring { at, on: items[at].clone(), tab: self.tab };
        true
    }

    /// A key, `held` when it is the repeat of one that stays down. On a dock at the screen's side Up and Down walk it.
    pub(super) fn key(&mut self, key: NavKey, held: bool, vertical: bool, items: &[DockItem]) -> Did {
        let (back, on) = if vertical { (NavKey::Up, NavKey::Down) } else { (NavKey::Left, NavKey::Right) };
        let stop = |i: &usize| is_stop(&items[*i]);
        let to = match key {
            NavKey::Escape => return Did::Leave,
            NavKey::Tab | NavKey::ShiftTab => {
                self.tab |= !held;
                return Did::Nothing;
            }
            NavKey::Home => (0..items.len()).find(stop),
            NavKey::End => (0..items.len()).rev().find(stop),
            k if k == back => (0..self.at.min(items.len())).rev().find(stop),
            k if k == on => (self.at + 1..items.len()).find(stop),
            _ => None,
        };
        match to {
            Some(at) if at != self.at => {
                *self = Ring { at, on: items[at].clone(), tab: self.tab };
                Did::Moved
            }
            _ => Did::Nothing,
        }
    }

    /// A key came up (the toolkit's name for it). Tab leaves here and not when it goes down: held down it repeats, and the desktop
    /// would answer the repeats by sending the keyboard back. The Tab that brought the keyboard comes up here too and does nothing.
    pub(super) fn key_up(&self, key: &str) -> Did {
        if self.tab && key == "tab" { Did::Leave } else { Did::Nothing }
    }
}

/// Whether a window in front is a menu or a panel of the Dock: a window of this process (`ours`) above the ordinary ones. Properties,
/// opened on the desktop, is ours too, but the keyboard has gone to it.
pub(super) fn is_popup(ours: bool, desktop: bool, topmost: bool) -> bool {
    ours && !desktop && topmost
}

/// The window that gets the keyboard back from a panel opened with `front` in front. `from`: the island with the ring and the desktop
/// its keyboard came from. The desktop then, as without the ring: an island is no window to go back to.
pub(super) fn go_back_to(front: isize, from: Option<(isize, isize)>) -> isize {
    from.filter(|(island, _)| *island == front).map_or(front, |(_, desktop)| desktop)
}

/// Whether the keyboard is still on the icons with the window `front` in front, `ms` after Tab. A menu or a panel of the Dock (`ours`)
/// does not end it: a menu gives the keyboard back to the island when it closes, and without the ring the island would do nothing
/// with the keys.
pub(super) fn stays(island: isize, front: isize, ours: bool, been_front: bool, ms: u64) -> bool {
    ours || !lost_foreground(island, front, been_front, ms)
}

/// The island's window became the active one, or stopped being it: the desktop that the keyboard goes on to, when nobody sent it here. A
/// window of another process, such as HyperSearch, gives the keyboard back to the window that was in front before it. That is the island,
/// whose ring has gone meanwhile, and an island without the ring does nothing with the keys. `last`: the desktop of the last ring.
pub(super) fn passes_on(active: bool, ring: bool, last: Option<isize>) -> Option<isize> {
    last.filter(|_| active && !ring)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rf_win::dock::{DockApp, IconSource, Place};

    fn app(name: &str) -> DockItem {
        DockItem::App(DockApp { key: format!("{name}.exe"), name: name.into(), pinned: true, launch: None, icon: IconSource::Window(1), windows: Vec::new(), active: false })
    }

    /// Two apps, the line, the Recycle Bin and Downloads.
    fn dock() -> Vec<DockItem> {
        vec![app("mail"), app("notes"), DockItem::Separator, DockItem::Place(Place::RecycleBin), DockItem::Place(Place::Downloads)]
    }

    /// Where the ring is after each of `keys`, from the first icon.
    fn walk(keys: &[NavKey], vertical: bool) -> Vec<usize> {
        let items = dock();
        let mut ring = Ring::first(&items).unwrap();
        keys.iter()
            .map(|&k| {
                ring.key(k, false, vertical, &items);
                ring.at()
            })
            .collect()
    }

    #[test]
    fn the_arrows_walk_the_icons_and_skip_the_line() {
        use NavKey::{End, Home, Left, Right};
        assert_eq!(walk(&[Right, Right, Right, Right], false), [1, 3, 4, 4], "the last icon is the end");
        assert_eq!(walk(&[End, Left, Left, Left, Left], false), [4, 3, 1, 0, 0], "the first icon is the other end");
        assert_eq!(walk(&[End, Home], false), [4, 0]);
    }

    #[test]
    fn up_and_down_walk_a_dock_at_the_side_of_the_screen() {
        use NavKey::{Down, Right, Up};
        assert_eq!(walk(&[Down, Down, Up], true), [1, 3, 1]);
        assert_eq!(walk(&[Right, Right], true), [0, 0]);
        assert_eq!(walk(&[Down, Up], false), [0, 0], "and not one at the bottom");
    }

    #[test]
    fn escape_and_tab_go_back_to_the_desktop() {
        let items = dock();
        assert_eq!(Ring::first(&items).unwrap().key(NavKey::Escape, false, false, &items), Did::Leave);
        for key in [NavKey::Tab, NavKey::ShiftTab] {
            let mut ring = Ring::first(&items).unwrap();
            ring.key(key, false, false, &items);
            assert_eq!(ring.key_up("tab"), Did::Leave, "{key:?}");
        }
    }

    #[test]
    fn tab_held_down_on_the_icons_does_not_come_back_from_the_desktop() {
        let items = dock();
        let mut ring = Ring::first(&items).unwrap();
        // the Tab that brought the keyboard here, still down, and then released
        assert_eq!(ring.key(NavKey::Tab, true, false, &items), Did::Nothing);
        assert_eq!(ring.key_up("tab"), Did::Nothing, "the keyboard has only just come");
        // pressed here and held: the desktop would answer the repeats
        assert_eq!(ring.key(NavKey::Tab, false, false, &items), Did::Nothing, "the keyboard stays until Tab is released");
        assert_eq!(ring.key(NavKey::Tab, true, false, &items), Did::Nothing);
        ring.key(NavKey::Right, false, false, &items);
        assert!(ring.follow(&items));
        assert_eq!(ring.key_up("right"), Did::Nothing);
        assert_eq!(ring.key_up("tab"), Did::Leave);
    }

    #[test]
    fn enter_is_left_to_the_icon_with_the_focus() {
        let items = dock();
        let mut ring = Ring::first(&items).unwrap();
        assert_eq!(ring.key(NavKey::Activate, false, false, &items), Did::Nothing);
        assert_eq!(ring.at(), 0);
    }

    #[test]
    fn the_ring_stays_on_its_icon_when_apps_come_and_go() {
        let items = dock();
        let mut ring = Ring::first(&items).unwrap();
        ring.key(NavKey::Right, false, false, &items);
        // an app opens to the left of it
        let more = [vec![app("browser")], dock()].concat();
        assert!(ring.follow(&more));
        assert_eq!(ring.at(), 2, "still on notes");
        // its own app goes: the nearest icon
        let less = [vec![app("browser"), app("mail")], dock()[2..].to_vec()].concat();
        assert!(ring.follow(&less));
        assert_eq!(ring.at(), 1);
        assert!(!ring.follow(&[DockItem::Separator]), "there is no icon to stay on");
    }

    #[test]
    fn the_ring_passes_two_pins_with_one_name() {
        let items = vec![app("riot"), app("riot"), app("notes")];
        let mut ring = Ring::first(&items).unwrap();
        ring.key(NavKey::Right, false, false, &items);
        assert!(ring.follow(&items));
        assert_eq!(ring.at(), 1, "a refresh does not put it back on the first of the two");
        ring.key(NavKey::Right, false, false, &items);
        assert_eq!(ring.at(), 2);
    }

    #[test]
    fn a_dock_without_icons_takes_no_keyboard() {
        assert!(Ring::first(&[]).is_none());
        assert!(Ring::first(&[DockItem::Separator]).is_none());
    }

    #[test]
    fn the_keyboard_leaves_the_icons_when_a_program_comes_to_the_front() {
        let (island, desktop, program, menu) = (1, 2, 3, 4);
        assert!(stays(island, island, false, true, 5_000));
        assert!(stays(island, desktop, false, false, 50), "Windows is still handing the foreground over");
        assert!(!stays(island, desktop, false, false, 5_000), "Windows refused it");
        assert!(!stays(island, program, false, true, 50));
        assert!(stays(island, menu, true, true, 5_000), "a menu of the Dock gives the keyboard back to the island");
    }

    /// The Windows key with HyperSearch on it, and Esc: the keyboard stayed on the island, and Tab did nothing any more.
    #[test]
    fn the_keyboard_given_back_to_an_island_without_the_ring_goes_to_the_desktop() {
        let desktop = Some(2);
        assert_eq!(passes_on(true, false, desktop), desktop);
        assert_eq!(passes_on(true, true, desktop), None, "Tab brought it, or a menu of the Dock gave it back to the ring");
        assert_eq!(passes_on(false, false, desktop), None, "another window takes it");
        assert_eq!(passes_on(true, false, None), None, "the keyboard was never here");
        let code = include_str!("middle.rs");
        assert!(code.contains("cx.observe_window_activation(window, |me, window, cx| me.window_activated(window.is_window_active(), cx))"));
    }

    #[test]
    fn the_ring_goes_when_properties_comes_to_the_front() {
        assert!(is_popup(true, false, true), "a menu or a panel of the Dock");
        assert!(!is_popup(true, false, false), "Properties, opened on the desktop, is an ordinary window of this process");
        assert!(!is_popup(true, true, false), "the desktop");
        assert!(!is_popup(false, false, true), "another program's");
    }

    #[test]
    fn start_opened_over_the_ring_gives_the_keyboard_back_to_the_desktop() {
        use rf_win::dock::panel::{FrontIs, previous_on_open, restore_to};
        let (island, desktop, program, start) = (1, 2, 3, 4);
        let from = Some((island, desktop));
        let previous = previous_on_open(go_back_to(island, from), FrontIs::Other, None).unwrap();
        assert_eq!(restore_to(previous, start, start, true), Some(desktop));
        assert_eq!(go_back_to(program, from), program, "the ring is just going: a program is in front");
        assert_eq!(go_back_to(island, None), island, "the tray strip's island");
        for (name, code) in [("panel.rs", include_str!("panel.rs")), ("sys_menu.rs", include_str!("sys_menu.rs"))] {
            assert!(code.contains("let front = super::middle::front_to_go_back_to(cx);"), "{name} asks for it");
        }
    }
}
