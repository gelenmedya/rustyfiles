//! Space shows the file big in the preview pane (Settings › DirectLook › "Space opens: Preview pane"; off by default) instead of
//! DirectLook's window, which covers the middle of the screen.
//!
//! The pane opens when it is closed, and grows when it is open: beside the list, or over it in a row too narrow for both. Space again,
//! Esc, or letting go of a held Space (the same setting as DirectLook's) ends it. All of it is one value of the window, `preview_big`:
//! while it is there the frame is laid out with the big sizes (`rf_core::previewpane::big_right`, `big_bottom`), and nothing of the
//! pane's own state is touched, so without it the pane is what it was: open or closed, its width and its height, all of them unsaved.
//!
//! This is a child module of `workspace` (see the `#[path]` line there).

use rf_core::previewpane as pp;
use std::sync::atomic::Ordering;

use super::*;

/// The pane is big.
#[derive(Default)]
pub(super) struct Big {
    /// The two files Space was pressed on, shown side by side for as long as they are the ones selected.
    pair: Option<(PathBuf, PathBuf)>,
}

/// What Space does to the pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Press {
    Open,
    Close,
    /// Not ours: another program is picked, or a DirectLook window is open and Space closes that.
    Leave,
}

fn press(big: bool, picked: bool, directlook_open: bool) -> Press {
    match (big, picked) {
        (true, _) => Press::Close,
        (false, true) if !directlook_open => Press::Open,
        _ => Press::Leave,
    }
}

/// Whether the page can show the big pane. The pane's own pages (`previewable`), and those where Space opened DirectLook but the pane
/// is not kept open: a tag, a library, and Home while one of its files is selected.
fn page_shows(previewable: bool, location: &Location, has_target: bool) -> bool {
    previewable || matches!(location, Location::Tag(_) | Location::Library { .. }) || matches!(location, Location::Home) && has_target
}

impl Workspace {
    /// Space, when it is the preview pane's. False: DirectLook, QuickLook or Seer takes it.
    pub(super) fn space_in_pane(&mut self, cx: &mut Context<Self>) -> bool {
        let settings = cx.global::<crate::settings::Settings>();
        let picked = crate::settings_view::SpaceOpens::of(settings) == crate::settings_view::SpaceOpens::Pane;
        let directlook_open = settings.directlook_enabled && crate::folder_view::QUICK_LOOK_OPEN.load(Ordering::Relaxed);
        match press(self.preview_big.is_some(), picked, directlook_open) {
            Press::Open => self.start_big_preview(cx),
            Press::Close => self.end_big_preview(cx),
            Press::Leave => return false,
        }
        true
    }

    fn start_big_preview(&mut self, cx: &mut Context<Self>) {
        // (the small always-on-top window has no pane)
        if self.compact.is_some() || !self.active_tab().read(cx).can_preview() {
            return;
        }
        let pair = space_pair(self.active_tab().read(cx), cx);
        self.preview.update(cx, |pv, cx| pv.enter_large(pair.clone(), cx));
        self.preview_big = Some(Big { pair });
        self.keep_cursors_in_view(cx);
        // Space asks for the file: one too large to be fetched unasked is downloaded now, as for DirectLook
        #[cfg(windows)]
        if self.active_tab().read(cx).cloud_file().is_some() {
            self.request_cloud_preview(cloud_preview::Action::Pane, cx);
        }
        cx.notify();
    }

    pub(super) fn end_big_preview(&mut self, cx: &mut Context<Self>) {
        if self.preview_big.take().is_none() {
            return;
        }
        let stays = self.preview_open && !self.preview_no_room;
        self.preview.update(cx, |pv, cx| pv.leave_large(stays, cx));
        self.keep_cursors_in_view(cx);
        cx.notify();
    }

    fn keep_cursors_in_view(&mut self, cx: &mut Context<Self>) {
        let tab = self.tabs[self.active].clone();
        for view in std::iter::once(tab.left).chain(tab.right) {
            view.update(cx, |v, _| v.keep_cursor_in_view());
        }
    }

    /// Esc in the list: what Space opened closes, a DirectLook window first.
    pub(super) fn close_space_preview(&mut self, cx: &mut Context<Self>) {
        if self.preview_big.is_some() && !crate::folder_view::QUICK_LOOK_OPEN.load(Ordering::Relaxed) {
            return self.end_big_preview(cx);
        }
        self.close_direct_look(cx);
    }

    /// Whether this frame shows the big pane. A page without a preview (Settings, Home with nothing selected) ends it. The lists are
    /// told, as their Space and Esc close it.
    pub(super) fn big_preview_now(&mut self, previewable: bool, cx: &mut Context<Self>) -> bool {
        if self.preview_big.is_some() {
            let tab = self.active_tab().read(cx);
            if self.compact.is_some() || !page_shows(previewable, tab.location(), tab.preview_target().is_some()) {
                self.end_big_preview(cx);
            }
        }
        let big = self.preview_big.is_some();
        let tab = &self.tabs[self.active];
        for view in std::iter::once(&tab.left).chain(&tab.right) {
            if view.read(cx).big_preview != big {
                view.update(cx, |v, _| v.big_preview = big);
            }
        }
        big
    }

    /// The big pane at the right in a row `row_w` wide; `room` and `forced` say how the pane stands without it.
    pub(super) fn big_right(&self, row_w: f32, room: bool, forced: bool, cx: &App) -> pp::BigRight {
        let normal_w = if room || forced {
            docked_right_preview_width(true, false, false, forced, self.preview_w, row_w)
        } else {
            floating_preview_width(self.preview_w, row_w)
        };
        let side_by_side = self.tabs[self.active].right.is_some() && !self.preview_stacked(cx);
        pp::big_right(row_w, normal_w, if side_by_side { 2 } else { 1 })
    }

    /// The two files the pane compares or offers to compare, and whether Space asked for them.
    pub(super) fn pane_pair(&mut self, cx: &App) -> (Option<(PathBuf, PathBuf)>, bool) {
        let asked = self.preview_big.as_ref().and_then(|b| b.pair.clone());
        if let Some(asked) = asked {
            if space_pair(self.active_tab().read(cx), cx).as_ref() == Some(&asked) {
                return (Some(asked), true);
            }
            // the selection moved on: the next file is shown alone
            self.preview_big = Some(Big::default());
        }
        (self.preview_pair(cx), false)
    }
}

#[cfg(test)]
mod tests {
    // (named one by one: with `super::*` gpui's own `test` takes the place of `#[test]`)
    use super::{Location, Press, docked_right_preview_width, page_shows, press};
    use rf_core::previewpane as pp;
    use std::path::PathBuf;

    #[test]
    fn space_opens_the_big_pane_and_closes_it() {
        assert_eq!(press(false, true, false), Press::Open);
        assert_eq!(press(true, true, false), Press::Close);
        // the choice was changed while it was open: it can still be closed
        assert_eq!(press(true, false, false), Press::Close);
        // off by default, and a DirectLook window (Ctrl+Enter, a picture) is closed by Space as always
        assert_eq!(press(false, false, false), Press::Leave);
        assert_eq!(press(false, true, true), Press::Leave);
        assert_eq!(press(true, true, true), Press::Close);
    }

    #[test]
    fn pages_without_a_preview_end_it() {
        assert!(page_shows(true, &Location::Path(PathBuf::from(r"C:\x")), false));
        assert!(page_shows(false, &Location::Home, true));
        assert!(!page_shows(false, &Location::Home, false));
        assert!(!page_shows(false, &Location::Settings, true));
    }

    /// Open, grow, restore: the big size comes from the pane's own one and leaves it alone, whatever it was.
    #[test]
    fn the_pane_grows_from_any_width_and_goes_back_to_it() {
        for (saved, row) in [(300., 1400.), (900., 1400.), (2400., 1400.), (300., 700.)] {
            let before = docked_right_preview_width(true, false, false, false, saved, row);
            let big = pp::big_right(row, before, 1);
            assert!(big.width >= before * 1.1, "{saved} {row} {big:?}");
            assert_eq!(docked_right_preview_width(true, false, false, false, saved, row), before);
        }
        // a pane that was closed takes no room again
        assert_eq!(docked_right_preview_width(false, false, false, false, 300., 1400.), 0.);
    }
}
