//! A frame of an image sequence in the pane plays the sequence (`crate::sequence`): the player's picture takes the thumbnail's place
//! while there is one, and its strip stands under the box.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::*;
use rf_core::Entry;
use rf_core::previewpane::PictureSource;

use super::Preview;
use super::histogram::Histogram;
use crate::sequence::player::{Options, Player, PlayerEvent};
use crate::sequence::{bar, reader};

/// Arrow keys held in the list pass by many files: the folder is looked through only when the selection rests.
const REST: Duration = Duration::from_millis(180);

pub(super) struct Film {
    path: PathBuf,
    /// `None` while it is not known yet, and for a file that is no frame.
    player: Option<Entity<Player>>,
    /// The longer side its pictures are made in.
    side: u32,
    _look: Task<()>,
}

/// The height the strip takes in a layout made of numbers, its gap included.
pub(super) const STRIP: f32 = bar::HEIGHT + 8.;

impl Preview {
    /// Looks for the sequence of the file on show; `side` is how large its picture is drawn, in the screen's pixels.
    pub(super) fn look_for_film(&mut self, path: &Path, e: &Entry, side: u32, cx: &mut Context<Self>) {
        if self.film.as_ref().is_some_and(|f| f.path == path) {
            if let Some(f) = &mut self.film {
                f.side = side;
                if let Some(player) = f.player.clone() {
                    player.update(cx, |p, cx| p.set_shape(shape(side), cx));
                }
            }
            return;
        }
        self.film = None;
        if e.is_dir() || self.in_archive || rf_win::sftp::is_sftp(path) || !rf_core::frames::may_be_frame(&e.name) {
            return;
        }
        let file = path.to_path_buf();
        let look = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REST).await;
            let wanted = file.clone();
            let Some(line) = cx.background_spawn(async move { reader::find(&wanted) }).await else { return };
            let _ = this.update(cx, |pv, cx| {
                let Some(film) = pv.film.as_mut().filter(|f| f.path == file) else { return };
                let Some(name) = file.file_name().and_then(|n| n.to_str()) else { return };
                let settings = cx.global::<crate::settings::Settings>();
                let options = Options { fps: settings.preview_sequence_fps, end: settings.preview_sequence_end, every_frame: settings.preview_sequence_every_frame };
                let play = settings.preview_autoplay_sequences;
                let player = cx.new(|cx| Player::new(line, name, shape(film.side), reader::PANE_BUDGET, options, cx));
                cx.observe(&player, |_, _, cx| cx.notify()).detach();
                cx.subscribe(&player, |_, _, event, cx| {
                    if let PlayerEvent::Options(o) = event {
                        let o = *o;
                        crate::settings::update(cx, move |s| {
                            (s.preview_sequence_fps, s.preview_sequence_end, s.preview_sequence_every_frame) = (o.fps, o.end, o.every_frame);
                        });
                    }
                })
                .detach();
                if play {
                    player.update(cx, |p, cx| p.play(cx));
                }
                film.player = Some(player);
                cx.notify();
            });
        });
        self.film = Some(Film { path: path.to_path_buf(), player: None, side, _look: look });
    }

    /// The pane was closed: its film's pictures leave the memory. (Not when a menu or a dialog covers the pane: the film goes on
    /// where it was once that closes.) Opened again, the pane looks for the film as for a file selected anew.
    pub(crate) fn let_film_go(&mut self) {
        // (nothing looks for a film while a view of layers is on show)
        (self.film, self.exr) = (None, None);
    }

    /// The film's picture takes the place of the layers of the EXR file on show (`Preview::own_layers`), which are that one file's.
    pub(super) fn film_covers_layers(&self, cx: &App) -> bool {
        let Some(film) = &self.film else { return false };
        let Some(player) = film.player.as_ref().map(|p| p.read(cx)) else { return false };
        player.shot().is_some() && covers(player.moving(), player.path().as_deref(), &film.path)
    }

    /// The player's picture for the file on show, once it has been played or stepped through.
    pub(super) fn film_picture(&self, cx: &App) -> Option<Arc<RenderImage>> {
        self.film.as_ref()?.player.as_ref()?.read(cx).shot().map(|s| s.image.clone())
    }

    /// The histogram of the frame the film stands at. While it moves there is none: it would be that of another frame, or flicker.
    pub(super) fn film_histogram(&mut self, im: &Arc<RenderImage>, cx: &mut Context<Self>) {
        let stands = self.film.as_ref().and_then(|f| f.player.as_ref()).is_some_and(|p| !p.read(cx).moving());
        if stands && cx.global::<crate::settings::Settings>().preview_histogram {
            Histogram::request(&mut self.histogram, im, PictureSource::File, cx);
        } else {
            self.histogram = None;
        }
    }

    pub(super) fn has_film(&self) -> bool {
        self.film.as_ref().is_some_and(|f| f.player.is_some())
    }

    pub(super) fn film_bar(&self, light: bool, width: f32, cx: &mut Context<Self>) -> Option<AnyElement> {
        let player = self.film.as_ref()?.player.clone()?;
        let pictures = cx.global::<crate::settings::Settings>().preview_sequence_pictures;
        Some(bar::bar(&player, light, width, pictures, cx))
    }
}

fn shape(side: u32) -> reader::Shape {
    reader::Shape { max_side: side, turned: 0, inverted: false }
}

/// The film runs, or it was left at another frame than the file on show (`None`: at a missing one).
fn covers(moving: bool, stands_at: Option<&Path>, on_show: &Path) -> bool {
    moving || stands_at != Some(on_show)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::covers;

    /// The strip counted the frames of an EXR film with layers, and the picture over it stayed the first one's.
    #[test]
    fn a_film_covers_the_layers_until_it_stands_at_their_frame() {
        let (on_show, other) = (Path::new(r"C:\shot\a.1001.exr"), Path::new(r"C:\shot\a.1008.exr"));
        assert!(covers(true, Some(other), on_show) && covers(true, Some(on_show), on_show), "it runs");
        assert!(covers(false, Some(other), on_show), "left at another frame");
        assert!(covers(false, None, on_show), "left at a missing frame");
        assert!(!covers(false, Some(on_show), on_show), "the layers are of this very frame");
    }
}
