//! The layers and the channels of a film: the bar under the picture, Page Up and Page Down and the keys of the channels choose what the
//! player plays, and the film goes on meanwhile.

use gpui::*;
use rf_win::look::frame::{self, Pass};

use super::ImageView;
use super::layers::Layers;
use crate::look::config::LookSettings;
use crate::sequence::player::Player;
use crate::sequence::reader::Shot;
use crate::settings::LookSequenceOpen;

/// In a film whose frames do not all have the chosen layer, the first of so many that has it says what is black and what is white in it.
const TRIED: usize = 4;

impl ImageView {
    /// The place in the bar of the layer on show.
    pub(super) fn layer_place(&self) -> usize {
        self.layers.as_ref().map_or(0, Layers::place)
    }

    /// Whether a picture of the player is of the layer and the channel that were asked for.
    pub(super) fn is_as_asked(&self, shot: &Shot) -> bool {
        shot.pass.as_deref() == self.film_pass.as_ref() && shot.channel == self.channel_on().map(|(channel, _)| channel)
    }

    /// The picture turned out to be a frame of a film, perhaps after another layer was chosen.
    pub(super) fn film_found(&mut self, cx: &mut Context<Self>) {
        self.opens = true;
        if self.layer_place() > 0 || self.layer().is_some_and(|l| l.needs_range()) {
            self.choose_pass(cx);
        } else {
            self.play_pass(None, cx);
        }
    }

    /// In the preview pane, which has found the film, plays it and draws its strip: its pictures stand here, over the bar of the layers.
    pub(crate) fn play_in_pane(&mut self, player: &Entity<Player>, cx: &mut Context<Self>) {
        if self.player.as_ref() == Some(player) {
            return;
        }
        self.follow(player.clone(), cx);
        let p = player.read(cx);
        // (it may run already, or stand at another frame)
        let elsewhere = !p.moving() && p.path().as_ref() != Some(&self.path);
        if self.layer_place() > 0 || self.layer().is_some_and(|l| l.needs_range()) {
            self.choose_pass(cx);
        } else if elsewhere {
            self.load_whole_frame(cx);
        }
        cx.notify();
    }

    /// The film goes on with the layer on show.
    ///
    /// WHY its range is found first: numbers that are no light (a depth, a position) are stretched between the darkest and the brightest,
    /// and with other ones in every frame the film would flicker. So the frame at which the layer is chosen decides for all of them.
    pub(super) fn choose_pass(&mut self, cx: &mut Context<Self>) {
        (self.choosing, self.whole_frame) = (None, None);
        let (Some(player), Some(layer)) = (&self.player, self.layer()) else { return };
        let name = layer.name.clone();
        let range = self.ranges.get(&name).copied();
        if !layer.needs_range() {
            let pass = (self.layer_place() > 0).then_some(Pass { layer: name, range: None });
            return self.play_pass(pass, cx);
        }
        if range.is_some() {
            return self.play_pass(Some(Pass { layer: name, range }), cx);
        }
        let p = player.read(cx);
        let n = p.line().len();
        let files: Vec<_> = (0..n).filter_map(|d| p.line().path_at((p.slot() + d) % n)).take(TRIED).collect();
        let (side, wanted) = (if self.player_side > 0. { self.player_side as u32 } else { 1920 }, name.clone());
        let look = cx.background_spawn(async move { files.iter().find_map(|f| frame::range(f, &wanted, side).ok()) });
        self.choosing = Some(cx.spawn(async move |this, cx| {
            let range = look.await;
            let _ = this.update(cx, |v, cx| {
                v.choosing = None;
                if let Some(range) = range {
                    v.ranges.insert(name.clone(), range);
                }
                v.play_pass(Some(Pass { layer: name, range }), cx);
            });
        }));
    }

    fn play_pass(&mut self, pass: Option<Pass>, cx: &mut Context<Self>) {
        let Some(player) = self.player.clone() else { return };
        self.film_pass = pass.clone();
        let channel = self.channel_on().map(|(channel, _)| channel);
        player.update(cx, |p, cx| p.set_pass(pass, channel, cx));
        if std::mem::take(&mut self.opens) {
            let open = cx.global::<LookSettings>().look_sequence_open;
            player.update(cx, |p, cx| match open {
                LookSequenceOpen::Play if p.line().surely_film() => p.play_soon(false, cx),
                LookSequenceOpen::Show | LookSequenceOpen::Play => p.get_ready(cx),
                LookSequenceOpen::PlayFromStart => p.play_soon(true, cx),
            });
            // (the finished picture is being loaded as that of any other file)
            if self.film_pass.is_none() {
                return;
            }
        }
        if !player.read(cx).moving() {
            self.load_whole_frame(cx);
        }
    }
}
