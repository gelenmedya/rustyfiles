//! The layers of an EXR file (light passes, depth, normals, masks) in a bar under its picture: a small picture of each with its name, and
//! a last tile that opens them all. The bar stands below the picture, never on it, and a file with one layer has none.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures::StreamExt as _;
use gpui::*;
use rf_ui::{FluentBuilder as _, h_flex, v_flex};
use rf_win::look::exr;

use super::{ImageView, State, ready, render_image_owned};
use crate::sequence::timeline::Stamp;
use crate::t;

const PAD: f32 = 6.;
const GAP: f32 = 4.;
/// The line around a small picture (`border_2`).
const FRAME: f32 = 2.;
/// Below this height of the window (or of the preview pane) the bar is a lower one: the full one would take over a quarter of it.
const LOW_BELOW: f32 = 400.;
/// A layer that is not there after this long is said to be loading. Most are there sooner, and nothing flashes up.
const SLOW: Duration = Duration::from_millis(300);
/// The small pictures of another frame of a film are not begun before the film has stood at it for this long.
const RESTS: Duration = Duration::from_millis(600);
/// The longest side a small picture is read at: the tile's, on a screen at 200 %.
const THUMB_SIDE: u32 = 240;

/// How large a layer's tile is.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Tile {
    wide: f32,
    high: f32,
    name: f32,
}

impl Tile {
    /// `dims` is the picture's size: the tiles have its shape, within reason.
    fn new(low: bool, dims: Option<(f32, f32)>) -> Tile {
        let (high, name) = if low { (34., 16.) } else { (66., 20.) };
        let shape = dims.map_or(16. / 9., |(w, h)| w / h.max(1.)).clamp(1., 2.4);
        Tile { wide: (high * shape).round().max(76.), high, name }
    }

    fn bar(self) -> f32 {
        PAD * 2. + self.high + GAP + self.name
    }

    /// How large a picture of this size stands in the tile: whole, whatever the tile's shape. (`img` in a box of a set size keeps its own
    /// shape instead and is cut off, so its size is worked out here.)
    fn picture(self, w: f32, h: f32) -> (f32, f32) {
        let (wide, high) = (self.wide - FRAME * 2., self.high - FRAME * 2.);
        let k = (wide / w.max(1.)).min(high / h.max(1.));
        (w * k, h * k)
    }
}

/// How many places a bar this wide has, and how wide each of them is. When not all layers fit, the last place is the tile that opens them
/// all, as wide as the others: together they fill the row to its end. To let one more in, they may be a little narrower than `tile`.
fn places(count: usize, width: f32, tile: f32) -> (usize, f32) {
    let row = width - PAD * 2. + GAP;
    let n = ((row / ((tile * 0.9).max(70.) + GAP)).floor() as usize).max(2);
    let each = |n: usize| (row / n as f32 - GAP).max(1.);
    if count <= n { (count, each(count).min(tile)) } else { (n, each(n)) }
}

/// Which layers have their tile in so many places. The finished picture (the first layer) keeps its place, so that it is always one click
/// away; of the others the bar shows those from `first` on, and moves only when the layer on show would not be among them.
fn in_bar(count: usize, shown: usize, first: &mut usize, places: usize) -> Vec<usize> {
    if count <= places {
        return (0..count).collect();
    }
    let others = places.saturating_sub(2);
    if others == 0 {
        return vec![shown];
    }
    *first = (*first).clamp(1, count - others);
    if shown > 0 {
        *first = (*first).min(shown).max((shown + 1).saturating_sub(others));
    }
    std::iter::once(0).chain(*first..*first + others).collect()
}

/// What a layer holds, as far as its name and channels tell: the headings among which all the layers stand. A wrong guess only puts a layer
/// under another heading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    Colour,
    Light,
    Data,
    Masks,
    Other,
}

impl Group {
    const ALL: [Group; 5] = [Group::Colour, Group::Light, Group::Data, Group::Masks, Group::Other];

    fn of(name: &str, channels: &str) -> Group {
        const FINISHED: &[&str] = &["combined", "rgba", "beauty", "rgb", "c", "ci", "color", "image", "main"];
        const DATA: &[&str] = &["depth", "normal", "position", "motion", "velocity", "vector", "mist"];
        const LIGHT: &[&str] = &[
            "diff", "gloss", "spec", "refl", "refr", "trans", "emi", "vol", "sss", "subsurface", "coat", "sheen", "direct", "light", "lgt", "shadow",
            "ambient", "occlusion", "env", "albedo",
        ];
        let name = name.to_ascii_lowercase();
        let base = name.rsplit('.').next().unwrap_or(&name);
        let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
        if name.contains("crypto") || name.contains("mask") || name.contains("matte") {
            Group::Masks
        } else if matches!(channels.to_ascii_lowercase().as_str(), "z" | "xy" | "xyz" | "xyzw" | "uv" | "uva" | "rg") || has(DATA) || matches!(base, "n" | "p" | "uv" | "st") {
            Group::Data
        } else if FINISHED.contains(&base) {
            Group::Colour
        } else if has(LIGHT) || matches!(base, "ao" | "gi") {
            Group::Light
        } else if !matches!(channels, "RGB" | "RGBA" | "Y") {
            Group::Masks
        } else {
            Group::Other
        }
    }

    fn label(self) -> &'static str {
        match self {
            Group::Colour => t!("Renk"),
            Group::Light => t!("Işık"),
            Group::Data => t!("Veri"),
            Group::Masks => t!("Maskeler"),
            Group::Other => t!("Diğerleri"),
        }
    }
}

/// The names as they stand in the bar: what all but the first have in common before them ("beauty_") is left out, as it would push out
/// of a tile the part that tells them apart. The first is the finished picture, which has a name of its own.
fn short_names(names: &[&str]) -> Vec<SharedString> {
    let rest = names.get(1..).unwrap_or_default();
    let common = match rest {
        [a, others @ ..] if !others.is_empty() => others.iter().fold(*a, |a, b| {
            let same = a.char_indices().zip(b.chars()).find(|((_, x), y)| x != y).map_or(a.len().min(b.len()), |((i, _), _)| i);
            &a[..same]
        }),
        _ => "",
    };
    // (whole words only: "diffuse" and "direct" keep their "di")
    let cut = common.rfind(['_', '.', '-', ' ']).map_or(0, |i| i + 1);
    let cut = if rest.iter().all(|n| n.len() > cut) { cut } else { 0 };
    names.iter().enumerate().map(|(i, n)| SharedString::from(if i == 0 { n.to_string() } else { n[cut..].to_owned() })).collect()
}

pub(super) struct Layers {
    list: Vec<exr::Layer>,
    /// See [`short_names`].
    short: Vec<SharedString>,
    shown: usize,
    /// The one that was on show before the depth: the key of the depth goes back to it.
    before_depth: usize,
    /// The first one in the bar after the finished picture (see [`in_bar`]).
    first: usize,
    /// All of them are open over the picture.
    all: bool,
    thumbs: Vec<Option<Arc<RenderImage>>>,
    /// The file they are of, and its state when that is known (a frame of a film).
    thumbs_of: Option<(PathBuf, Option<Stamp>)>,
    /// They are not the first ones: those of another frame are taking their place.
    thumbs_again: bool,
    /// Set when the layer being read is no longer wanted.
    cancel: Arc<AtomicBool>,
    reading: Option<Task<()>>,
    /// Runs from the first layer asked for until one is on the screen; after [`SLOW`] it sets `slow`.
    waiting: Option<Task<()>>,
    /// The layer takes long enough to say so: until it is there, the one before stands under its tile.
    slow: bool,
    /// Set when nobody will look at the small pictures any more.
    stop: Arc<AtomicBool>,
    thumbs_task: Option<Task<()>>,
}

impl Drop for Layers {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Layers {
    /// `None` for a file with a single layer: there is nothing to choose.
    pub(super) fn new(list: Vec<exr::Layer>) -> Option<Layers> {
        (list.len() > 1).then(|| Layers {
            shown: 0,
            before_depth: 0,
            first: 0,
            all: false,
            thumbs: vec![None; list.len()],
            thumbs_of: None,
            thumbs_again: false,
            short: short_names(&list.iter().map(|l| l.name.as_str()).collect::<Vec<_>>()),
            cancel: Arc::default(),
            reading: None,
            waiting: None,
            slow: false,
            stop: Arc::default(),
            thumbs_task: None,
            list,
        })
    }

    /// The bar's height in a window (or a pane) this high.
    pub(super) fn bar_height(room: f32) -> f32 {
        Tile::new(room < LOW_BELOW, None).bar()
    }

    pub(super) fn on_show(&self) -> &exr::Layer {
        &self.list[self.shown]
    }

    /// Its place in the bar; the finished picture is the first.
    pub(super) fn place(&self) -> usize {
        self.shown
    }

    /// Whether another layer than the one the file opened with was asked for.
    pub(super) fn chosen(&self) -> bool {
        self.reading.is_some()
    }

    /// Whether to say that the layer is still being read.
    pub(super) fn slow(&self) -> bool {
        self.slow
    }

    pub(super) fn take_pictures(&mut self) -> impl Iterator<Item = Arc<RenderImage>> + '_ {
        self.thumbs.iter_mut().filter_map(Option::take)
    }
}

/// The layers of a file for the preview pane, off the interface thread. `None` when there is nothing to choose from, or when the file lies
/// in a slow place: the pane shows whatever is selected, and the small pictures need the whole file.
pub(crate) fn open_layers(path: &Path) -> Option<exr::Layers> {
    if rf_win::drives::slow_to_read(path) {
        return None;
    }
    exr::layers(path).ok().filter(|l| l.list.len() > 1)
}

/// The picture with its layers under it, for the preview pane.
pub(crate) fn pane_view(path: PathBuf, layers: exr::Layers, bg: Hsla, cx: &mut App) -> Entity<ImageView> {
    let active = Rc::new(Cell::new(true));
    cx.new(|cx| ImageView::new(path, Some(layers.size), Layers::new(layers.list), Some(bg), false, active, cx))
}

impl ImageView {
    /// Whether the pane can show this instead of the thumbnail it has: there is a picture by now, or the reason why there is none. Until
    /// it is drawn once, `room` is the size it takes the pane's box to have.
    pub(crate) fn takes_over(&mut self, room: (f32, f32)) -> bool {
        if let Some((size, _)) = &mut self.pane && *size == (0.0, 0.0) {
            *size = room;
        }
        !self.nothing_yet()
    }

    /// Learns how large the pane's box is; the picture is fitted into it by hand, as in the window.
    pub(super) fn measure_pane(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        self.pane?;
        let me = cx.entity().downgrade();
        Some(
            canvas(
                move |bounds, _, cx| {
                    let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                    let _ = me.update(cx, |v, cx| {
                        if let Some((known, _)) = &mut v.pane && *known != size {
                            *known = size;
                            cx.notify();
                        }
                    });
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        )
    }

    pub(super) fn show_layer(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(l) = &mut self.layers else { return };
        l.all = false;
        cx.notify();
        // (one that could not be read may be tried again)
        let there = i == l.shown && !matches!(self.state, State::Failed(_));
        if there || i >= l.list.len() {
            return;
        }
        if l.list[i].is_depth() && !l.on_show().is_depth() {
            l.before_depth = l.shown;
        }
        l.shown = i;
        l.cancel.store(true, Ordering::Relaxed);
        l.cancel = Arc::default();
        let (path, name, cancel) = (self.path.clone(), l.list[i].name.clone(), l.cancel.clone());
        let given_up = cancel.clone();
        // (counted from the first of several quick clicks, and once said it stays for all of them)
        if l.waiting.is_none() {
            l.waiting = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SLOW).await;
                let _ = this.update(cx, |v, cx| {
                    if let Some(l) = &mut v.layers {
                        l.slow = true;
                        cx.notify();
                    }
                });
            }));
        }
        let max_side = if self.pane.is_some() { super::PANE_SIDE } else { super::MAX_SIDE };
        // (the layer before stays on the screen until this one is there, but it is not what a copy asked for now should take)
        self.state = State::Loading;
        if self.player.is_some() {
            l.reading = None;
            return self.choose_pass(cx);
        }
        let read = cx.background_spawn(async move {
            // (the way the file was opened, so that a layer looks the same when it is chosen again)
            rf_win::look::decode::exr_picture(&path, Some(&name), max_side, Some(&cancel)).map(ready)
        });
        l.reading = Some(cx.spawn(async move |this, cx| {
            let r = match read.await {
                Ok(d) => Ok(Self::turn_like_view(&this, d, cx).await),
                e => e,
            };
            let _ = this.update(cx, |v, cx| {
                if given_up.load(Ordering::Relaxed) {
                    return;
                }
                if r.is_err() {
                    // (the layer before must not stand there under this one's name)
                    for img in v.frame.take().into_iter().chain(v.thumb.take()) {
                        cx.drop_image(img, None);
                    }
                }
                v.loaded(r, None, cx);
            });
        }));
    }

    /// Ends the waiting for a layer, once nothing of it is still to come: a channel or a turn is drawn after the reading.
    pub(super) fn layer_drawn(&mut self) {
        let busy = matches!(self.state, State::Loading) || self.redraw_task.is_some() || self.channels.busy();
        if let Some(l) = self.layers.as_mut().filter(|_| !busy) {
            (l.waiting, l.slow) = (None, false);
        }
    }

    /// Page Up and Page Down go through the layers, as in Nuke's viewer; after the last comes the first.
    pub(super) fn step_layer(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let Some(l) = &self.layers {
            let n = l.list.len();
            self.show_layer((l.shown + if forward { 1 } else { n - 1 }) % n, cx);
        }
    }

    /// To the depth, and from it back to the layer before; false when the file has none.
    pub(super) fn toggle_depth(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(l) = &self.layers else { return self.channels.only.as_ref().is_some_and(exr::Layer::is_depth) };
        let to = if l.on_show().is_depth() { Some(l.before_depth) } else { l.list.iter().position(exr::Layer::is_depth) };
        to.map(|i| self.show_layer(i, cx)).is_some()
    }

    /// Closes the view of all layers; false when it was not open.
    pub(super) fn close_all_layers(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.layers.as_mut().is_some_and(|l| std::mem::take(&mut l.all));
        if open {
            cx.notify();
        }
        open
    }

    /// The small pictures, made once the picture itself is there: it is what the user waits for. A film has those of the frame it stands
    /// at; while it runs the ones before stay.
    pub(super) fn make_layer_thumbs(&mut self, cx: &mut Context<Self>) {
        let moving = self.player.as_ref().is_some_and(|p| p.read(cx).moving());
        let Some(l) = self.layers.as_mut() else { return };
        // (that a picture is a frame of a film turns out later, and its state with it)
        let same = l.thumbs_of.as_ref().is_some_and(|(path, stamp)| *path == self.path && stamp.zip(self.stamp).is_none_or(|(a, b)| a == b));
        let again = l.thumbs.iter().any(Option::is_some);
        if same || (moving && again) {
            return;
        }
        l.stop.store(true, Ordering::Relaxed);
        l.stop = Arc::default();
        (l.thumbs_of, l.thumbs_again) = (Some((self.path.clone(), self.stamp)), again);
        let (path, stop): (PathBuf, _) = (self.path.clone(), l.stop.clone());
        let names: Vec<String> = l.list.iter().map(|l| l.name.clone()).collect();
        let rest = cx.background_executor().timer(if again { RESTS } else { Duration::ZERO });
        let (send, mut made) = futures::channel::mpsc::unbounded();
        let work = cx.background_spawn(async move {
            rest.await;
            // (half the threads of a picture: a layer chosen meanwhile must not wait for them; nor must a film that runs already)
            let threads = if moving { 1 } else { exr::threads().div_ceil(2) };
            // (another frame may have its layers in another order, or not all of them)
            let places: Vec<Option<usize>> = if again {
                exr::layers(&path).map_or_else(|_| vec![], |l| l.list.iter().map(|l| names.iter().position(|n| *n == l.name)).collect())
            } else {
                (0..names.len()).map(Some).collect()
            };
            for i in (0..names.len()).filter(|i| !places.contains(&Some(*i))) {
                let _ = send.unbounded_send((i, None));
            }
            let r = exr::thumbnails(&path, THUMB_SIDE, threads, Some(&stop), |i, b| {
                if let Some(place) = places.get(i).copied().flatten() {
                    let _ = send.unbounded_send((place, render_image_owned(b)));
                }
            });
            if let Err(e) = r && !e.is::<exr::Cancelled>() {
                log::warn!("exr layers {}: {e:#}", path.display());
            }
        });
        l.thumbs_task = Some(cx.spawn(async move |this, cx| {
            while let Some((i, img)) = made.next().await {
                let there = this.update(cx, |v, cx| {
                    if let Some(place) = v.layers.as_mut().and_then(|l| l.thumbs.get_mut(i)) {
                        if let Some(old) = std::mem::replace(place, img) {
                            cx.drop_image(old, None);
                        }
                        cx.notify();
                    }
                });
                if there.is_err() {
                    break;
                }
            }
            work.await;
            let _ = this.update(cx, |v, _| v.layers.as_mut().and_then(|l| l.thumbs_task.take()));
        }));
    }

    /// The film runs: its frames need the disk and the processor. (The first small pictures of all are made nevertheless: without them
    /// the bar would be empty for as long as it runs.)
    pub(super) fn leave_thumbs(&mut self) {
        if let Some(l) = self.layers.as_mut().filter(|l| l.thumbs_task.is_some() && l.thumbs_again) {
            l.stop.store(true, Ordering::Relaxed);
            (l.stop, l.thumbs_task, l.thumbs_of) = (Arc::default(), None, None);
        }
    }

    fn layer_tile(&self, i: usize, tile: Tile, accent: (Hsla, Hsla), fg: Hsla, in_grid: bool, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let l = self.layers.as_ref()?;
        let layer = l.list.get(i)?;
        // (a layer that could not be read is not on show: the picture's place says so)
        // (of a film the frames after it may have it)
        let on = i == l.shown && (self.player.is_some() || !matches!(self.state, State::Failed(_)));
        // (the channel that is on, or for a moment that there is no such one)
        let channel = if on && !in_grid { self.channel_on().map(|(_, name)| name) } else { None };
        let name = match self.channel_note().filter(|_| on) {
            _ if in_grid => full_name(layer.name.clone().into(), tile),
            Some(note) => layer_name(note, tile),
            None if channel.is_some() => layer_name(l.short[i].clone(), tile).flex_1().min_w_0(),
            None => layer_name(l.short[i].clone(), tile),
        };
        let name = h_flex()
            .w_full()
            .rounded(px(3.))
            .when(on, |d| d.bg(accent.0).text_color(accent.1))
            .child(name)
            .children(channel.map(|c| div().flex_shrink_0().px_1().rounded(px(3.)).bg(accent.1).text_color(accent.0).text_xs().font_weight(FontWeight::BOLD).mr(px(2.)).child(c)));
        let mut tip = format!("{}  ·  {}", layer.name, layer.channels);
        if self.pane.is_none() {
            // (in the pane these keys are the list's)
            tip = format!("{tip}\n{}\n{}", t!("Page Up / Page Down: önceki / sonraki katman"), t!("R, G, B, A: tek kanal; Z: derinlik; aynı tuşla geri"));
        }
        Some(
            v_flex()
                .id((if in_grid { "look-layer-all" } else { "look-layer" }, i))
                .flex_shrink_0()
                .w(px(tile.wide))
                .gap(px(GAP))
                .cursor_pointer()
                .child(
                    div()
                        .w_full()
                        .h(px(tile.high))
                        .rounded(px(3.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .overflow_hidden()
                        .bg(black())
                        .border_2()
                        .border_color(if on { accent.0 } else { fg.opacity(0.16) })
                        .when(!on, |d| d.hover(|d| d.border_color(fg.opacity(0.5))))
                        .children(l.thumbs.get(i).cloned().flatten().map(|t| {
                            let size = t.size(0);
                            let (w, h) = tile.picture(i32::from(size.width) as f32, i32::from(size.height) as f32);
                            img(t).flex_shrink_0().w(px(w)).h(px(h))
                        })),
                )
                .child(name)
                .tooltip(move |_, cx| rf_ui::tooltip::text(&tip, cx))
                .on_click(cx.listener(move |v, _, _, cx| v.show_layer(i, cx))),
        )
    }

    /// The bar, for a window (or a pane) of this size. `None`: the file has no layers to choose from.
    pub(super) fn layer_bar(&mut self, area: (f32, f32), colors: (Hsla, Hsla), accent: (Hsla, Hsla), cx: &mut Context<Self>) -> Option<Div> {
        let (bg, fg) = colors;
        let dims = self.dims;
        let l = self.layers.as_mut()?;
        let mut tile = Tile::new(area.1 < LOW_BELOW, dims);
        let count = l.list.len();
        let (places, wide) = places(count, area.0, tile.wide);
        tile.wide = wide;
        let tiles = in_bar(count, l.shown, &mut l.first, places);
        let n = tiles.len();
        let all = l.all;
        let more = (n < count).then(|| {
            let (top, name) = if all { ("×".to_owned(), t!("Kapat")) } else { (format!("+{}", count - n), t!("daha fazla")) };
            let tip = format!("{} ({count})", t!("Tüm katmanlar"));
            v_flex()
                .id("look-layers-more")
                .flex_shrink_0()
                .w(px(tile.wide))
                .gap(px(GAP))
                .cursor_pointer()
                .child(
                    div()
                        .w_full()
                        .h(px(tile.high))
                        .rounded(px(3.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(fg.opacity(0.08))
                        .hover(|d| d.bg(fg.opacity(0.16)))
                        .border_1()
                        .border_color(fg.opacity(0.16))
                        .child(top),
                )
                .child(layer_name(name.into(), tile))
                .tooltip(move |_, cx| rf_ui::tooltip::text(&tip, cx))
                .on_click(cx.listener(|v, _, _, cx| {
                    if let Some(l) = &mut v.layers {
                        l.all = !l.all;
                        cx.notify();
                    }
                }))
        });
        Some(
            h_flex()
                .flex_shrink_0()
                .w_full()
                .h(px(tile.bar()))
                .items_start()
                .p(px(PAD))
                .gap(px(GAP))
                .overflow_hidden()
                .bg(bg)
                .text_color(fg)
                .children(tiles.into_iter().filter_map(|i| self.layer_tile(i, tile, accent, fg, false, cx)).collect::<Vec<_>>())
                .children(more),
        )
    }

    /// All the layers at once, over the picture.
    pub(super) fn all_layers(&mut self, colors: (Hsla, Hsla), accent: (Hsla, Hsla), cx: &mut Context<Self>) -> Option<Div> {
        let (bg, fg) = colors;
        let l = self.layers.as_ref().filter(|l| l.all)?;
        let tile = Tile::new(self.pane.is_some_and(|((_, h), _)| h < LOW_BELOW), self.dims);
        let groups: Vec<Group> = l.list.iter().map(|l| Group::of(&l.name, &l.channels)).collect();
        let mut parts = Vec::new();
        for group in Group::ALL {
            let tiles: Vec<_> = (0..groups.len()).filter(|&i| groups[i] == group).filter_map(|i| self.layer_tile(i, tile, accent, fg, true, cx)).collect();
            if !tiles.is_empty() {
                parts.push(
                    v_flex()
                        .gap(px(GAP))
                        .child(div().text_xs().opacity(0.7).child(group.label()))
                        .child(h_flex().flex_wrap().items_start().gap(px(GAP * 2.)).children(tiles)),
                );
            }
        }
        // (the strip at the top is left free: the window's own bar lies there, and it comes when the pointer reaches the window itself)
        let strip = if self.pane.is_some() { px(0.) } else { crate::theme::TITLEBAR_H };
        Some(
            div()
                .absolute()
                .inset_0()
                .bg(bg)
                .text_color(fg)
                // (the wheel and a press are not for the picture behind, in the strip neither)
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .id("look-layers-all")
                        .absolute()
                        .inset_0()
                        .top(strip)
                        .occlude()
                        .overflow_y_scroll()
                        .p(px(PAD))
                        .child(v_flex().gap(px(GAP * 3.)).children(parts)),
                ),
        )
    }
}

/// The whole name, on two lines when it needs them: over the picture there is room for it. (What does not fit there either is in the tooltip.)
fn full_name(name: SharedString, tile: Tile) -> Div {
    div().w_full().line_height(px(tile.name * 0.8)).rounded(px(3.)).px_1().py(px(tile.name * 0.1)).text_xs().text_center().line_clamp(2).text_ellipsis().child(name)
}

/// (cut in the middle: a studio's names often begin alike, "beauty_depth_key" and "beauty_depth_rim")
fn layer_name(name: SharedString, tile: Tile) -> Div {
    div().w_full().h(px(tile.name)).line_height(px(tile.name)).rounded(px(3.)).px_1().text_xs().text_center().truncate().text_ellipsis_middle().child(name)
}

#[cfg(test)]
mod tests {
    use super::{GAP, Group, Layers, PAD, Tile, in_bar, places, short_names};

    #[test]
    fn what_all_the_names_begin_with_is_left_out() {
        let short = |names: &[&str]| short_names(names).iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(short(&["rgba", "beauty_depth", "beauty_crypto00", "beauty_n"]), ["rgba", "depth", "crypto00", "n"]);
        assert_eq!(short(&["rgba", "diffuse", "direct"]), ["rgba", "diffuse", "direct"]);
        assert_eq!(short(&["rgba", "Diffuse Direct", "Diffuse Color"]), ["rgba", "Direct", "Color"]);
        assert_eq!(short(&["rgba", "a_b", "a_b_c"]), ["rgba", "b", "b_c"]);
        assert_eq!(short(&["rgba", "a_", "a_b"]), ["rgba", "a_", "a_b"], "nothing would be left");
        assert_eq!(short(&["rgba", "beauty_depth"]), ["rgba", "beauty_depth"], "one alone has nothing in common with others");
        assert_eq!(short(&["rgba", "światło_ą", "światło_ć"]), ["rgba", "ą", "ć"]);
    }

    #[test]
    fn the_layers_stand_under_the_heading_their_name_tells() {
        for (name, channels, group) in [
            ("Combined", "RGBA", Group::Colour),
            ("rgba", "RGB", Group::Colour),
            ("Diffuse Direct", "RGB", Group::Light),
            ("beauty.spec_key", "RGB", Group::Light),
            ("Depth", "Z", Group::Data),
            ("Normal", "XYZ", Group::Data),
            ("N", "RGB", Group::Data),
            ("Vector", "XYZW", Group::Data),
            ("CryptoObject00", "RGBA", Group::Masks),
            ("id", "red_car", Group::Masks),
            ("hero", "A", Group::Masks),
            ("my_pass_v2", "RGB", Group::Other),
        ] {
            assert_eq!(Group::of(name, channels), group, "{name} {channels}");
        }
    }

    #[test]
    fn the_layer_on_show_and_the_finished_picture_always_have_their_tiles() {
        let bar = |count, shown, first: usize, places| {
            let mut first = first;
            in_bar(count, shown, &mut first, places)
        };
        // all fit: no tile for the rest
        assert_eq!(bar(3, 2, 0, 4), [0, 1, 2]);
        assert_eq!(bar(4, 0, 0, 4), [0, 1, 2, 3]);
        // four places, the last one for the rest
        assert_eq!(bar(14, 0, 0, 4), [0, 1, 2]);
        assert_eq!(bar(14, 2, 0, 4), [0, 1, 2]);
        assert_eq!(bar(14, 3, 1, 4), [0, 2, 3]);
        assert_eq!(bar(14, 13, 1, 4), [0, 12, 13]);
        assert_eq!(bar(14, 12, 12, 4), [0, 12, 13], "the bar stays while it can");
        assert_eq!(bar(14, 0, 12, 4), [0, 12, 13], "back to the finished picture and to the same layer again");
        // the window became wider
        assert_eq!(bar(14, 13, 12, 8), [0, 8, 9, 10, 11, 12, 13]);
        // next to no room: the layer on show and the rest
        assert_eq!(bar(14, 5, 0, 2), [5]);
        for places in 2..16 {
            let mut first = 0;
            for shown in (0..14).chain((0..14).rev()) {
                let tiles = in_bar(14, shown, &mut first, places);
                assert!(tiles.contains(&shown) && tiles.windows(2).all(|t| t[0] < t[1]) && tiles.iter().all(|t| *t < 14), "{places} {shown}: {tiles:?}");
                assert_eq!(tiles.len(), if places < 14 { places - 1 } else { 14 });
            }
        }
    }

    #[test]
    fn the_tiles_are_alike_and_fill_the_row() {
        for tile in [76., 117., 158.] {
            let mut before = 0;
            for width in 120..2600 {
                let width = width as f32;
                let (n, each) = places(40, width, tile);
                assert!((n as f32 * (each + GAP) - GAP + PAD * 2. - width).abs() < 0.01, "{width}: up to the right edge");
                assert!(n >= before && n - before <= 2, "{width}: a wider bar never has fewer");
                // (narrower than this only where not even two fit)
                assert!(n == 2 || each >= 70., "{width}: {each}");
                assert!(n >= 40 || width < 300. || each < tile * 1.5, "{width}: {each}");
                before = n;
            }
            // few layers keep their size instead of filling the window
            assert_eq!(places(3, 1480., tile), (3, tile));
        }
    }

    #[test]
    fn a_small_picture_is_whole_in_its_tile() {
        for low in [false, true] {
            for (w, h) in [(240., 135.), (240., 100.), (135., 240.), (240., 1.), (1., 240.)] {
                let tile = Tile { wide: 93., ..Tile::new(low, Some((w, h))) };
                let (pw, ph) = tile.picture(w, h);
                assert!(pw <= tile.wide - 3.99 && ph <= tile.high - 3.99, "{w}×{h}: {pw}×{ph}");
                assert!((pw / ph / (w / h) - 1.).abs() < 0.001, "{w}×{h}: its own shape");
            }
        }
    }

    #[test]
    fn the_bar_has_one_height_whatever_the_pictures_shape() {
        for (room, high) in [(1000., 102.), (264., 66.)] {
            assert_eq!(Layers::bar_height(room), high);
            for dims in [(1920., 1080.), (100., 4000.), (8000., 10.)] {
                assert_eq!(Tile::new(room < 400., Some(dims)).bar(), high);
            }
        }
    }
}
