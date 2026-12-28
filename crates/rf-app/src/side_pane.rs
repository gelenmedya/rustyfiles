//! The second pane as a side pane (setting `side_pane`, off by default): one slim pane for the whole window that stays put with its
//! folder, scroll place and selection while the tabs change, so files can be gathered from many places into one (issues 4101, 4294).
//!
//! The window keeps the one view and lends it to the tab in front as that tab's second pane (`Tab::side`), so copying, moving,
//! dragging and comparing between the panes work the way they do in dual pane. `settle_side_pane` puts it where it belongs: at the
//! start of every frame, and at once when another tab comes to the front. Settings and the Open / Save dialogs stay a single pane.
//!
//! This is a child module of `workspace` (see the `#[path]` line there), so the window file only gets a few small hooks.

use super::*;

#[derive(Default)]
pub(super) struct SidePane {
    /// Kept while the pane is closed too: it comes back as it was left.
    view: Option<Entity<FolderView>>,
    pub(super) shown: bool,
    /// The setting as this window last saw it. None before the first frame.
    on: Option<bool>,
    /// Where the pane was sent because its kept folder could not be reached. The kept folder is not forgotten while it stays there.
    stand_in: Option<Location>,
    /// What the settings hold of this window's pane: open, and its folder.
    kept: (bool, Option<String>),
}

impl SidePane {
    pub(super) fn settled(&self) -> bool {
        self.on.is_some()
    }
}

/// The tab the side pane belongs to now: the one in front, unless the pane is closed or that tab shows Settings.
fn side_pane_tab(shown: bool, front: usize, front_is_settings: bool) -> Option<usize> {
    (shown && !front_is_settings).then_some(front)
}

/// Of the tabs that can (`tabs`: each one's flag, and when it was last used), the one used last.
fn last_used_of(tabs: &[(bool, u64)]) -> Option<usize> {
    tabs.iter().enumerate().filter(|(_, (can, _))| *can).max_by_key(|(_, (_, at))| *at).map(|(ix, _)| ix)
}

/// Where the second pane of split tab `ix` goes when it becomes a tab: right after it, but never between the pinned tabs.
fn slot_for_split(ix: usize, pinned: usize) -> usize {
    (ix + 1).max(pinned)
}

/// The folder to keep for the pane at `here`: `kept` stays while the pane only stands in for a folder that could not be reached.
fn folder_to_keep(kept: Option<String>, here: &Location, stand_in: Option<&Location>) -> Option<String> {
    if stand_in == Some(here) { kept } else { Some(session_text(here)) }
}

/// Whether `loc` is a folder of this PC or of a share, which can be asked whether it is there. A server, a cloud folder, a page and the
/// inside of an archive say for themselves what is wrong with them.
fn can_be_missing(loc: &Location) -> Option<&Path> {
    loc.path().filter(|p| {
        !rf_core::hyperdrive::is_cloud(p) && !rf_win::ftp::is_remote(p) && rf_win::network::server_root(p).is_none()
    })
}

/// (reads the disk: never on the interface thread)
fn is_missing(folder: &Path) -> bool {
    !folder.is_dir() && crate::archive_view::split_inside(folder).is_none()
}

/// Where the pane starts the first time, and when its folder is gone. (reads the disk: never on the interface thread)
fn first_folder() -> Location {
    rf_win::known::KnownFolder::Downloads.path().filter(|p| p.is_dir()).map_or(Location::Home, Location::Path)
}

impl Workspace {
    pub(super) fn side_pane_on(&self, cx: &App) -> bool {
        self.picker.is_none() && cx.global::<crate::settings::Settings>().side_pane
    }

    /// Every folder view of the window, the side pane's while no tab holds it too: what changes on the disk reaches them all.
    pub(super) fn all_views(&self) -> Vec<Entity<FolderView>> {
        let away = self.side_pane.view.clone().filter(|_| !self.tabs.iter().any(|t| t.side));
        self.tabs.iter().flat_map(|t| std::iter::once(t.left.clone()).chain(t.right.clone())).chain(away).collect()
    }

    /// Gives the side pane to the tab it belongs to. Does nothing when it is there already, which is nearly every frame.
    pub(super) fn settle_side_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.is_some() || self.tabs.is_empty() {
            return;
        }
        let on = self.side_pane_on(cx);
        match self.side_pane.on.replace(on) {
            None => {
                let s = cx.global::<crate::settings::Settings>();
                self.side_pane.kept = (s.side_pane_open, s.side_pane_folder.clone());
                self.side_pane.shown = on && s.side_pane_open;
            }
            Some(false) if on => self.side_pane_turned_on(cx),
            Some(true) if !on => self.side_pane_turned_off(window, cx),
            _ => {}
        }
        if !on {
            return;
        }
        self.splits_to_tabs(window, cx);
        let front_is_settings = matches!(self.tabs[self.active].left.read(cx).location(), Location::Settings);
        let wanted = side_pane_tab(self.side_pane.shown, self.active, front_is_settings);
        let holder = self.tabs.iter().position(|t| t.side);
        if wanted == holder {
            return;
        }
        if let Some(ix) = holder {
            self.take_second_pane(ix, window, cx);
        }
        if let Some(ix) = wanted {
            let view = match self.side_pane.view.clone() {
                Some(view) => view,
                None => self.new_side_view(window, cx),
            };
            self.give_second_pane(ix, view, true, cx);
        }
    }

    /// Takes the second pane off tab `ix`. The keyboard goes to the pane that stays if it was in the other one.
    fn take_second_pane(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<FolderView>> {
        let tab = &mut self.tabs[ix];
        let view = tab.right.take()?;
        let had_keyboard = std::mem::take(&mut tab.right_active);
        tab.side = false;
        for v in [&tab.left, &view] {
            v.update(cx, |v, _| v.leave_split());
        }
        if had_keyboard {
            self.focus_active(window, cx);
        }
        Some(view)
    }

    /// Gives tab `ix` `view` as its second pane; the keyboard stays in the first.
    fn give_second_pane(&mut self, ix: usize, view: Entity<FolderView>, side: bool, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[ix];
        for v in [&tab.left, &view] {
            v.update(cx, |v, _| v.dual = true);
        }
        tab.right = Some(view);
        tab.right_active = false;
        tab.side = side;
    }

    /// The setting was turned on: the second pane of the split tab used last becomes the side pane, as it is.
    fn side_pane_turned_on(&mut self, cx: &mut Context<Self>) {
        let split: Vec<(bool, u64)> = self.tabs.iter().map(|t| (t.right.is_some(), t.used.at)).collect();
        match last_used_of(&split) {
            Some(ix) => {
                self.side_pane.view = self.tabs[ix].right.clone();
                self.tabs[ix].side = true;
                self.side_pane.shown = true;
            }
            None => self.side_pane.shown = cx.global::<crate::settings::Settings>().side_pane_open,
        }
    }

    /// The setting was turned off: an open side pane stays as the second pane of its tab. With Settings in front no tab holds it, and
    /// the tab used last gets it. A closed one goes; its folder is kept in the settings.
    fn side_pane_turned_off(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = std::mem::take(&mut self.side_pane);
        self.side_pane.on = Some(false);
        self.side_pane.kept = pane.kept;
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.side) {
            tab.side = false;
            return;
        }
        let Some(view) = pane.view.filter(|_| pane.shown) else { return };
        let free: Vec<(bool, u64)> =
            self.tabs.iter().map(|t| (t.right.is_none() && !matches!(t.left.read(cx).location(), Location::Settings), t.used.at)).collect();
        match last_used_of(&free) {
            Some(ix) => self.give_second_pane(ix, view, false, cx),
            None => self.tabs.push(Tab::new(view)),
        }
        self.focus_active(window, cx);
    }

    /// Tabs that are split in the ordinary way while the side pane is on (they were when it was turned on, or a saved session had
    /// them): there is room for one second pane, so theirs become tabs beside them and no folder is lost. One that shows the same
    /// folder as the first pane is only closed.
    fn splits_to_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while let Some(ix) = self.tabs.iter().position(|t| t.split().is_some()) {
            let Some(view) = self.take_second_pane(ix, window, cx) else { return };
            if view.read(cx).location() == self.tabs[ix].left.read(cx).location() {
                continue;
            }
            let to = slot_for_split(ix, self.tabs.iter().filter(|t| t.pinned).count());
            self.tabs.insert(to, Tab::new(view));
            if to <= self.active {
                self.active += 1;
            }
            self.tab_scrolled_to = None;
        }
    }

    /// Ctrl+Shift+D with the side pane on: closed, or opened again as it was left. The keyboard is in the tab's own pane after both.
    pub(super) fn toggle_side_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = &self.tabs[self.active];
        if tab.side {
            self.side_pane.shown = false;
        } else {
            if !dual_pane_allowed(self.picker.is_some(), matches!(tab.left.read(cx).location(), Location::Settings)) {
                return;
            }
            self.side_pane.shown = true;
            // (it stood in for a folder that could not be reached: that one is tried again)
            let stands_in = self.side_pane.view.as_ref().is_some_and(|v| self.side_pane.stand_in.as_ref() == Some(v.read(cx).location()));
            if stands_in {
                self.side_pane.view = None;
            }
        }
        self.settle_side_pane(window, cx);
        self.focus_active(window, cx);
        cx.notify();
    }

    /// The side pane at the folder kept for it. The folder is opened at once, as a session's tabs are, and looked for in the
    /// background: when it is not there, or none is kept yet, the pane goes to Downloads, unless the user went somewhere meanwhile.
    fn new_side_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<FolderView> {
        let kept = self.side_pane.kept.1.as_deref().map(session_place);
        let first_time = kept.is_none();
        let start = kept.unwrap_or(Location::Home);
        let view = self.new_view(start.clone(), window, cx);
        self.side_pane.view = Some(view.clone());
        // (the window was closed and opened again: the list stands where it stood)
        let places = cx.try_global::<SessionScrolls>().map(|s| s.0.clone()).unwrap_or_default();
        for place in &places {
            view.update(cx, |v, _| v.put_at_place(place));
        }
        // (Home, while the first folder is looked up, is not a folder to keep)
        self.side_pane.stand_in = first_time.then_some(Location::Home);
        let folder = can_be_missing(&start).map(Path::to_path_buf);
        if !first_time && folder.is_none() {
            return view;
        }
        let made = view.downgrade();
        cx.spawn(async move |this, cx| {
            let instead = cx.background_spawn(async move { folder.is_none_or(|f| is_missing(&f)).then(first_folder) }).await;
            let Some(instead) = instead else { return };
            let _ = this.update(cx, |this, cx| {
                let Some(view) = made.upgrade() else { return };
                if *view.read(cx).location() != start {
                    return;
                }
                this.side_pane.stand_in = (!first_time).then(|| instead.clone());
                view.update(cx, |v, cx| {
                    v.open_place(instead, cx);
                    v.history = rf_core::History::new(v.location().clone());
                });
                cx.notify();
            });
        })
        .detach();
        view
    }

    /// A drive is being removed and `view` was sent Home from it: the side pane's folder is remembered, as when it is not there at a start.
    pub(super) fn side_pane_sent_home(&mut self, view: &Entity<FolderView>) {
        if self.side_pane.view.as_ref() == Some(view) {
            self.side_pane.stand_in = Some(Location::Home);
        }
    }

    /// Whether the pane is open and the folder it shows, as the settings keep them. None while the setting is off.
    pub(super) fn side_pane_record(&self, cx: &App) -> Option<(bool, Option<String>)> {
        if self.side_pane.on != Some(true) {
            return None;
        }
        let kept = self.side_pane.kept.1.clone();
        let folder = match &self.side_pane.view {
            Some(v) => folder_to_keep(kept, v.read(cx).location(), self.side_pane.stand_in.as_ref()),
            None => kept,
        };
        Some((self.side_pane.shown, folder))
    }

    /// Writes the pane's state when it changed, so that it is there after a restart, a crash too.
    pub(super) fn keep_side_pane(&mut self, cx: &mut Context<Self>) {
        // (the user went on from the stand-in: coming back to it later is a choice like any other)
        if self.side_pane.view.as_ref().is_some_and(|v| self.side_pane.stand_in.as_ref() != Some(v.read(cx).location())) {
            self.side_pane.stand_in = None;
        }
        let Some(now) = self.side_pane_record(cx).filter(|now| *now != self.side_pane.kept) else { return };
        self.side_pane.kept = now.clone();
        cx.defer(move |cx| {
            cx.update_global::<crate::settings::Settings, _>(|s, _| (s.side_pane_open, s.side_pane_folder) = now);
            let snapshot = cx.global::<crate::settings::Settings>().clone();
            std::thread::spawn(move || snapshot.save());
        });
    }
}

#[cfg(test)]
mod tests {
    // (by name: `gpui::*` comes with the glob, and its `test` would stand in for Rust's own)
    use super::{Location, PathBuf, can_be_missing, folder_to_keep, is_missing, last_used_of, session_place, side_pane_tab, slot_for_split};

    fn folder(p: &str) -> Location {
        Location::Path(PathBuf::from(p))
    }

    #[test]
    fn the_side_pane_goes_with_the_tab_in_front() {
        assert_eq!(side_pane_tab(true, 0, false), Some(0));
        assert_eq!(side_pane_tab(true, 3, false), Some(3));
        assert_eq!(side_pane_tab(false, 3, false), None);
        assert_eq!(side_pane_tab(true, 3, true), None, "Settings stays a single pane");
    }

    #[test]
    fn the_split_tab_used_last_gives_the_side_pane() {
        assert_eq!(last_used_of(&[(true, 4), (true, 9), (false, 12)]), Some(1));
        assert_eq!(last_used_of(&[(true, 0), (false, 2)]), Some(0));
        assert_eq!(last_used_of(&[(false, 1)]), None);
        assert_eq!(last_used_of(&[]), None);
    }

    #[test]
    fn a_split_becomes_the_next_tab_but_not_among_the_pinned() {
        assert_eq!(slot_for_split(2, 0), 3);
        assert_eq!(slot_for_split(0, 1), 1);
        assert_eq!(slot_for_split(0, 3), 3);
    }

    #[test]
    fn a_folder_that_could_not_be_reached_is_not_forgotten() {
        let kept = Some(String::from(r"E:\Project"));
        let downloads = folder(r"C:\Downloads");
        assert_eq!(folder_to_keep(kept.clone(), &downloads, Some(&downloads)), kept);
        assert_eq!(folder_to_keep(kept.clone(), &folder(r"C:\Other"), Some(&downloads)).as_deref(), Some(r"C:\Other"));
        assert_eq!(folder_to_keep(kept, &downloads, None).as_deref(), Some(r"C:\Downloads"));
        assert_eq!(folder_to_keep(None, &Location::Home, Some(&Location::Home)), None, "no folder yet: Downloads next time too");
    }

    #[test]
    fn the_kept_folder_leads_back_to_its_place() {
        for loc in [folder(r"D:\Assets\Sounds"), folder(r"\\nas\media"), Location::Home, Location::RecycleBin] {
            assert_eq!(folder_to_keep(None, &loc, None).as_deref().map(session_place), Some(loc));
        }
    }

    #[test]
    fn only_folders_on_a_disk_or_a_share_are_looked_for() {
        assert!(can_be_missing(&folder(r"E:\Project")).is_some());
        assert!(can_be_missing(&folder(r"\\nas\media")).is_some());
        assert!(can_be_missing(&folder(r"\\nas")).is_none());
        assert!(can_be_missing(&folder("sftp://host/home")).is_none());
        assert!(can_be_missing(&Location::Home).is_none());
        let dir = std::env::temp_dir();
        assert!(!is_missing(&dir));
        assert!(is_missing(&dir.join("rf-side-pane-not-there")));
    }
}
