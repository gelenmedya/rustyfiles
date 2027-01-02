//! The picture that follows the pointer in a drag, for every place that drags items it knows by their path: Home's recent files, the
//! Shelf, the preview window, the Recycle Bin, the columns beside the list's own. The list itself has a tile's picture at hand and asks
//! for its own (`FolderView::held_picture`). WHY one place: without a picture of ours Windows draws its own, on a white ground.

use std::path::Path;

use gpui::{App, Entity, Window};

use crate::image_cache::ImageCache;

#[cfg(windows)]
pub(crate) use crate::shell::desktop::drag_picture::Held;

/// Elsewhere the system draws a drag's label by itself.
#[cfg(not(windows))]
pub(crate) struct Held;

#[cfg(not(windows))]
impl Held {
    pub(crate) fn draw(&self) -> Option<crate::ops::DragPicture> {
        None
    }
}

/// How long the button is down on an item before its picture for a drag is asked for: longer than a quick click.
#[cfg(windows)]
pub(crate) const HELD_AFTER: std::time::Duration = std::time::Duration::from_millis(80);

/// The item at `path` in the hand, with `count - 1` more. `is_dir`: `None` where the place does not know (the disk is not asked here).
#[cfg_attr(not(windows), allow(unused_variables))]
pub(crate) fn of_path(images: &Entity<ImageCache>, path: &Path, is_dir: Option<bool>, count: usize, window: &Window, cx: &mut App) -> Held {
    #[cfg(windows)]
    {
        let image = picture(images, path, is_dir, cx);
        Held::new(image, path.to_path_buf(), is_dir, count, window, cx)
    }
    #[cfg(not(windows))]
    Held
}

/// A press on the item at `path` may become a drag: its picture is asked for when the button is still down after [`HELD_AFTER`], so a
/// click asks for nothing.
#[cfg_attr(not(windows), allow(unused_variables))]
pub(crate) fn ask_ahead(images: &Entity<ImageCache>, path: &Path, is_dir: Option<bool>, cx: &mut App) {
    #[cfg(windows)]
    {
        let (images, path) = (images.clone(), path.to_path_buf());
        cx.spawn(async move |cx| {
            cx.background_executor().timer(HELD_AFTER).await;
            if rf_win::dnd::held_drag_button().is_some() {
                let _ = cx.update(|cx| picture(&images, &path, is_dir, cx));
            }
        })
        .detach();
    }
}

/// The item's thumbnail, or its icon as big as a dragged row's: what has come already, the rest is asked for.
#[cfg(windows)]
fn picture(images: &Entity<ImageCache>, path: &Path, is_dir: Option<bool>, cx: &mut App) -> Option<std::sync::Arc<gpui::RenderImage>> {
    use crate::image_cache::ui_px;
    use crate::shell::desktop::drag_picture::{HELD_MOST, HELD_ROW};
    let (dir, name) = (path.parent()?, path.file_name()?.to_string_lossy());
    let kind = if is_dir == Some(true) { rf_core::EntryKind::Dir } else { rf_core::EntryKind::File };
    // (no time and no attributes: the disk is not asked for them here. That a file is online only is seen by the worker, which never
    // downloads one)
    let e = rf_core::Entry::new(&name, kind, 0, 0, 0, 0);
    let thumbs = cx.global::<crate::settings::Settings>().thumbnails_for(false);
    let in_archive = crate::archive_view::is_browsable_path_by_name(dir);
    images.update(cx, |c, cx| {
        let photo = if thumbs { c.own_thumbnail(dir, &e, ui_px(HELD_MOST as u32), cx) } else { None };
        photo.or_else(|| match is_dir? {
            true if !in_archive => c.found_folder_icon(dir, &e, ui_px(HELD_ROW), cx),
            _ => c.icon_sized(dir, &e, ui_px(HELD_ROW), cx),
        })
    })
}
