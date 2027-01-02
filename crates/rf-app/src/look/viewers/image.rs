//! Resim görüntüleyici: önce kabuk küçük resmi, sonra tam görüntü (arka planda çözülür);
//! tekerlekle %10 yakınlaştırma (sığdır ve %100'de yapışır), sürükle-kaydır, çift tık sığdır,
//! düzey göstergesi, saydamlıkta damalı zemin, animasyon, EXIF katmanı, kopyala, PNG kaydet,
//! renkleri ters çevir, 90° döndür (yalnız görünüm), koyu/açık zemin.

use std::cell::Cell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::*;
use rf_ui::{FluentBuilder as _, h_flex, v_flex};
use rf_win::look::decode::DecodedSource;
use rf_win::look::frame::{self, Pass};
use rf_win::thumbs::Bgra;

use super::animation;
use super::zoom;
use crate::look::viewer::{Loaded, MoreItem, Prepared, Probe, ThemeChoice, Viewer};
use crate::look::config::LookSettings;
use crate::settings::LookImageTheme;
use crate::sequence::bar::note_text;
use crate::sequence::player::{LETTERS, Note, Options, PLAY_LETTERS, Player, PlayerEvent};
use crate::sequence::reader::{self, Shape, Shot};
use crate::sequence::timeline::{Stamp, Timeline};
use crate::t;

mod channels;
mod film;
mod layers;
use channels::Channels;
use layers::Layers;
pub(crate) use layers::{open_layers, pane_view};

/// QuickLook'un resim görüntüleyicisinin tanıdığı uzantılar.
pub const EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "jfif", "jpe", "png", "apng", "gif", "bmp", "dib", "ico", "cur", "webp", "avif", "heic", "heif", "hif", "tif", "tiff", "svg",
    "svgz", "svghmi", "tga", "psd", "psb", "dds", "exr", "hdr", "jxl", "qoi", "pbm", "pgm", "ppm", "pnm", "wdp", "jxr", "arw", "cr2", "cr3", "crw", "dng",
    "erf", "kdc", "mef", "mos", "mrw", "nef", "nrw", "orf", "pef", "raf", "raw", "rw2", "rwl", "sr2", "srf", "srw", "x3f",
];

/// Tam görüntünün en uzun kenarı (GPU doku sınırının altında).
pub(super) const MAX_SIDE: u32 = 8192;
const RAW_PREVIEW_SIDE: u32 = 2560;
/// The same in the preview pane, which is seldom larger than this.
const PANE_SIDE: u32 = 2048;
/// How long a picture may take before the window says that it is loading. Most are there sooner, and the words only flashed
/// while stepping from one to the next (#9359).
const LOADING_WORDS_AFTER: Duration = Duration::from_millis(250);
/// How often a playing film asks whether its window can be seen, and so how soon it goes on once it can.
const LOOK_EVERY: Duration = Duration::from_millis(250);

#[derive(Default)]
pub struct ImageViewer {
    view: Option<Entity<ImageView>>,
    active: Option<Rc<Cell<bool>>>,
    /// The file turned out to be a frame of a sequence.
    sequence: Rc<Cell<bool>>,
    loaded: Option<LoadedImage>,
}

struct LoadedImage {
    dims: Option<(u32, u32)>,
    /// The layers of an EXR file, empty for every other picture: how many there are is known before the first picture, so that it does
    /// not jump when their bar comes.
    layers: Vec<rf_win::look::exr::Layer>,
}

fn load_image(f: &Probe) -> LoadedImage {
    let exr = (f.ext == "exr").then(|| rf_win::look::exr::layers(&f.path).ok()).flatten();
    let (size, layers) = exr.map_or((None, Vec::new()), |l| (Some(l.size), l.list));
    let dims = if rf_win::look::decode::is_raw(&f.ext) {
        None
    } else {
        size.or_else(|| rf_win::look::decode::dimensions(&f.path))
    };
    LoadedImage { dims, layers }
}

impl Viewer for ImageViewer {
    fn name(&self) -> &'static str {
        "image"
    }
    fn priority(&self) -> i32 {
        0
    }
    fn can_handle(&self, f: &Probe) -> bool {
        // design files (CorelDRAW, EPS, Krita…): the picture saved inside them
        f.is_file() && (EXTENSIONS.contains(&f.ext.as_str()) || rf_win::design::sniff(&f.ext, &f.head))
    }
    fn loader(&self) -> Option<fn(&Probe) -> Loaded> {
        Some(|f| Box::new(load_image(f)))
    }
    fn take_loaded(&mut self, loaded: Loaded) {
        self.loaded = loaded.downcast::<LoadedImage>().ok().map(|l| *l);
    }
    fn prepare(&mut self, f: &Probe, cx: &mut App) -> Prepared {
        let name = super::file_name(&f.path);
        let raw = rf_win::look::decode::is_raw(&f.ext);
        let loaded = self.loaded.take();
        let path = f.path.clone();
        self.cleanup();
        let LoadedImage { dims, layers: list } = loaded.unwrap_or_else(|| load_image(f));
        let only = if let [only] = &list[..] { Some(only.clone()) } else { None };
        let layers = Layers::new(list);
        let has_bar = layers.is_some();
        let active = Rc::new(Cell::new(true));
        self.active = Some(active.clone());
        self.sequence = Rc::default();
        let sequence = self.sequence.clone();
        self.view = Some(cx.new(|cx| {
            let mut v = ImageView::new(path, dims, layers, None, raw, active, cx);
            v.channels.only = only;
            if !raw {
                v.look_for_sequence(sequence, cx);
            }
            v
        }));
        let (w, h) = dims.map_or((800.0, 600.0), |(w, h)| (w as f32, h as f32));
        let title = match dims {
            _ if rf_win::design::only_small_picture(&f.head) => format!("{name} ({})", t!("yalnızca dosyadaki küçük resim")),
            // (a design file's picture is its preview, not the design's size)
            _ if rf_win::design::is_design_ext(&f.ext) => name,
            Some((w, h)) => format!("{w}×{h}: {name}"),
            None => name,
        };
        let mut p = Prepared::new((w.max(240.0), h.max(160.0)), title);
        if has_bar {
            p.below = Layers::bar_height(f32::MAX);
        }
        p.overlay_titlebar = true;
        p.drag_by_body = false;
        p.theme = Some(match cx.global::<LookSettings>().look_image_theme {
            LookImageTheme::Dark => ThemeChoice::Dark,
            LookImageTheme::Light => ThemeChoice::Light,
        });
        p
    }
    fn render(&mut self, _window: &mut Window, _cx: &mut App) -> AnyElement {
        self.view.as_ref().map_or_else(|| div().into_any_element(), |v| v.clone().into_any_element())
    }
    fn more_menu(&self, cx: &App) -> Vec<MoreItem> {
        let Some(v) = self.view.clone() else { return vec![] };
        let has_exif = !v.read(cx).exif.is_empty();
        let item = |label: &'static str, f: fn(&mut ImageView, &mut Window, &mut Context<ImageView>)| {
            let v = v.clone();
            MoreItem {
                label: label.into(),
                enabled: true,
                action: Rc::new(move |window: &mut Window, cx: &mut App| v.update(cx, |iv, cx| f(iv, window, cx))),
            }
        };
        vec![
            item(t!("Panoya kopyala"), |v, _, cx| v.copy(cx)),
            item(t!("PNG olarak kaydet…"), |v, _, cx| v.save_png(cx)),
            item(t!("Sola döndür"), |v, _, cx| v.turn(3, cx)),
            item(t!("Sağa döndür"), |v, _, cx| v.turn(1, cx)),
            item(t!("Renkleri ters çevir"), |v, _, cx| v.toggle_invert(cx)),
            // Pictures without EXIF data have no overlay to show, so leaving the item enabled made clicks look broken.
            item(t!("EXIF bilgisi"), |v, _, cx| {
                v.show_exif = !v.show_exif;
                cx.notify();
            })
            .enabled(has_exif),
            item(t!("Zemin: koyu/açık"), |_, _, cx| {
                crate::look::config::update(cx, |s| {
                    s.look_image_theme = match s.look_image_theme {
                        LookImageTheme::Dark => LookImageTheme::Light,
                        LookImageTheme::Light => LookImageTheme::Dark,
                    }
                });
                cx.notify();
            }),
        ]
    }
    fn current(&self, opened: &Path, cx: &App) -> Option<PathBuf> {
        match self.view.as_ref().and_then(|v| v.read(cx).player.clone()) {
            Some(player) => player.read(cx).path(),
            None => Some(opened.to_path_buf()),
        }
    }
    fn title(&self, cx: &App) -> Option<String> {
        let v = self.view.as_ref()?.read(cx);
        let set = v.player.as_ref()?.read(cx).line().title();
        let set = crate::rtl::display_text(&set);
        Some(v.dims.map_or(set.to_string(), |(w, h)| format!("{w}×{h}: {set}")))
    }
    fn below(&self, cx: &App) -> Option<f32> {
        let v = self.view.as_ref()?.read(cx);
        (!v.looks_for_sequence).then(|| v.below())
    }
    fn follows_files(&self) -> bool {
        self.sequence.get()
    }
    fn keys(&self, cx: &App) -> Vec<&'static str> {
        // (a film's play and pause and the two ways it plays, as a video has them; N and F are for this window alone: F opens a field to type in)
        let film = self.view.as_ref().is_some_and(|v| v.read(cx).player.is_some() || v.read(cx).looks_for_sequence);
        if film { PLAY_LETTERS.to_vec() } else { Vec::new() }
    }
    fn on_key(&mut self, key: &str, mods: &Modifiers, window: &mut Window, cx: &mut App) -> bool {
        let Some(v) = &self.view else { return false };
        if let Some(quarters) = turn_of_key(key, mods) {
            v.update(cx, |v, cx| v.turn(quarters, cx));
            return true;
        }
        // (a frame's number is being typed: the keys are the field's)
        let typing = v.read(cx).player.as_ref().is_some_and(|p| p.read(cx).field().is_some());
        if !mods.modified() && !typing {
            match key {
                "pageup" | "pagedown" => {
                    v.update(cx, |v, cx| v.step_layer(key == "pagedown", cx));
                    return true;
                }
                "escape" => return v.update(cx, |v, cx| v.close_all_layers(cx)),
                "r" | "g" | "b" | "a" | "z" | "d" => return v.update(cx, |v, cx| v.channel_key(key, cx)),
                _ => {}
            }
        }
        if mods.control || mods.alt || mods.platform {
            return false;
        }
        let Some(player) = v.read(cx).player.clone() else {
            // (the folder is still being looked through: the film's letters are nobody else's meanwhile)
            return !mods.shift && v.read(cx).looks_for_sequence && LETTERS.contains(&key);
        };
        player.update(cx, |p, cx| p.key(key, mods.shift, window, cx))
    }
    fn title_note(&self, cx: &App) -> Option<String> {
        self.view.as_ref()?.read(cx).channel_on().map(|(_, name)| name)
    }
    fn cleanup(&mut self) {
        if let Some(active) = self.active.take() {
            active.set(false);
        }
        self.view = None;
        self.loaded = None;
    }
}

impl Drop for ImageViewer {
    fn drop(&mut self) {
        self.cleanup();
    }
}

enum State {
    Loading,
    Ready,
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImageAction {
    Copy,
    SavePng,
}

#[derive(Default)]
struct PendingActions(Vec<ImageAction>);

impl PendingActions {
    fn push(&mut self, action: ImageAction) {
        if !self.0.contains(&action) {
            self.0.push(action);
        }
    }

    fn take(&mut self) -> Vec<ImageAction> {
        std::mem::take(&mut self.0)
    }
}

fn detail_improves(current: (u32, u32), candidate: (u32, u32)) -> bool {
    let (w, h) = current;
    let (nw, nh) = candidate;
    candidate != current && nw >= w && nh >= h && rf_win::look::decode::same_raw_aspect(current, candidate)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<std::time::SystemTime>,
    created: Option<std::time::SystemTime>,
}

impl FileStamp {
    fn read(path: &Path) -> Option<Self> {
        let metadata = fs::metadata(path).ok()?;
        Some(Self { len: metadata.len(), modified: metadata.modified().ok(), created: metadata.created().ok() })
    }
}

struct RawPreview {
    orientation: u8,
    size: (u32, u32),
    stamp: Option<FileStamp>,
}

pub struct ImageView {
    path: PathBuf,
    active: Rc<Cell<bool>>,
    /// The window it is drawn in (0 until it is).
    hwnd: isize,
    /// Asıl boyut (döndürülmüş); yakınlaştırma buna göre.
    dims: Option<(f32, f32)>,
    /// `dims` are the picture's own, and not those of a thumbnail or an icon that Windows gave for a file that could not be read.
    dims_are_own: bool,
    thumb: Option<Arc<RenderImage>>,
    /// The picture on screen; of an animation, the frame it is at (the others are in `animation`).
    frame: Option<Arc<RenderImage>>,
    /// The film inside this one file (a GIF, an animated PNG or WebP). (`player` is for the films made of many files.)
    animation: Option<animation::Player>,
    /// The turn and the inversion the animation's frames are made with.
    animation_look: (u8, bool),
    play_task: Option<Task<()>>,
    has_alpha: bool,
    /// Those of `frame`.
    file_alpha: FileAlpha,
    exif: Vec<(String, String)>,
    state: State,
    /// The picture has taken `LOADING_WORDS_AFTER` and is still not here: the window says so.
    loading_words: bool,
    /// None = sığdır.
    zoom: Option<f32>,
    offset: (f32, f32),
    drag: Option<((f32, f32), (f32, f32))>,
    label_until: Option<Instant>,
    label_task: Option<Task<()>>,
    inverted: bool,
    frame_inverted: bool,
    /// Clockwise quarter turns asked for (issue 4305). Only the view turns: the file stays as it is.
    turned: u8,
    /// The turn that `dims`, `thumb` and `frame` have now; it follows `turned` once the turned pixels are ready.
    shown_turned: u8,
    redraw_task: Option<Task<()>>,
    redraw_generation: u64,
    show_exif: bool,
    /// The layers of an EXR file that has more than one.
    layers: Option<Layers>,
    channels: Channels,
    /// In the preview pane: the box it stands in (measured) and the pane's colour. The wheel and the mouse are the pane's own there.
    pane: Option<((f32, f32), Hsla)>,
    raw_detail: Option<Task<()>>,
    pending_actions: PendingActions,
    /// The sequence this file is a frame of (`crate::sequence`). It gives the pictures while they move; the frame the user stays at is
    /// loaded whole, like any other picture, and `path` is then that frame's.
    player: Option<Entity<Player>>,
    /// It is not known yet whether there is one.
    looks_for_sequence: bool,
    /// The state the file had when its picture was read, to read it again when a render writes over it.
    stamp: Option<Stamp>,
    /// The frame the film stopped at, on its way to be loaded whole.
    whole_frame: Option<(PathBuf, Task<()>)>,
    /// Where the mouse button went down on the picture.
    pressed_at: Option<(f32, f32)>,
    /// The longer side of the pictures the player makes, in the screen's pixels.
    player_side: f32,
    /// The longer side of the picture as it is drawn now, in the screen's pixels (never more than the file has).
    drawn_side: f32,
    /// The layer the film plays; `None`: the finished picture.
    film_pass: Option<Pass>,
    /// What is black and what is white in it is being found out (see [`film`]).
    choosing: Option<Task<()>>,
    /// The same of the layers that were chosen before: one range for the whole film.
    ranges: HashMap<String, (f32, f32)>,
    /// The film is opened, and waits for that.
    opens: bool,
    /// The layer (its place in the bar) that `frame` is of.
    frames_layer: usize,
    _tasks: Vec<Task<()>>,
}

fn render_image(b: &Bgra) -> Option<Arc<RenderImage>> {
    render_image_owned(Bgra { width: b.width, height: b.height, data: b.data.clone() })
}

/// [`render_image`] taking the pixels over (no copy: a 24 MP photo is a 96 MB buffer).
pub(super) fn render_image_owned(b: Bgra) -> Option<Arc<RenderImage>> {
    let buf = image::RgbaImage::from_raw(b.width, b.height, b.data)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
}

/// A frame's pixels back out of the picture the GPU draws.
fn pixels_of(img: &RenderImage) -> Option<Bgra> {
    let s = img.size(0);
    Some(Bgra { width: s.width.0 as u32, height: s.height.0 as u32, data: img.as_bytes(0)?.to_vec() })
}

/// One channel of a picture (see `channels`).
pub(crate) fn one_channel(img: &RenderImage, file_alpha: Option<&[u8]>, channel: usize, inverted: bool) -> Option<Arc<RenderImage>> {
    render_image_owned(channels::channel_of(pixels_of(img)?, file_alpha, channel, inverted))
}

/// The alphas an EXR file has, a byte a pixel, where they are not those of the picture (see `Picture::file_alpha` in rf-win). They are
/// turned with it.
pub(crate) type FileAlpha = Option<Arc<Vec<u8>>>;

/// The decoded image as the view keeps it, made off the UI thread.
struct Ready {
    source: DecodedSource,
    width: u32,
    height: u32,
    exif: Vec<(String, String)>,
    has_alpha: bool,
    frame: Option<Arc<RenderImage>>,
    animation: Option<animation::Player>,
    file_alpha: FileAlpha,
    /// The turn its size and frame already have (see `ImageView::turned`).
    turned: u8,
}

impl Ready {
    fn turn(mut self, quarters: u8) -> Self {
        if quarters % 4 != 0 {
            (self.width, self.height) = turned_size((self.width, self.height), quarters);
            self.file_alpha = turn_alpha(self.file_alpha, self.frame.as_ref(), quarters);
            self.frame = self.frame.and_then(|f| render_image_owned(turn_pixels(pixels_of(&f)?, quarters)));
            self.turned = (self.turned + quarters) % 4;
        }
        self
    }
}

fn ready_frame(p: rf_win::look::frame::Picture) -> Ready {
    let frame = render_image_owned(p.pixels);
    let file_alpha = p.file_alpha.map(Arc::new);
    Ready { source: DecodedSource::Image, width: p.width, height: p.height, exif: p.exif, has_alpha: p.see_through, frame, animation: None, file_alpha, turned: 0 }
}

/// A player's picture's own size, turned the way it is drawn.
fn size_of(shot: &Shot) -> (f32, f32) {
    turned_size((shot.size.0 as f32, shot.size.1 as f32), shot.shape.turned)
}

/// From now on the picture is measured by its own size, not by its thumbnail's: the framing set on the thumbnail stays (as in
/// `loaded`, #8512).
fn own_size(dims: &mut Option<(f32, f32)>, zoom: &mut Option<f32>, size: (f32, f32)) {
    if let (Some(zoom), Some((width, _))) = (zoom, *dims) {
        *zoom = zoom::keep_shown_width(*zoom, width, size.0);
    }
    *dims = Some(size);
}

fn ready(d: rf_win::look::decode::Decoded) -> Ready {
    let frame = d.frames.into_iter().next().map(|(b, _)| b);
    let has_alpha = frame.as_ref().is_some_and(|b| see_through(&b.data));
    Ready { source: d.source, width: d.width, height: d.height, exif: d.exif, has_alpha, frame: frame.and_then(render_image_owned), animation: None, file_alpha: d.file_alpha.map(Arc::new), turned: 0 }
}

pub(super) fn see_through(data: &[u8]) -> bool {
    data.chunks_exact(4).any(|p| p[3] < 255)
}

/// How long a frame of an animation stays on screen, by the time its file gives it (ms).
///
/// WHY. Many old GIFs give no time, or 10 ms, and were made for browsers, which show such a frame for 100 ms. Taken at its word the
/// film races.
pub(super) fn shown_for(ms: u32) -> u32 {
    if ms <= 10 { 100 } else { ms.max(20) }
}

/// An animation as soon as its first frames are there; `None` when the file is no animation.
fn ready_to_play(path: &Path) -> Option<Ready> {
    let film = animation::Player::start(path, 0, false)?;
    let (image, has_alpha) = film.shown()?;
    let (width, height) = image_size(&image);
    Some(Ready { source: DecodedSource::Image, width, height, exif: Vec::new(), has_alpha, frame: Some(image), animation: Some(film), file_alpha: None, turned: 0 })
}

/// The sequence a file is a frame of. A file that moves by itself plays as the film it is, whatever number stands in its name.
fn sequence_of(path: &Path) -> Option<Timeline> {
    let moves = rf_win::look::decode::Animation::open(path).is_some_and(|a| a.expected() > 1);
    if moves { None } else { reader::find(path) }
}

fn image_size(img: &RenderImage) -> (u32, u32) {
    let s = img.size(0);
    (s.width.0 as u32, s.height.0 as u32)
}

pub(crate) fn invert_pixels(data: &mut [u8]) {
    for px in data.chunks_exact_mut(4) {
        px[0] = 255 - px[0];
        px[1] = 255 - px[1];
        px[2] = 255 - px[2];
    }
}

/// The picture turned clockwise by this many quarter turns.
pub(crate) fn turn_pixels(b: Bgra, quarters: u8) -> Bgra {
    // (the turn moves whole pixels, so the order of their colours does not matter)
    let (width, height) = turned_size((b.width, b.height), quarters);
    let data = turned::<image::Rgba<u8>>((b.width, b.height), b.data, quarters);
    data.map_or(Bgra { width: 0, height: 0, data: Vec::new() }, |data| Bgra { width, height, data })
}

/// The alphas of a file, turned with the picture `of` (as it is before the turn).
fn turn_alpha(alpha: FileAlpha, of: Option<&Arc<RenderImage>>, quarters: u8) -> FileAlpha {
    if quarters.is_multiple_of(4) {
        return alpha;
    }
    let size = of?.size(0);
    turned::<image::Luma<u8>>((size.width.0 as u32, size.height.0 as u32), alpha?.to_vec(), quarters).map(Arc::new)
}

pub(crate) fn turned<P: image::Pixel<Subpixel = u8> + 'static>((w, h): (u32, u32), data: Vec<u8>, quarters: u8) -> Option<Vec<u8>> {
    use image::imageops::{rotate90, rotate180, rotate270};
    let turn = match quarters % 4 {
        1 => rotate90,
        2 => rotate180,
        3 => rotate270,
        _ => return Some(data),
    };
    Some(turn(&image::ImageBuffer::<P, _>::from_raw(w, h, data)?).into_raw())
}

/// A size after this many quarter turns.
fn turned_size<T>((w, h): (T, T), quarters: u8) -> (T, T) {
    if quarters % 2 == 1 { (h, w) } else { (w, h) }
}

/// The clockwise quarter turns still missing between the turn on screen and the one asked for.
fn turns_left(shown: u8, wanted: u8) -> u8 {
    (wanted + 4 - shown) % 4
}

/// The clockwise quarter turns a key asks for: Ctrl+R to the right, Ctrl+Shift+R to the left.
fn turn_of_key(key: &str, mods: &Modifiers) -> Option<u8> {
    (key == "r" && mods.control && !mods.alt && !mods.platform).then_some(if mods.shift { 3 } else { 1 })
}

fn encode_png(b: Bgra, invert: bool) -> Option<Vec<u8>> {
    let mut rgba = b.data;
    if invert {
        invert_pixels(&mut rgba);
    }
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    let img = image::RgbaImage::from_raw(b.width, b.height, rgba)?;
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// The checker texture's tiles covering a picture shown at `shown` (width, height) px.
fn checker_tiles(shown: (f32, f32), dark: bool) -> Vec<AnyElement> {
    const TILE: f32 = 1024.;
    let cols = (shown.0 / TILE).ceil().clamp(1., 64.) as u32;
    let rows = (shown.1 / TILE).ceil().clamp(1., 64.) as u32;
    let tex = checker(dark);
    (0..rows)
        .flat_map(|r| (0..cols).map(move |c| (r, c)))
        .map(|(r, c)| gpui::img(tex.clone()).absolute().left(px(c as f32 * TILE)).top(px(r as f32 * TILE)).w(px(TILE)).h(px(TILE)).into_any_element())
        .collect()
}

/// Damalı zemin dokusu (bir kez üretilir; pencere iş parçacığında).
fn checker(dark: bool) -> Arc<RenderImage> {
    thread_local! {
        static C: std::cell::RefCell<[Option<Arc<RenderImage>>; 2]> = const { std::cell::RefCell::new([None, None]) };
    }
    C.with(|c| {
        let mut c = c.borrow_mut();
        let slot = &mut c[dark as usize];
        slot.get_or_insert_with(|| {
            let (n, cell) = (1024u32, 8u32);
            let (a, b) = if dark { (0x2a, 0x36) } else { (0xff, 0xe6) };
            let mut data = Vec::with_capacity((n * n * 4) as usize);
            for y in 0..n {
                for x in 0..n {
                    let v = if ((x / cell) + (y / cell)) % 2 == 0 { a } else { b };
                    data.extend_from_slice(&[v, v, v, 255]);
                }
            }
            render_image(&Bgra { width: n, height: n, data }).expect("checker")
        })
        .clone()
    })
}

/// From this many pixels on, pictures are decoded one at a time (about 160 MB once decoded).
const HEAVY_PIXELS: u64 = 40_000_000;

fn is_heavy((w, h): (u32, u32)) -> bool {
    u64::from(w) * u64::from(h) >= HEAVY_PIXELS
}

/// The right to decode a very large picture, held until it is decoded; nothing for any other picture.
///
/// WHY. A decoder cannot be stopped half way. Stepping through 15000 x 15000 pictures left one running for every picture passed, each
/// with hundreds of MB, until the memory was gone (issue 8952). A picture that is passed while it waits here is never decoded: its
/// view drops the task.
async fn turn_to_decode(path: &Path, dims: Option<(f32, f32)>) -> Option<futures::lock::MutexGuard<'static, ()>> {
    static TURN: futures::lock::Mutex<()> = futures::lock::Mutex::new(());
    let dims = dims.map(|(w, h)| (w as u32, h as u32)).or_else(|| rf_win::look::decode::dimensions(path))?;
    if is_heavy(dims) { Some(TURN.lock().await) } else { None }
}

/// Whether the film has left the frame `of`: it runs, or stands at another one.
fn is_passed(of: &Path, moving: bool, now: Option<&Path>) -> bool {
    moving || now != Some(of)
}

impl ImageView {
    fn new(path: PathBuf, dims: Option<(u32, u32)>, layers: Option<Layers>, pane: Option<Hsla>, raw: bool, active: Rc<Cell<bool>>, cx: &mut Context<Self>) -> Self {
        let pane = pane.map(|bg| ((0.0, 0.0), bg));
        let mut v = Self {
            path: path.clone(),
            active,
            hwnd: 0,
            dims: dims.map(|(w, h)| (w as f32, h as f32)),
            dims_are_own: dims.is_some(),
            thumb: None,
            frame: None,
            animation: None,
            animation_look: (0, false),
            play_task: None,
            has_alpha: false,
            file_alpha: None,
            exif: Vec::new(),
            state: State::Loading,
            loading_words: false,
            zoom: None,
            offset: (0.0, 0.0),
            drag: None,
            label_until: None,
            label_task: None,
            inverted: false,
            frame_inverted: false,
            turned: 0,
            shown_turned: 0,
            redraw_task: None,
            redraw_generation: 0,
            show_exif: false,
            layers,
            channels: Channels::default(),
            pane,
            raw_detail: None,
            pending_actions: PendingActions::default(),
            player: None,
            looks_for_sequence: false,
            stamp: None,
            whole_frame: None,
            pressed_at: None,
            player_side: 0.,
            drawn_side: 0.,
            film_pass: None,
            choosing: None,
            ranges: HashMap::new(),
            opens: false,
            frames_layer: 0,
            _tasks: Vec::new(),
        };
        // pencere kapanınca ya da başka dosyaya geçilince GPU dokuları bırakılır
        cx.on_release(|v: &mut Self, cx| {
            let film = v.animation.take().map(animation::Player::stop).unwrap_or_default();
            for img in film.into_iter().chain(v.frame.take()).chain(v.thumb.take()).chain(v.channels.take_picture()) {
                cx.drop_image(img, None);
            }
            for img in v.layers.iter_mut().flat_map(Layers::take_pictures) {
                cx.drop_image(img, None);
            }
        })
        .detach();
        v._tasks.push(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LOADING_WORDS_AFTER).await;
            let _ = this.update(cx, |v, cx| {
                if matches!(v.state, State::Loading) {
                    v.loading_words = true;
                    cx.notify();
                }
            });
        }));
        if raw {
            let load = cx.background_spawn(async move {
                let stamp = FileStamp::read(&path);
                let preview = rf_win::look::decode::decode_raw_preview(&path, RAW_PREVIEW_SIDE)?;
                if stamp != FileStamp::read(&path) {
                    return None;
                }
                let raw_preview = RawPreview { orientation: preview.orientation, size: (preview.width, preview.height), stamp };
                Some((ready(preview), raw_preview))
            });
            v._tasks.push(cx.spawn(async move |this, cx| {
                let preview = match load.await {
                    Some((image, preview)) => Some((Self::turn_like_view(&this, image, cx).await, preview)),
                    None => None,
                };
                let _ = this.update(cx, |v, cx| {
                    if !v.active.get() {
                        return;
                    }
                    match preview {
                        Some((image, preview)) => {
                            v.loaded(Ok(image), Some(preview), cx);
                        }
                        None => v.load_with_thumbnail(true, cx),
                    }
                });
            }));
        } else {
            v.load_with_thumbnail(false, cx);
        }
        v
    }

    /// The height of the strip under the picture. (The preview pane draws its own, under this view.)
    fn below(&self) -> f32 {
        if self.player.is_some() && self.pane.is_none() { crate::sequence::bar::HEIGHT } else { 0. }
    }

    fn look_for_sequence(&mut self, found: Rc<Cell<bool>>, cx: &mut Context<Self>) {
        if !reader::may_be_frame(&self.path) {
            return;
        }
        self.looks_for_sequence = true;
        let path = self.path.clone();
        let look = cx.background_spawn(async move { sequence_of(&path) });
        self._tasks.push(cx.spawn(async move |this, cx| {
            let line = look.await;
            let _ = this.update(cx, |v, cx| {
                v.looks_for_sequence = false;
                cx.notify();
                if let Some(line) = line
                    && v.active.get()
                {
                    found.set(true);
                    v.sequence_found(line, cx);
                }
            });
        }));
    }

    fn sequence_found(&mut self, line: Timeline, cx: &mut Context<Self>) {
        let Some(name) = self.path.file_name().and_then(|n| n.to_str()) else { return };
        let settings = cx.global::<LookSettings>();
        let options = Options { fps: settings.look_sequence_fps, end: settings.look_sequence_end, every_frame: settings.look_sequence_every_frame };
        let shape = Shape { max_side: self.dims.map_or(1920., |(w, h)| w.max(h)).min(1920.) as u32, turned: self.turned, inverted: self.inverted };
        let player = cx.new(|cx| Player::new(line, name, shape, reader::look_budget(), options, cx));
        cx.subscribe(&player, |_, _, event, cx| {
            if let PlayerEvent::Options(o) = event {
                let o = *o;
                crate::look::config::update(cx, |s| {
                    (s.look_sequence_fps, s.look_sequence_end, s.look_sequence_every_frame) = (o.fps, o.end, o.every_frame);
                });
            }
        })
        .detach();
        self.follow(player, cx);
        self.film_found(cx);
        cx.notify();
    }

    /// Shows the player's pictures from now on, and loads the frame it stops at.
    fn follow(&mut self, player: Entity<Player>, cx: &mut Context<Self>) {
        let line = player.read(cx).line();
        let name = self.path.file_name().and_then(|n| n.to_str());
        self.stamp = name.and_then(|n| line.slot_of_name(n)).and_then(|s| line.file_at(s)).map(|f| f.stamp);
        cx.observe(&player, |v, player, cx| {
            let p = player.read(cx);
            // (the film went on: a frame that still waits for its turn gives its place up, and the next picture does not wait for it)
            if v.whole_frame.as_ref().is_some_and(|(of, _)| is_passed(of, p.moving(), p.path().as_deref())) {
                v.whole_frame = None;
            }
            // (opened at a frame that does not read, the film would play at the size of its icon)
            if !v.dims_are_own
                && let Some(shot) = p.shot()
            {
                own_size(&mut v.dims, &mut v.zoom, size_of(shot));
                v.dims_are_own = true;
            }
            if p.moving() {
                v.leave_thumbs();
            }
            // a render wrote over the frame on the screen, or it came back
            let changed = !p.moving() && p.path().as_deref() == Some(&v.path) && p.line().file_at(p.slot()).is_some_and(|f| v.stamp.is_some_and(|s| s != f.stamp));
            if changed {
                v.load_whole_frame(cx);
            }
            cx.notify();
        })
        .detach();
        cx.subscribe(&player, |v, _, event, cx| {
            if matches!(event, PlayerEvent::Settled) {
                v.load_whole_frame(cx);
            }
        })
        .detach();
        self.player = Some(player);
    }

    /// Loads the frame the player stands on the way any picture is loaded: at its own size, for zooming, copying and saving.
    fn load_whole_frame(&mut self, cx: &mut Context<Self>) {
        // (it is loaded once it is known how)
        let Some(player) = self.player.as_ref().filter(|_| self.choosing.is_none()) else { return };
        let p = player.read(cx);
        let (Some(path), Some(stamp)) = (p.path(), p.line().file_at(p.slot()).map(|f| f.stamp)) else { return };
        if path == self.path && self.stamp == Some(stamp) && matches!(self.state, State::Ready) {
            self.make_layer_thumbs(cx);
            return self.run_pending_actions(cx);
        }
        let (file, pass, side) = (path.clone(), self.film_pass.clone(), self.max_side());
        let of = pass.clone();
        let load = cx.background_spawn(async move {
            // (a step through very large frames is a step through very large pictures: a frame that is passed while it waits is not
            // read. The film never waits: it reads its own small pictures. The size is the file's own, `dims` may be a smaller copy's)
            let _turn = turn_to_decode(&file, None).await;
            frame::open(&file, of.as_ref()).and_then(|f| f.whole(side)).map(ready_frame)
        });
        let stop = path.clone();
        let whole = cx.spawn(async move |this, cx| {
            let loaded = match load.await {
                Ok(d) => Ok(Self::turn_like_view(&this, d, cx).await),
                Err(fault) => Err(fault),
            };
            let _ = this.update(cx, |v, cx| {
                let went_on = v.player.as_ref().is_some_and(|p| p.read(cx).moving() || p.read(cx).path().as_ref() != Some(&path));
                let went_on = went_on || v.choosing.is_some() || v.film_pass != pass;
                let d = match loaded {
                    Ok(d) => d,
                    // (a frame that cannot be read keeps what is on the screen; what is wrong with it stands in the bar)
                    Err(fault) => {
                        v.pending_actions = PendingActions::default();
                        if let Some(player) = v.player.as_ref().filter(|_| !went_on) {
                            player.update(cx, |p, cx| p.not_whole(stamp, fault, cx));
                            let p = player.read(cx);
                            let words = note_text(p.line(), Note { number: p.number(), fault });
                            if v.frames_layer != v.layer_place() {
                                v.state = State::Failed(words);
                                v.layer_drawn();
                            }
                        }
                        return;
                    }
                };
                // the user went on meanwhile: the next stop loads its own frame
                if went_on {
                    return;
                }
                (v.path, v.stamp) = (path, Some(stamp));
                // (the channel on the screen is of the frame before)
                v.set_channel_picture(None, cx);
                v.loaded(Ok(d), None, cx);
            });
        });
        self.whole_frame = Some((stop, whole));
    }

    /// The player's picture, while it is the one to show: the film runs, or the frame it stopped at is not loaded whole yet.
    fn quick(&self, cx: &App) -> Option<Arc<Shot>> {
        let p = self.player.as_ref()?.read(cx);
        let shot = p.shot()?;
        // (another layer was chosen: the picture before stays until there is one of the new layer)
        let newer = self.frames_layer != self.layer_place() && self.is_as_asked(shot);
        (p.moving() || p.path().as_ref() != Some(&self.path) || self.frame.is_none() || newer).then(|| shot.clone())
    }

    /// The player's picture of the frame that stands, while it is as sharp as the screen can show it. The whole picture is there by
    /// then (for zooming in, copying and saving), but the graphics card shrinks it another way: its grain and its bright points would
    /// change each time the film stops.
    fn standing(&self, cx: &App) -> Option<Arc<Shot>> {
        let p = self.player.as_ref()?.read(cx);
        let shot = p.shot_here()?;
        let as_shown = (shot.shape.turned, shot.shape.inverted) == (self.turned, self.inverted);
        // (while the whole picture's channel is being made, its colours must not flash up)
        let in_place = self.channel_on().is_some() && !self.channels.has_picture();
        (as_shown && self.is_as_asked(shot) && (in_place || self.drawn_side <= shot.shape.max_side as f32 + 0.5)).then(|| shot.clone())
    }

    /// Tells the player how large its pictures are drawn. They are made a little larger than needed and stay so for a while: every other
    /// size would throw away what was read ahead, and a window is resized by a pixel at a time.
    ///
    /// Zoomed in, they are made as large as the files when the film runs as evenly in them; else the picture is as sharp as the file
    /// only while the film stands.
    fn shape_player(&mut self, zoom: f32, fit: f32, window: &Window, cx: &mut Context<Self>) {
        let (Some(player), Some(dims)) = (&self.player, self.dims) else { return };
        let whole = dims.0.max(dims.1).max(16.);
        let side = |zoom: f32| (whole * zoom * window.scale_factor()).clamp(16., whole);
        let (needed, fitted) = (side(zoom), side(fit));
        self.drawn_side = needed;
        let have = self.player_side;
        if needed > fitted.max(have) && player.read(cx).could_play_in(dims) {
            self.player_side = whole;
        } else if have == 0. || fitted > have || needed.max(fitted) < have * 0.6 {
            self.player_side = ((fitted / 128.).ceil() * 128.).min(whole);
        }
        let shape = Shape { max_side: self.player_side as u32, turned: self.turned, inverted: self.inverted };
        player.update(cx, |p, _| p.set_shape(shape));
    }

    fn load_with_thumbnail(&mut self, raw: bool, cx: &mut Context<Self>) {
        use rf_win::look::decode::{decode_full, decode_picture};
        use rf_win::thumbs::Kind;

        // önce kabuk küçük resmi (çoğunlukla önbellekte, anında)
        let p = self.path.clone();
        let kind = if raw { Kind::ThumbnailOnly } else { Kind::Thumbnail };
        let thumb = cx.background_spawn(async move { rf_win::thumbs::get_image(&p, 256, kind).ok() });
        self._tasks.push(cx.spawn(async move |this, cx| {
            if let Some(t) = thumb.await {
                let _ = this.update(cx, |v, cx| {
                    if v.active.get() && v.frame.is_none() {
                        let t = turn_pixels(t, v.shown_turned);
                        v.dims.get_or_insert((t.width as f32, t.height as f32));
                        v.thumb = render_image_owned(t);
                        cx.notify();
                    }
                });
            }
        }));
        let path = self.path.clone();
        let decode = if raw { decode_picture } else { decode_full };
        let side = self.max_side();
        let dims = self.dims;
        let full = cx.background_spawn(async move {
            let _turn = turn_to_decode(&path, dims).await;
            match ready_to_play(&path) {
                Some(film) => Ok(film),
                None => decode(&path, side).map(ready),
            }
        });
        self._tasks.push(cx.spawn(async move |this, cx| {
            let r = match full.await {
                Ok(d) => Ok(Self::turn_like_view(&this, d, cx).await),
                e => e,
            };
            let _ = this.update(cx, |v, cx| {
                // (another layer was chosen before the first one was there)
                if !v.layers.as_ref().is_some_and(Layers::chosen) && v.choosing.is_none() && v.film_pass.is_none() {
                    v.loaded(r, None, cx);
                }
            });
        }));
    }

    /// A picture that finished loading, turned the way the view is by now, so that it does not first appear upright.
    async fn turn_like_view(this: &WeakEntity<Self>, d: Ready, cx: &mut AsyncApp) -> Ready {
        match this.read_with(cx, |v, _| v.turned) {
            Ok(quarters) if quarters != 0 => cx.background_spawn(async move { d.turn(quarters) }).await,
            _ => d,
        }
    }

    fn loaded(&mut self, r: anyhow::Result<Ready>, preview: Option<RawPreview>, cx: &mut Context<Self>) {
        if !self.active.get() {
            return;
        }
        match r {
            Ok(d) => {
                log::debug!("look image {} ready via {:?}", self.path.display(), d.source);
                log::debug!("look image display size: {}x{}", d.width, d.height);
                match d.source {
                    DecodedSource::WindowsCodec => crate::look::trace::mark("windows codec image"),
                    DecodedSource::EmbeddedJpeg => crate::look::trace::mark("embedded JPEG image"),
                    DecodedSource::ShellThumbnail => crate::look::trace::mark("shell photo thumbnail"),
                    _ => {}
                }
                crate::look::trace::mark(if preview.is_some() { "raw embedded preview" } else { "tam resim" });
                self.frames_layer = self.layer_place();
                // The full picture keeps the framing set on the thumbnail (#8512).
                if self.thumb.is_some() {
                    if let (Some(zoom), Some((width, _))) = (self.zoom, self.dims) {
                        self.zoom = Some(zoom::keep_shown_width(zoom, width, d.width as f32));
                    }
                }
                self.dims = Some((d.width as f32, d.height as f32));
                self.dims_are_own = !matches!(d.source, DecodedSource::ShellThumbnail | DecodedSource::ShellImage);
                self.shown_turned = d.turned;
                self.exif = d.exif;
                self.has_alpha = d.has_alpha;
                self.file_alpha = d.file_alpha;
                self.show_frame(d.frame, cx);
                self.frame_inverted = false;
                match d.animation {
                    Some(film) => self.play(film, (0, false), cx),
                    // (another frame of a sequence takes the place of a file that moved)
                    None => self.stop_film(cx),
                }
                self.refresh_frame(cx);
                if let Some(t) = self.thumb.take() {
                    cx.drop_image(t, None);
                }
                self.state = State::Ready;
                self.make_layer_thumbs(cx);
                if self.redraw_task.is_none() {
                    self.make_channel(cx);
                }
            }
            Err(e) => {
                log::warn!("look image {}: {e:#}", self.path.display());
                self.state = State::Failed(e.to_string());
                self.make_channel(cx);
            }
        }
        self.layer_drawn();
        if let Some(preview) = preview {
            self.load_raw_detail(preview, cx);
        } else if self.raw_detail.is_none() {
            self.run_pending_actions(cx);
        }
        cx.notify();
    }

    fn load_raw_detail(&mut self, preview: RawPreview, cx: &mut Context<Self>) {
        let path = self.path.clone();
        self.raw_detail = Some(cx.spawn(async move |this, cx| {
            // Let the first image paint and avoid starting a full decode when stepping past this file.
            cx.background_executor().timer(Duration::from_millis(60)).await;
            if !this.read_with(cx, |v, _| v.active.get()).unwrap_or(false) {
                return;
            }
            let result = cx.background_spawn(async move {
                let before = FileStamp::read(&path);
                if preview.stamp.is_some() && preview.stamp != before {
                    anyhow::bail!("RAW file changed after the preview was loaded");
                }
                let decoded = rf_win::look::decode::decode_raw_detail(&path, MAX_SIDE, preview.orientation, preview.size)?;
                if before != FileStamp::read(&path) {
                    anyhow::bail!("RAW file changed while loading detail");
                }
                Ok(ready(decoded))
            }).await;
            let result = match result {
                Ok(d) => Ok(Self::turn_like_view(&this, d, cx).await),
                e => e,
            };
            let _ = this.update(cx, |v, cx| {
                if !v.active.get() {
                    return;
                }
                match result {
                    Ok(mut detail) => {
                        if v.frame.as_ref().zip(detail.frame.as_ref()).is_some_and(|(preview, image)| {
                            detail_improves(turned_size(image_size(preview), v.shown_turned), turned_size(image_size(image), detail.turned))
                        }) {
                            if detail.turned != v.shown_turned {
                                v.zoom = None;
                            } else if let (Some(zoom), Some((width, _))) = (v.zoom, v.dims) {
                                v.zoom = Some(zoom * width / detail.width as f32);
                            }
                            if detail.exif.is_empty() {
                                detail.exif = std::mem::take(&mut v.exif);
                            }
                            v.loaded(Ok(detail), None, cx);
                        }
                    }
                    Err(e) => log::warn!("look RAW detail {}: {e:#}", v.path.display()),
                }
                v.raw_detail = None;
                v.run_pending_actions(cx);
            });
        }));
    }

    fn run_pending_actions(&mut self, cx: &mut Context<Self>) {
        for action in self.pending_actions.take() {
            match action {
                ImageAction::Copy => self.copy(cx),
                ImageAction::SavePng => self.save_png(cx),
            }
        }
    }

    fn wait_for_image(&mut self, action: ImageAction, cx: &mut Context<Self>) -> bool {
        if !self.active.get() {
            return true;
        }
        // of a film: the frame it is at now, whole
        if self.quick(cx).is_some()
            && let Some(player) = self.player.clone().filter(|p| p.read(cx).path().is_some())
        {
            self.pending_actions.push(action);
            player.update(cx, |p, cx| p.pause(cx));
            return true;
        }
        if matches!(self.state, State::Loading) || self.raw_detail.is_some() {
            self.pending_actions.push(action);
            return true;
        }
        false
    }

    /// Puts a picture on screen in the place of the one there.
    fn show_frame(&mut self, image: Option<Arc<RenderImage>>, cx: &mut Context<Self>) {
        let old = std::mem::replace(&mut self.frame, image);
        // (a frame the animation still has stays with the GPU: it comes round again)
        if let Some(old) = old.filter(|f| !self.animation.as_ref().is_some_and(|p| p.keeps(f))) {
            cx.drop_image(old, None);
        }
    }

    /// Plays the film from where `film` is; `look` is the turn and the inversion its frames have.
    fn play(&mut self, film: animation::Player, look: (u8, bool), cx: &mut Context<Self>) {
        self.stop_film(cx);
        self.animation = Some(film);
        self.animation_look = look;
        self.play_task = Some(cx.spawn(async move |this, cx| {
            let mut wait = Duration::ZERO;
            let (mut seen, mut looked) = (true, Instant::now());
            loop {
                cx.background_executor().timer(wait).await;
                let next = this.update(cx, |v, cx| {
                    // Nobody sees a minimized or covered window: the film rests at its frame, and with it the decoder, which waits
                    // for a frame to be shown.
                    if looked.elapsed() >= LOOK_EVERY {
                        looked = Instant::now();
                        seen = v.hwnd == 0 || rf_win::window::in_sight(v.hwnd);
                    }
                    if !seen {
                        return Some(LOOK_EVERY);
                    }
                    let step = v.animation.as_ref()?.step(Instant::now());
                    if let Some((image, clear)) = step.shown {
                        // A GIF can open on an opaque canvas and clear it before the next frame.
                        v.has_alpha |= clear;
                        v.show_frame(Some(image), cx);
                        cx.notify();
                    }
                    for img in step.gone {
                        cx.drop_image(img, None);
                    }
                    step.wait
                });
                match next {
                    Ok(Some(next)) => wait = next,
                    _ => break,
                }
            }
        }));
    }

    fn stop_film(&mut self, cx: &mut Context<Self>) {
        self.play_task = None;
        for img in self.animation.take().map(animation::Player::stop).unwrap_or_default() {
            cx.drop_image(img, None);
        }
    }

    /// Starts the film again with the turn and the colours asked for: every frame is made anew, so it begins at its first. The frame
    /// on screen stands (`refresh_frame` turns it) until then.
    fn replay(&mut self, cx: &mut Context<Self>) {
        let look = (self.turned, self.inverted);
        self.stop_film(cx);
        self.animation_look = look;
        let path = self.path.clone();
        let start = cx.background_spawn(async move { animation::Player::start(&path, look.0, look.1) });
        self.play_task = Some(cx.spawn(async move |this, cx| {
            let Some(film) = start.await else { return };
            // (`play` puts its own task in the place of this one)
            let _ = this.update(cx, |v, cx| {
                let Some((image, _)) = film.shown().filter(|_| v.active.get()) else { return };
                // the turned copy of the old frame may still be on its way: this one takes its place
                v.redraw_generation = v.redraw_generation.wrapping_add(1);
                v.redraw_task = None;
                v.set_shown_turn(turns_left(v.shown_turned, look.0));
                v.frame_inverted = look.1;
                v.show_frame(Some(image), cx);
                v.play(film, look, cx);
                cx.notify();
            });
        }));
    }

    fn toggle_invert(&mut self, cx: &mut Context<Self>) {
        self.inverted = !self.inverted;
        self.refresh_frame(cx);
        cx.notify();
    }

    fn turn(&mut self, quarters: u8, cx: &mut Context<Self>) {
        self.turned = (self.turned + quarters) % 4;
        if self.frame.is_none() {
            // still loading: the small picture turns at once, and the full one comes in turned (`turn_like_view`)
            let quarters = turns_left(self.shown_turned, self.turned);
            if let Some(t) = self.thumb.take() {
                self.thumb = pixels_of(&t).and_then(|b| render_image_owned(turn_pixels(b, quarters)));
                cx.drop_image(t, None);
            }
            self.set_shown_turn(quarters);
        } else {
            self.refresh_frame(cx);
        }
        cx.notify();
    }

    /// What is on screen has been turned by this much: its size follows, and it is fitted to the window again.
    fn set_shown_turn(&mut self, quarters: u8) {
        if quarters != 0 {
            self.shown_turned = (self.shown_turned + quarters) % 4;
            self.dims = self.dims.map(|d| turned_size(d, quarters));
            self.zoom = None;
            self.drag = None;
        }
    }

    /// Brings the picture on screen to the colours and the turn asked for, off the UI thread; a film goes on with them.
    fn refresh_frame(&mut self, cx: &mut Context<Self>) {
        self.redraw_generation = self.redraw_generation.wrapping_add(1);
        self.redraw_task = None;
        // (an animation has its task while it is still being started, too)
        if self.play_task.is_some() && self.animation_look != (self.turned, self.inverted) {
            self.replay(cx);
        }
        let quarters = turns_left(self.shown_turned, self.turned);
        let invert = self.inverted != self.frame_inverted;
        if !invert && quarters == 0 {
            return;
        }
        let Some(frame) = self.frame.clone() else { return };
        let file_alpha = self.file_alpha.clone();
        let generation = self.redraw_generation;
        let inverted = self.inverted;
        let channel = self.channel_on().map(|(channel, _)| channel);
        let work = cx.background_spawn(async move {
            let mut b = turn_pixels(pixels_of(&frame)?, quarters);
            if invert {
                invert_pixels(&mut b.data);
            }
            let redrawn = render_image_owned(b)?;
            // (the channel on the screen comes with it: one turned later would be drawn in the turned shape first)
            let file_alpha = turn_alpha(file_alpha, Some(&frame), quarters);
            let grey = channel.and_then(|c| one_channel(&redrawn, file_alpha.as_ref().map(|a| &a[..]), c, inverted));
            Some((redrawn, file_alpha, grey))
        });
        self.redraw_task = Some(cx.spawn(async move |this, cx| {
            let redrawn = work.await;
            let _ = this.update(cx, |v, cx| {
                if v.active.get() && v.redraw_generation == generation {
                    v.redraw_task = None;
                    if let Some((redrawn, file_alpha, grey)) = redrawn {
                        v.file_alpha = file_alpha;
                        v.show_frame(Some(redrawn), cx);
                        v.frame_inverted = inverted;
                        v.set_shown_turn(quarters);
                        v.set_channel_picture(grey, cx);
                        if v.channel_on().map(|(c, _)| c) != channel {
                            v.make_channel(cx);
                        }
                        cx.notify();
                    }
                    v.layer_drawn();
                }
            });
        }));
    }

    fn png_bytes(&self) -> Option<Vec<u8>> {
        // (a frame that does not have the layer on show)
        if self.frames_layer != self.layer_place() {
            return None;
        }
        let f = self.frame.as_ref()?;
        // (a turn or an inversion that is still being drawn is in the copy already)
        let quarters = turns_left(self.shown_turned, self.turned);
        let mut b = turn_pixels(pixels_of(f)?, quarters);
        if let Some((channel, _)) = self.channel_on() {
            let file_alpha = turn_alpha(self.file_alpha.clone(), Some(f), quarters);
            b = channels::channel_of(b, file_alpha.as_ref().map(|a| &a[..]), channel, self.frame_inverted);
        }
        encode_png(b, self.inverted != self.frame_inverted)
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if self.wait_for_image(ImageAction::Copy, cx) {
            return;
        }
        if let Some(png) = self.png_bytes() {
            cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(ImageFormat::PNG, png)));
        }
    }

    fn save_png(&mut self, cx: &mut Context<Self>) {
        if self.wait_for_image(ImageAction::SavePng, cx) {
            return;
        }
        let Some(png) = self.png_bytes() else { return };
        let dir = self.path.parent().map(Path::to_path_buf).unwrap_or_default();
        let stem = self.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "resim".into());
        crate::look::app::png_save_started(cx);
        let rx = cx.prompt_for_new_path(&dir, Some(&format!("{stem}.png")));
        cx.spawn(async move |_, cx| {
            if let Ok(Ok(Some(target))) = rx.await {
                if let Err(e) = cx.background_spawn(async move { std::fs::write(target, png) }).await {
                    log::warn!("look save png: {e}");
                }
            }
            cx.update(crate::look::app::png_save_finished);
        })
        .detach();
    }

    fn show_label(&mut self, cx: &mut Context<Self>) {
        self.label_until = Some(Instant::now() + Duration::from_millis(900));
        self.label_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(950)).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }));
    }

    fn max_side(&self) -> u32 {
        if self.pane.is_some() { PANE_SIDE } else { MAX_SIDE }
    }

    /// The window, or the box in the preview pane.
    fn room(&self, window: &Window) -> (f32, f32) {
        self.pane.map_or_else(|| area_of(window), |(size, _)| size)
    }

    fn nothing_yet(&self) -> bool {
        matches!(self.state, State::Loading) && self.thumb.is_none() && self.frame.is_none()
    }

    /// Where the picture stands: the window without the player's strip and the layers' bar, which are under it and never on it.
    fn area(&self, window: &Window) -> (f32, f32) {
        let (w, h) = self.room(window);
        let bar = if self.layers.is_some() { Layers::bar_height(h) } else { 0. };
        (w, (h - bar - self.below()).max(1.))
    }

    /// Şu anki ölçek, sığdırma ölçeği ve gösterilen boyut.
    fn layout(&self, area: (f32, f32)) -> Option<(f32, f32, (f32, f32))> {
        let dims = self.dims?;
        let fit = zoom::fit_zoom(dims, area);
        let z = self.zoom.unwrap_or(fit);
        Some((z, fit, (dims.0 * z, dims.1 * z)))
    }
}

fn area_of(window: &Window) -> (f32, f32) {
    let s = window.viewport_size();
    (f32::from(s.width), f32::from(s.height))
}

impl Render for ImageView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.hwnd = crate::look::window::hwnd_of(window);
        let p = crate::theme::Palette::for_window(window);
        let light = if self.pane.is_some() { !p.dark } else { cx.global::<LookSettings>().look_image_theme == LookImageTheme::Light };
        let (bg, fg): (Hsla, Hsla) = match self.pane {
            Some((_, bg)) => (bg, p.text),
            None if light => (rgb(0xf3f3f3).into(), rgb(0x1a1a1a).into()),
            None => (rgb(0x1c1c1c).into(), rgb(0xf0f0f0).into()),
        };
        let area = self.area(window);
        let layout = self.layout(area);
        if let Some((zoom, fit, _)) = layout {
            self.shape_player(zoom, fit, window, cx);
        }
        let quick = self.quick(cx);
        if let Some((_, _, shown)) = layout {
            self.offset = zoom::clamp_offset(self.offset, shown, area);
        }
        let (ox, oy) = self.offset;
        let quick = quick.or_else(|| self.standing(cx));
        let channel = self.channel_picture().filter(|_| quick.is_none());
        let see_through = quick.as_ref().map_or(self.has_alpha && channel.is_none(), |shot| shot.see_through);
        // (a frame of another size than the rest keeps its own proportions inside the film's)
        let fit_picture = if quick.is_some() { ObjectFit::Contain } else { ObjectFit::Fill };
        let image = quick.map(|shot| shot.image.clone()).or(channel).or_else(|| self.frame.clone()).or_else(|| self.thumb.clone());
        let label = self.label_until.filter(|t| Instant::now() < *t).and(layout).map(|(z, ..)| crate::i18n::pct(z * 100.0));
        // (while the file itself has no picture yet, that is said below)
        let moving = self.player.as_ref().is_some_and(|p| p.read(cx).moving());
        let slow = !moving && self.layers.as_ref().is_some_and(Layers::slow) && (self.thumb.is_some() || self.frame.is_some());
        let label = if slow { Some(t!("Yükleniyor…").to_owned()) } else { label };
        // (a file with layers says it in their bar)
        let label = label.or_else(|| self.channel_note().filter(|_| self.layers.is_none()).map(|n| n.to_string()));

        let mut root = div()
            .id("look-image")
            .relative()
            .w_full()
            .h(px(area.1))
            .overflow_hidden()
            .bg(bg);
        if self.pane.is_none() {
            root = root.on_scroll(cx.listener(|v, ev: &ScrollEvent, window, cx| {
                // the wheel held and moved takes the picture along, as the left button does; it does not zoom
                if rf_ui::wheel_pan::sending() {
                    let by = ev.delta.pixel_delta(window.line_height());
                    v.offset = (v.offset.0 + f32::from(by.x), v.offset.1 + f32::from(by.y));
                    cx.notify();
                    return;
                }
                // çentik: Windows'ta 3 satır (yumuşak kaydırma bunu parçalara bölerek gönderir);
                // dokunmatik yüzeyin piksel kaydırmasında ~100 piksel
                let dy = match ev.delta {
                    ScrollDelta::Pixels(p) => f32::from(p.y) / 100.0,
                    ScrollDelta::Lines(l) => l.y / 3.0,
                    // (a wheel set to one screen at a time: a page is one notch of zoom)
                };
                if dy == 0.0 {
                    return;
                }
                let area = v.area(window);
                let Some((z, fit, _)) = v.layout(area) else { return };
                let nz = zoom::step(z, fit, dy);
                let cursor = (f32::from(ev.position.x), f32::from(ev.position.y));
                v.offset = zoom::zoom_offset(v.offset, cursor, z, nz);
                v.zoom = if (nz - fit).abs() < 1e-6 { None } else { Some(nz) };
                v.show_label(cx);
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(|v, ev: &MouseDownEvent, _, cx| {
                v.pressed_at = Some((f32::from(ev.position.x), f32::from(ev.position.y)));
                if ev.click_count == 2 {
                    v.zoom = None;
                    v.show_label(cx);
                    cx.notify();
                    return;
                }
                v.drag = Some(((f32::from(ev.position.x), f32::from(ev.position.y)), v.offset));
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|v, ev: &MouseUpEvent, _, cx| {
                v.drag = None;
                // A click on the film plays and stops it, as on a video. One that moved has dragged a zoomed picture about. (The second
                // click of a double click undoes the first, so a double click only fits the picture to the window.)
                let still = v.pressed_at.take().is_some_and(|(x, y)| (f32::from(ev.position.x) - x).abs() + (f32::from(ev.position.y) - y).abs() < 4.);
                if let Some(player) = v.player.clone().filter(|_| still) {
                    player.update(cx, |p, cx| p.toggle(cx));
                }
            }))
            .on_mouse_move(cx.listener(|v, ev: &MouseMoveEvent, _, cx| {
                if let Some((start, from)) = v.drag {
                    if ev.pressed_button != Some(MouseButton::Left) {
                        v.drag = None;
                        return;
                    }
                    v.offset = (from.0 + f32::from(ev.position.x) - start.0, from.1 + f32::from(ev.position.y) - start.1);
                    cx.notify();
                }
            }));
        }

        if let (Some(img_src), Some((_, _, shown))) = (image, layout) {
            if see_through && !self.inverted {
                root = root.child(
                    div()
                        .absolute()
                        .left(px(ox))
                        .top(px(oy))
                        .w(px(shown.0))
                        .h(px(shown.1))
                        .overflow_hidden()
                        // the 1024 px texture laid as tiles over the whole picture: placed once, a picture shown wider or taller than
                        // 1024 px had no checks on its far part (a wide transparent SVG logo, 2026-12-06)
                        .children(checker_tiles(shown, !light)),
                );
            }
            root = root.child(gpui::img(img_src).absolute().left(px(ox)).top(px(oy)).w(px(shown.0)).h(px(shown.1)).object_fit(fit_picture));
        } else if let State::Failed(e) = &self.state {
            root = root.child(
                v_flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .text_color(fg)
                    .child(t!("Bu resim açılamadı"))
                    .child(div().text_xs().opacity(0.7).child(e.clone())),
            );
        }
        if let Some(l) = label {
            root = root.child(
                div().absolute().inset_0().flex().items_center().justify_center().child(
                    div().px_4().py_2().rounded(px(8.)).bg(hsla(0., 0., 0., 0.6)).text_color(white()).text_lg().child(l),
                ),
            );
        }
        if self.show_exif && !self.exif.is_empty() {
            root = root.child(
                v_flex()
                    .id("look-exif")
                    .absolute()
                    .left(px(12.))
                    .bottom(px(12.))
                    .max_h(px((area.1 - 80.0).max(100.0)))
                    .overflow_y_scroll()
                    // Keep wheel scrolling and left clicks on the EXIF card from zooming, panning, or resetting the picture behind it.
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .p_3()
                    .gap_0p5()
                    .rounded(px(8.))
                    .bg(hsla(0., 0., 0., 0.65))
                    .text_color(white())
                    .text_xs()
                    .children(self.exif.iter().map(|(k, v)| h_flex().gap_2().child(div().opacity(0.7).child(k.clone())).child(v.clone()))),
            );
        }
        let root = root.when(self.loading_words && self.nothing_yet(), |d| {
            d.child(div().absolute().inset_0().flex().items_center().justify_center().text_color(fg).opacity(0.6).child(t!("Yükleniyor…")))
        });
        let strip = self.player.clone().filter(|_| self.pane.is_none()).map(|p| crate::sequence::bar::bar(&p, light, area.0, cx));
        if self.layers.is_none() {
            return v_flex().size_full().bg(bg).child(root).children(strip).into_any_element();
        }
        let (colors, accent) = ((bg, fg), (p.accent, p.accent_text));
        // (the pane's colour lets through what is under it, and under these is the picture)
        let cover = if self.pane.is_some() { Hsla { a: 1.0, ..p.window_bg } } else { bg };
        let all = self.all_layers((cover, fg), accent, cx);
        let bar = self.layer_bar(self.room(window), colors, accent, cx);
        // (the picture's part begins at the window's corner, as it does without a bar: the wheel and the drag count from there)
        v_flex().relative().size_full().children(self.measure_pane(cx)).child(root.flex_1().min_h_0().children(all)).children(strip).children(bar).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use gpui::Modifiers;
    use rf_win::thumbs::Bgra;

    use super::{FileStamp, ImageAction, ImageViewer, PendingActions, Probe, Viewer, detail_improves, encode_png, invert_pixels, turn_of_key, turn_pixels, turned_size, turns_left};

    fn probe(path: std::path::PathBuf) -> Probe {
        Probe { ext: Probe::ext_of(&path), path, head: Vec::new(), is_dir: false, exists: true }
    }

    /// What waits for its turn is a task of the view, so closing the view ends it; the film going on does too.
    #[test]
    fn a_frame_the_film_has_left_is_not_loaded_whole() {
        let (of, other) = (std::path::Path::new("shot.0010.exr"), std::path::Path::new("shot.0011.exr"));
        assert!(!super::is_passed(of, false, Some(of)));
        assert!(super::is_passed(of, false, Some(other)), "a step on");
        assert!(super::is_passed(of, true, Some(of)), "played on");
        assert!(super::is_passed(of, false, None), "gone");
    }

    /// Issue 8952: of two very large pictures the second waits, one that is passed meanwhile gives its place up, and a picture of an
    /// ordinary size never waits.
    #[test]
    fn very_large_pictures_are_decoded_one_at_a_time() {
        use futures::FutureExt;
        let path = std::path::Path::new("no such picture.png");
        let first = super::turn_to_decode(path, Some((15000., 15000.))).now_or_never().flatten();
        assert!(first.is_some());
        let mut passed = Box::pin(super::turn_to_decode(path, Some((15000., 15000.))));
        assert!(passed.as_mut().now_or_never().is_none());
        assert!(super::turn_to_decode(path, Some((6000., 4000.))).now_or_never().is_some_and(|turn| turn.is_none()));
        // (a frame a film stops at: its size is read from the file, here the header of a bitmap without its pixels)
        let frame = std::env::temp_dir().join(format!("rf-image-heavy-{}.bmp", std::process::id()));
        for (side, waits) in [(8000i32, true), (4000, false)] {
            let mut head = b"BM".to_vec();
            head.extend([54u32, 0, 54, 40].map(u32::to_le_bytes).concat());
            head.extend([side, side].map(i32::to_le_bytes).concat());
            head.extend([1u16, 24].map(u16::to_le_bytes).concat());
            head.extend([0u8; 24]);
            std::fs::write(&frame, head).unwrap();
            assert_eq!(rf_win::look::decode::dimensions(&frame), Some((side as u32, side as u32)));
            assert_eq!(super::turn_to_decode(&frame, None).now_or_never().is_none(), waits, "{side}");
        }
        let _ = std::fs::remove_file(&frame);
        drop(passed);
        // (one that is passed just as its turn comes hands it on)
        let mut passed = Box::pin(super::turn_to_decode(path, Some((8000., 8000.))));
        assert!(passed.as_mut().now_or_never().is_none());
        let mut next = Box::pin(super::turn_to_decode(path, Some((15000., 15000.))));
        assert!(next.as_mut().now_or_never().is_none());
        drop(first);
        drop(passed);
        assert!(next.as_mut().now_or_never().flatten().is_some());
        drop(next);
        assert!(super::turn_to_decode(path, Some((15000., 15000.))).now_or_never().flatten().is_some());
    }

    /// The 3×2 picture `1 2 3 / 4 5 6` turned, as its width, its height and the first byte of each pixel.
    fn turned(quarters: u8) -> (u32, u32, Vec<u8>) {
        let data = (1..=6u8).flat_map(|n| [n, n + 10, n + 20, n + 30]).collect();
        let b = turn_pixels(Bgra { width: 3, height: 2, data }, quarters);
        assert!(b.data.chunks_exact(4).all(|p| p[1] == p[0] + 10 && p[2] == p[0] + 20 && p[3] == p[0] + 30), "a pixel's bytes stay together");
        (b.width, b.height, b.data.chunks_exact(4).map(|p| p[0]).collect())
    }

    #[test]
    fn a_turn_to_the_right_brings_the_left_column_to_the_top() {
        assert_eq!(turned(1), (2, 3, vec![4, 1, 5, 2, 6, 3]));
    }

    #[test]
    fn a_turn_to_the_left_brings_the_right_column_to_the_top() {
        assert_eq!(turned(3), (2, 3, vec![3, 6, 2, 5, 1, 4]));
    }

    #[test]
    fn a_picture_turned_later_takes_the_alpha_of_its_file_along() {
        let decoded = || rf_win::look::decode::Decoded {
            source: super::DecodedSource::Image,
            frames: vec![(Bgra { width: 3, height: 2, data: (1..=6u8).flat_map(|n| [n; 4]).collect() }, 0)],
            orientation: 1,
            exif: Vec::new(),
            width: 3,
            height: 2,
            file_alpha: Some((1..=6).collect()),
        };
        for quarters in 0..4 {
            let image = super::ready(decoded()).turn(quarters);
            assert_eq!(*image.file_alpha.unwrap(), turned(quarters).2, "turned {quarters}");
        }
    }

    #[test]
    fn two_turns_stand_the_picture_on_its_head() {
        assert_eq!(turned(2), (3, 2, vec![6, 5, 4, 3, 2, 1]));
    }

    #[test]
    fn a_numbered_file_that_moves_by_itself_is_no_frame_of_a_sequence() {
        let dir = std::env::temp_dir().join(format!("rf-look-moving-frames-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let save = |name: String, frames: u32| {
            let mut png = png::Encoder::new(fs::File::create(dir.join(name)).unwrap(), 2, 2);
            png.set_color(png::ColorType::Rgb);
            if frames > 1 {
                png.set_animated(frames, 0).unwrap();
            }
            let mut png = png.write_header().unwrap();
            for n in 0..frames {
                png.write_image_data(&[n as u8 * 200; 12]).unwrap();
            }
            png.finish().unwrap();
        };
        for n in 1..=3 {
            save(format!("moving.{n:04}.png"), 2);
            save(format!("still.{n:04}.png"), 1);
        }
        let (moving, still) = (dir.join("moving.0001.png"), dir.join("still.0001.png"));
        let found = (super::reader::find(&moving).is_some(), super::sequence_of(&moving).is_some(), super::sequence_of(&still).is_some());
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, (true, false, true), "(by its name alone, by what is in it, one that does not move)");
    }

    #[test]
    fn the_first_frame_of_a_film_keeps_the_framing_set_on_its_thumbnail() {
        // a 256 wide thumbnail at 2x shows 512 wide, and so does the 3200 wide frame that takes over
        let (mut dims, mut zoom) = (Some((256., 144.)), Some(2.));
        super::own_size(&mut dims, &mut zoom, (3200., 1800.));
        assert_eq!(dims, Some((3200., 1800.)));
        assert!((zoom.unwrap() * 3200. - 512.).abs() < 1e-3, "{zoom:?}");
        // one that fits the window goes on fitting it
        let (mut dims, mut zoom) = (Some((256., 144.)), None);
        super::own_size(&mut dims, &mut zoom, (3200., 1800.));
        assert_eq!((dims, zoom), (Some((3200., 1800.)), None));
    }

    #[test]
    fn only_an_odd_number_of_turns_swaps_width_and_height() {
        assert_eq!([0, 1, 2, 3].map(|q| turned_size((30, 20), q)), [(30, 20), (20, 30), (30, 20), (20, 30)]);
    }

    #[test]
    fn a_turn_asked_for_while_another_is_drawn_adds_only_what_is_missing() {
        assert_eq!(turns_left(0, 1), 1);
        assert_eq!(turns_left(1, 3), 2);
        assert_eq!(turns_left(3, 0), 1, "a fourth turn to the right goes on to upright");
        assert_eq!(turns_left(2, 2), 0);
    }

    #[test]
    fn ctrl_r_turns_right_and_ctrl_shift_r_left() {
        let ctrl = Modifiers { control: true, ..Default::default() };
        assert_eq!(turn_of_key("r", &ctrl), Some(1));
        assert_eq!(turn_of_key("r", &Modifiers { shift: true, ..ctrl }), Some(3));
        assert_eq!(turn_of_key("r", &Modifiers { alt: true, ..ctrl }), None);
        assert_eq!(turn_of_key("r", &Modifiers::default()), None);
        assert_eq!(turn_of_key("c", &ctrl), None);
    }

    #[test]
    fn detail_must_add_pixels_without_changing_the_crop() {
        let preview = (1616, 1080);
        assert!(detail_improves(preview, (4608, 3072)));
        assert!(!detail_improves(preview, preview));
        assert!(!detail_improves(preview, (1024, 768)));
        assert!(!detail_improves(preview, (4000, 3000)));
        assert!(!detail_improves(preview, (1080, 1616)));
        assert!(!detail_improves(preview, (4000, 960)));
    }

    #[test]
    fn repeated_actions_during_decode_are_queued_once_in_order() {
        let mut pending = PendingActions::default();
        pending.push(ImageAction::SavePng);
        pending.push(ImageAction::Copy);
        pending.push(ImageAction::SavePng);
        pending.push(ImageAction::Copy);
        assert_eq!(pending.take(), vec![ImageAction::SavePng, ImageAction::Copy]);
        assert!(pending.take().is_empty());
        pending.push(ImageAction::Copy);
        assert_eq!(pending.take(), vec![ImageAction::Copy]);
    }

    #[test]
    fn inversion_preserves_alpha_and_is_reversible() {
        let original = [0, 64, 255, 118, 255, 1, 42, 254];
        let mut pixels = original;
        invert_pixels(&mut pixels);
        assert_eq!(pixels, [255, 191, 0, 118, 0, 254, 213, 254]);
        invert_pixels(&mut pixels);
        assert_eq!(pixels, original);
    }

    #[test]
    fn png_export_applies_an_inversion_that_has_not_been_rendered_yet() {
        let exported = encode_png(Bgra { width: 1, height: 1, data: vec![11, 37, 199, 127] }, true).unwrap();
        let pixels = image::load_from_memory_with_format(&exported, image::ImageFormat::Png).unwrap().into_rgba8();
        assert_eq!(pixels.as_raw(), &[56, 218, 244, 127]);
    }

    #[test]
    fn file_stamp_detects_a_raw_replaced_at_the_same_path() {
        let path = std::env::temp_dir().join(format!("rf-look-file-stamp-{}.arw", std::process::id()));
        fs::write(&path, b"initial").unwrap();
        let initial = FileStamp::read(&path);
        fs::write(&path, b"replacement").unwrap();
        let replacement = FileStamp::read(&path);
        fs::remove_file(&path).unwrap();
        assert!(initial.is_some() && replacement.is_some());
        assert_ne!(initial, replacement);
        assert!(FileStamp::read(&path).is_none());
    }

    #[test]
    fn loader_reads_dimensions_skips_raw_and_cleanup_clears_it() {
        let mut viewer = ImageViewer::default();
        let loader = viewer.loader().expect("image viewer has a loader");

        let png_path = std::env::temp_dir().join(format!("rf-image-load-{}.png", std::process::id()));
        let png = encode_png(Bgra { width: 32, height: 16, data: vec![0; 32 * 16 * 4] }, false).expect("encode png");
        fs::write(&png_path, &png).expect("write temp png");
        viewer.take_loaded(loader(&probe(png_path.clone())));
        let _ = fs::remove_file(&png_path);
        #[cfg(windows)]
        assert_eq!(viewer.loaded.as_ref().and_then(|l| l.dims), Some((32, 16)));
        #[cfg(not(windows))]
        assert!(viewer.loaded.is_some());

        #[cfg(windows)]
        {
            let svg_path = std::env::temp_dir().join(format!("rf-image-load-{}.svg", std::process::id()));
            fs::write(&svg_path, b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"120\" height=\"80\"></svg>").expect("write temp svg");
            viewer.take_loaded(loader(&probe(svg_path.clone())));
            let _ = fs::remove_file(&svg_path);
            assert_eq!(viewer.loaded.as_ref().and_then(|l| l.dims), Some((120, 80)));
        }

        let raw_path = std::env::temp_dir().join(format!("rf-image-load-{}.arw", std::process::id()));
        fs::write(&raw_path, &png).expect("write temp raw");
        viewer.take_loaded(loader(&probe(raw_path.clone())));
        let _ = fs::remove_file(&raw_path);
        assert_eq!(viewer.loaded.as_ref().and_then(|l| l.dims), None);

        viewer.cleanup();
        assert!(viewer.loaded.is_none());
    }

    #[test]
    fn loader_returns_none_for_missing_and_invalid_images() {
        let mut viewer = ImageViewer::default();
        let loader = viewer.loader().expect("image viewer has a loader");

        let missing = std::env::temp_dir().join(format!("rf-image-missing-{}.png", std::process::id()));
        viewer.take_loaded(loader(&probe(missing)));
        assert_eq!(viewer.loaded.as_ref().and_then(|l| l.dims), None);

        let bad = std::env::temp_dir().join(format!("rf-image-bad-{}.png", std::process::id()));
        fs::write(&bad, b"not an image").expect("write temp bad image");
        viewer.take_loaded(loader(&probe(bad.clone())));
        let _ = fs::remove_file(&bad);
        assert_eq!(viewer.loaded.as_ref().and_then(|l| l.dims), None);

        viewer.cleanup();
        assert!(viewer.loaded.is_none());
    }
}
