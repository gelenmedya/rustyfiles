//! One channel of an EXR picture in shades of grey: R, G, B and A, the keys of Nuke's viewer, and Z (or D) for the depth. The channel is
//! made from the picture on the screen, so nothing is read again.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use gpui::*;
use rf_win::look::exr;
use rf_win::thumbs::Bgra;

use super::{ImageView, State, one_channel};
use crate::t;

/// How long a short message stays.
const NOTE: Duration = Duration::from_millis(1400);

#[derive(Default)]
pub(super) struct Channels {
    /// The layer of a file that has only one; the others are in [`super::layers::Layers`].
    pub(super) only: Option<exr::Layer>,
    /// The key of the channel asked for. It stays when another layer is chosen, as in Nuke; a layer without it is shown whole.
    wanted: Option<char>,
    picture: Option<Arc<RenderImage>>,
    making: Option<Task<()>>,
    /// Said for a moment: the channel that is on, or that there is none.
    note: Option<(SharedString, Instant)>,
    note_task: Option<Task<()>>,
}

impl Channels {
    pub(super) fn has_picture(&self) -> bool {
        self.picture.is_some()
    }

    /// Whether the picture of a channel is being made.
    pub(super) fn busy(&self) -> bool {
        self.making.is_some()
    }

    pub(super) fn take_picture(&mut self) -> Option<Arc<RenderImage>> {
        self.picture.take()
    }
}

/// One channel (0 to 3: red, green, blue, alpha) as an opaque grey picture. Light is shown as the file has it, multiplied by the alpha as in
/// a compositing program, while the picture's own colours are not. An `inverted` picture gives an inverted channel.
///
/// `file_alpha`: the alphas of the file, where they are not those of the picture. (Its colours are divided by its own alpha, so that is the
/// one that gives the light back.)
pub(super) fn channel_of(mut b: Bgra, file_alpha: Option<&[u8]>, channel: usize, inverted: bool) -> Bgra {
    if let Some(alphas) = file_alpha.filter(|a| channel == 3 && a.len() * 4 == b.data.len()) {
        b.data.as_chunks_mut::<4>().0.iter_mut().zip(alphas).for_each(|(p, a)| p[3] = *a);
    }
    let covered = covered();
    let flip = |v: u8| if inverted { 255 - v } else { v };
    for p in b.data.chunks_exact_mut(4) {
        let v = match (channel, p[3]) {
            (3, a) => a,
            (c, 255) => flip(p[2 - c]),
            (_, 0) => 0,
            (c, a) => covered[usize::from(a) << 8 | usize::from(flip(p[2 - c]))],
        };
        p[..3].fill(flip(v));
        p[3] = 255;
    }
    b
}

/// The byte of a colour (the low byte of the place) that covers so much of its pixel (the high one).
///
/// WHY a table: worked out for every pixel it takes a good part of a second for a 4K picture, and a film needs 24 of them a second.
fn covered() -> &'static [u8] {
    static TABLE: OnceLock<Vec<u8>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let light = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        let screen = |v: f32| if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1. / 2.4) - 0.055 };
        // (the nearest byte; `round` is a slow call here, see `nearest_byte` in rf-win's look/exr.rs)
        let byte = |v: u8, a: u8| (screen(light(f32::from(v) / 255.) * f32::from(a) / 255.) * 255. + 0.5f32.next_down()) as u8;
        (0..=255).flat_map(|a| (0..=255).map(move |v| byte(v, a))).collect()
    })
}

impl ImageView {
    pub(super) fn layer(&self) -> Option<&exr::Layer> {
        self.layers.as_ref().map(|l| l.on_show()).or(self.channels.only.as_ref())
    }

    /// The channel shown instead of the colours: its place in the picture and its name.
    pub(super) fn channel_on(&self) -> Option<(usize, String)> {
        self.layer()?.channel(self.channels.wanted?)
    }

    /// What is said about the channels just now.
    pub(super) fn channel_note(&self) -> Option<SharedString> {
        self.channels.note.as_ref().filter(|(_, until)| Instant::now() < *until).map(|(text, _)| text.clone())
    }

    /// The picture of the channel that is on, once it is made. (While another layer is read, the one before stays as it was.)
    pub(super) fn channel_picture(&self) -> Option<Arc<RenderImage>> {
        self.channels.picture.clone().filter(|_| self.frame.is_some() && (self.channel_on().is_some() || matches!(self.state, State::Loading)))
    }

    /// A key of the channels. False for a picture that is no EXR file: the key is not used then.
    pub(super) fn channel_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(layer) = self.layer() else { return false };
        match key {
            "r" | "g" | "b" | "a" => {
                let wanted = key.chars().next();
                if wanted.and_then(|k| layer.channel(k)).is_none() {
                    self.say(format!("{}: {}", key.to_ascii_uppercase(), t!("yok")).into(), cx);
                } else {
                    self.channels.wanted = if self.channels.wanted == wanted { None } else { wanted };
                    // (with a bar it stands beside the layer's name)
                    if self.layers.is_none() {
                        let text = self.channel_on().map_or_else(|| t!("Renk").to_owned(), |(_, name)| name);
                        self.say(text.into(), cx);
                    }
                    if let Some(player) = self.player.clone() {
                        let channel = self.channel_on().map(|(channel, _)| channel);
                        player.update(cx, |p, cx| p.set_channel(channel, cx));
                    }
                    self.make_channel(cx);
                }
            }
            "z" | "d" => {
                if !self.toggle_depth(cx) {
                    self.say(format!("Z: {}", t!("yok")).into(), cx);
                }
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    fn say(&mut self, text: SharedString, cx: &mut Context<Self>) {
        self.channels.note = Some((text, Instant::now() + NOTE));
        self.channels.note_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NOTE + Duration::from_millis(50)).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }));
    }

    /// Makes the picture of the channel that is on from the frame on the screen. The one before stays until it is there. A picture still being
    /// read asks for it itself when it is there.
    pub(super) fn make_channel(&mut self, cx: &mut Context<Self>) {
        if matches!(self.state, State::Loading) {
            return;
        }
        let (Some((channel, _)), Some(frame)) = (self.channel_on(), self.frame.clone()) else {
            self.set_channel_picture(None, cx);
            return;
        };
        let (file_alpha, inverted) = (self.file_alpha.clone(), self.frame_inverted);
        let work = cx.background_spawn(async move { one_channel(&frame, file_alpha.as_ref().map(|a| &a[..]), channel, inverted) });
        self.channels.making = Some(cx.spawn(async move |this, cx| {
            let made = work.await;
            let _ = this.update(cx, |v, cx| {
                v.set_channel_picture(made, cx);
                cx.notify();
            });
        }));
    }

    /// (one that is still being made is of the picture as it was before)
    pub(super) fn set_channel_picture(&mut self, picture: Option<Arc<RenderImage>>, cx: &mut Context<Self>) {
        self.channels.making = None;
        if let Some(old) = std::mem::replace(&mut self.channels.picture, picture) {
            cx.drop_image(old, None);
        }
        self.layer_drawn();
    }
}

#[cfg(test)]
mod tests {
    use rf_win::thumbs::Bgra;

    use super::channel_of;

    fn grey(pixels: &[[u8; 4]], channel: usize, inverted: bool) -> Vec<u8> {
        let b = channel_of(Bgra { width: pixels.len() as u32, height: 1, data: pixels.concat() }, None, channel, inverted);
        assert!(b.data.chunks_exact(4).all(|p| p[0] == p[1] && p[1] == p[2] && p[3] == 255), "grey and opaque");
        b.data.chunks_exact(4).map(|p| p[0]).collect()
    }

    #[test]
    fn a_channel_is_shown_as_the_file_has_it() {
        // (blue, green, red, alpha)
        let opaque = [[10, 20, 30, 255], [0, 128, 255, 255]];
        assert_eq!(grey(&opaque, 0, false), [30, 255]);
        assert_eq!(grey(&opaque, 1, false), [20, 128]);
        assert_eq!(grey(&opaque, 2, false), [10, 0]);
        assert_eq!(grey(&opaque, 3, false), [255, 255]);
        // half covered: half the light, which is 188 on the screen; the alpha itself is no light
        let half = [[255, 255, 255, 128], [255, 255, 255, 0]];
        assert_eq!(grey(&half, 0, false), [188, 0]);
        assert_eq!(grey(&half, 3, false), [128, 0]);
    }

    #[test]
    fn the_alpha_is_the_one_in_the_file() {
        // a glow is shown covering as much as it shines, and covers less in the file
        let glow = || Bgra { width: 2, height: 1, data: [[255, 255, 255, 128], [255, 255, 255, 40]].concat() };
        let shown = |channel, inverted| channel_of(glow(), Some(&[7, 0]), channel, inverted).data.chunks_exact(4).map(|p| p[0]).collect::<Vec<_>>();
        assert_eq!(shown(3, false), [7, 0]);
        assert_eq!(shown(3, true), [248, 255]);
        // its light is still the light in the file
        assert_eq!(shown(0, false), channel_of(glow(), None, 0, false).data.chunks_exact(4).map(|p| p[0]).collect::<Vec<_>>());
    }

    #[test]
    fn an_inverted_picture_has_inverted_channels() {
        let mut data = [[10, 20, 30, 255], [200, 100, 50, 128], [9, 9, 9, 0]].concat();
        super::super::invert_pixels(&mut data);
        let inverted: Vec<[u8; 4]> = data.as_chunks().0.to_vec();
        for channel in 0..4 {
            let plain = grey(&[[10, 20, 30, 255], [200, 100, 50, 128], [9, 9, 9, 0]], channel, false);
            assert_eq!(grey(&inverted, channel, true), plain.iter().map(|v| 255 - v).collect::<Vec<_>>());
        }
    }
}
