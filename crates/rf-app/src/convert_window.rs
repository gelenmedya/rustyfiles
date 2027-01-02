//! The convert window (Shift+click on a picture format of "Dönüştür", or its "…" row): one picture of the selection before and after on
//! the left, with the size of the file, and what can be chosen on the right.
//!
//! WHY A WINDOW. What a quality of 70 does, or which background a see-through picture gets, was seen only after the files were made.
//! The picture and the fields need room side by side, more than a small file manager's window has.
//!
//! WHO DOES WHAT. The options and the reading of the boxes are `convert_pictures`, the picture with its line is `convert_split`, and the
//! result is worked out in a helper process that lives as long as this window (`convert_preview`). The window opens at once and the
//! picture comes when it is ready; converting waits for nothing. This file asks for a new picture in one place, while it is drawn
//! ([`ConvertWindow::try_out`]): whatever changed (a box, the format, the window's size, the part looked at), the question is another one.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt as _;
use gpui::*;
use rf_convert::{Metadata, PictureFormat, PictureOptions, written_size};
use rf_ui::input::{InputEvent, InputState};
use rf_ui::tokens::{icon, typography};
use rf_ui::{FluentBuilder as _, Icon, IconName as L, h_flex, v_flex};

use crate::convert_pictures::{METADATA, Row, forget_in, keep_in, kept, longest};
use crate::convert_preview::{Answer, Preview, Source, Target, View};
use crate::convert_split::{Pictures, Placed, Split, paint};
use crate::prompt::{segmented, text_box};
use crate::select_box::{Choice, select_box_fill};
use crate::settings_view::{SliderDefault, SliderSpec, icon_button, slider_dragged, slider_with_default};
use crate::t;
use crate::theme::{self, Palette};

/// The slider's number among the sliders of `settings_view`.
const SLIDER_ID: usize = 20;
/// The fields' column: the slider (220 px) and the box beside it, and the space around them.
const FIELDS_W: f32 = 340.;
/// A window as wide as this has room for a word beside the sizes while they are worked out. A narrower one goes without it: they are
/// dimmed then, and were broken by it.
const WIDE_FROM_W: f32 = 920.;

fn is_wide(window: &Window) -> bool {
    f32::from(window.viewport_size().width) >= WIDE_FROM_W
}

/// How long a failed preview may still be followed by a good one: a helper that ends is asked again in a new one, and its error is not
/// to flash up before that one answers.
const LATE: Duration = Duration::from_millis(300);

/// Opens the window for `items` (pictures, or folders of them), on the screen of `window`.
pub(crate) fn open(items: Vec<PathBuf>, format: PictureFormat, window: &Window, cx: &mut App) {
    let display = window.display(cx).map(|d| d.id());
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(display, size(px(980.), px(640.)), cx)),
        display_id: display,
        window_min_size: Some(size(px(720.), px(480.))),
        window_background: theme::cleartype_material(WindowBackgroundAppearance::MicaBackdrop),
        ..rf_ui::title_bar::window_options()
    };
    let opened = rf_ui::root::open(options, cx, move |window, cx| {
        // it often lies over a main window: with glass behind it, the glass must not bend its picture
        crate::glass::keep_out_of_capture(crate::look::window::hwnd_of(window));
        cx.new(|cx| ConvertWindow::new(items, format, window, cx))
    });
    if let Err(e) = opened {
        log::error!("convert window: {e:#}");
    }
}

/// An option that is closed until it is clicked, and says what is chosen.
#[derive(Clone, Copy, PartialEq)]
enum Fold {
    Background,
    Metadata,
    Frames,
}

/// The newest answer's sizes and pictures.
struct Outcome {
    format: Option<PictureFormat>,
    size: (u32, u32),
    bytes: u64,
    pictures: Pictures,
}

struct ConvertWindow {
    items: Vec<PathBuf>,
    /// The items in a few words.
    named: SharedString,
    format: PictureFormat,
    /// One for each row, also for those the format has no use for: what was typed is still there in the next format that has.
    boxes: Vec<(Row, Entity<InputState>)>,
    metadata: Metadata,
    first_frame_only: bool,
    open: Option<Fold>,
    /// Keep the options for a plain click on this format.
    keep: bool,
    focus: FocusHandle,
    slider: FocusHandle,
    glass: crate::glass_watch::WindowGlass,

    preview: Preview,
    /// The picture that is looked at and the size of its file, once found.
    source: Option<(PathBuf, u64)>,
    /// Its sides, once it was read.
    from: Option<(u32, u32)>,
    /// What was asked last, and whether its answer is still to come.
    asked: Option<(Target, View)>,
    waiting: bool,
    result: Option<Outcome>,
    failed: Option<SharedString>,
    /// Shows an error after [`LATE`].
    late: Option<Task<()>>,
    split: Split,
    placed: Option<Placed>,
    _tasks: [Task<()>; 2],
    _subs: Vec<Subscription>,
}

/// The picture shown for `items`: the first one that would be converted, with the size of its file.
fn first_picture(items: &[PathBuf], format: PictureFormat) -> Result<(PathBuf, u64), String> {
    let picture = if items.iter().all(|p| p.is_dir()) {
        crate::status_center::pictures_in(items, format).map_err(|e| e.to_string())?.into_iter().next()
    } else {
        items.first().cloned()
    };
    let picture = picture.ok_or_else(|| t!("Burada {format} biçimine dönüştürülecek resim yok").replace("{format}", format.label()))?;
    let bytes = std::fs::metadata(&picture).map_err(|e| e.to_string())?.len();
    Ok((picture, bytes))
}

impl ConvertWindow {
    fn new(items: Vec<PathBuf>, format: PictureFormat, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let options = kept(cx, format).unwrap_or_default();
        let mut boxes = Vec::new();
        let mut subs = Vec::new();
        for row in Row::ALL {
            let input = cx.new(|cx| InputState::new(window, cx).default_value(row.text(&options)));
            subs.push(cx.subscribe_in(&input, window, |this: &mut Self, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => this.convert(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }));
            boxes.push((row, input));
        }
        let (preview, mut answers) = Preview::new();
        let listen = cx.spawn(async move |this, cx| {
            while let Some(answer) = answers.next().await {
                if this.update(cx, |this, cx| this.answer(answer, cx)).is_err() {
                    return;
                }
            }
        });
        let list = items.clone();
        let find = cx.background_spawn(async move { first_picture(&list, format) });
        let find = cx.spawn(async move |this, cx| {
            let found = find.await;
            let _ = this.update(cx, |this, cx| {
                match found {
                    Ok(source) => this.source = Some(source),
                    Err(why) => this.failed = Some(why.into()),
                }
                cx.notify();
            });
        });
        let named = crate::status_center::named(&items);
        window.set_window_title(&format!("{}: {named}", t!("Dönüştür")));
        let this = Self {
            items,
            named: named.into(),
            format,
            boxes,
            metadata: options.metadata,
            first_frame_only: options.first_frame_only,
            open: None,
            keep: false,
            focus: cx.focus_handle(),
            slider: cx.focus_handle().tab_index(0).tab_stop(true),
            glass: Default::default(),
            preview,
            source: None,
            from: None,
            asked: None,
            waiting: false,
            result: None,
            failed: None,
            late: None,
            split: Split::default(),
            placed: None,
            _tasks: [listen, find],
            _subs: subs,
        };
        // Enter converts at once, and a number typed now goes into the first box
        this.enter(if format.lossy() { Row::Quality } else { Row::Side }, window, cx);
        this
    }

    fn input(&self, row: Row) -> &Entity<InputState> {
        // (there is one for each row)
        let at = Row::ALL.iter().position(|r| *r == row).unwrap_or(0);
        &self.boxes[at].1
    }

    fn text(&self, row: Row, cx: &App) -> SharedString {
        self.input(row).read(cx).value()
    }

    /// The keyboard into the box of `row`.
    fn enter(&self, row: Row, window: &mut Window, cx: &mut Context<Self>) {
        self.input(row).update(cx, |s, cx| {
            s.focus(window, cx);
            s.select_all(window, cx);
        });
    }

    fn put(&mut self, row: Row, text: impl Into<SharedString>, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.into();
        self.input(row).update(cx, |s, cx| s.set_value(text, window, cx));
        cx.notify();
    }

    /// The options as the window says them, or the first box that cannot be read and why.
    fn options(&self, cx: &App) -> Result<PictureOptions, (Row, String)> {
        let mut options = PictureOptions { metadata: self.metadata, first_frame_only: self.first_frame_only, ..Default::default() };
        for (row, input) in self.boxes.iter().filter(|(row, _)| row.counts(self.format)) {
            row.read(&input.read(cx).value(), self.format, &mut options).map_err(|why| (*row, why))?;
        }
        Ok(options)
    }

    /// The quality in its box, or the usual one when that is no quality.
    fn quality(&self, cx: &App) -> u8 {
        let mut options = PictureOptions::default();
        let _ = Row::Quality.read(&self.text(Row::Quality, cx), self.format, &mut options);
        options.quality
    }

    fn set_format(&mut self, format: PictureFormat, window: &mut Window, cx: &mut Context<Self>) {
        self.format = format;
        self.keep = false;
        // (4000 px is no size of an icon)
        if Row::Side.read(&self.text(Row::Side, cx), format, &mut PictureOptions::default()).is_err() {
            self.put(Row::Side, longest(format).to_string(), window, cx);
        }
        cx.notify();
    }

    fn convert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let options = match self.options(cx) {
            Ok(options) => options,
            Err((row, _)) => {
                if row == Row::Background {
                    self.open = Some(Fold::Background);
                }
                self.enter(row, window, cx);
                cx.notify();
                return;
            }
        };
        let format = self.format;
        if self.keep {
            crate::settings::update(cx, move |s| keep_in(s, format, options));
        }
        crate::status_center::convert_pictures(cx, self.items.clone(), format, options);
        // (and with the window the helper: it takes nothing from the conversion)
        window.remove_window();
    }

    /// Asks for the picture that is to be on the screen now, unless it was asked for already.
    fn try_out(&mut self, options: Option<PictureOptions>, scale: f32) {
        // (an icon holds nothing larger than its largest size, whatever the options say)
        let icon = (self.format == PictureFormat::Ico).then(|| longest(PictureFormat::Ico));
        let limits = |o: PictureOptions| PictureOptions { max_side: o.max_side.or(icon), ..o };
        let size = self.from.zip(options).map(|(from, options)| written_size(from, self.format, &limits(options))).or(self.result.as_ref().map(|r| r.size));
        self.placed = self.split.placed(size, scale);
        let (Some((path, _)), Some(options), Some(placed)) = (&self.source, options, self.placed) else { return };
        let question = (Target::Picture { format: self.format.ext().to_string(), options }, placed.view());
        if self.asked.as_ref() != Some(&question) {
            self.preview.ask(Source::Picture(path.clone().into_os_string()), question.0.clone(), question.1);
            self.asked = Some(question);
            self.waiting = true;
            self.late = None;
        }
    }

    fn answer(&mut self, answer: Answer, cx: &mut Context<Self>) {
        let Some((Target::Picture { format, .. }, view)) = self.asked.as_ref().filter(|_| self.preview.is_newest(&answer)) else { return };
        let (format, view) = (PictureFormat::of_ext(format), *view);
        match answer.result {
            Ok(shown) => {
                self.from = Some(shown.from);
                let ([x, y, w, h], _) = view.cut(shown.size);
                let (sw, sh) = (f64::from(shown.size.0), f64::from(shown.size.1));
                let part = [f64::from(x) / sw, f64::from(y) / sh, f64::from(w) / sw, f64::from(h) / sh];
                let result = image_of(shown.before).map(|before| Outcome {
                    format,
                    size: shown.size,
                    bytes: shown.bytes,
                    pictures: Pictures { part, before, after: shown.after.and_then(image_of) },
                });
                self.show(result, None, cx);
            }
            Err(why) => {
                log::warn!("convert preview: {why}");
                self.late = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(LATE).await;
                    let _ = this.update(cx, |this, cx| this.show(None, Some(why.into()), cx));
                }));
            }
        }
    }

    fn show(&mut self, result: Option<Outcome>, failed: Option<SharedString>, cx: &mut Context<Self>) {
        (self.waiting, self.failed, self.late) = (false, failed, None);
        // (GPUI keeps a picture that was drawn until it is told)
        if let Some(old) = std::mem::replace(&mut self.result, result) {
            cx.defer(move |cx| {
                for image in std::iter::once(old.pictures.before).chain(old.pictures.after) {
                    cx.drop_image(image, None);
                }
            });
        }
        cx.notify();
    }
}

fn image_of(p: rf_win::thumbs::Bgra) -> Option<Arc<RenderImage>> {
    let pixels = image::RgbaImage::from_raw(p.width, p.height, p.data)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
}

/// A word on the picture.
fn tag(text: impl Into<SharedString>) -> Div {
    div().px_2().py_1().rounded(theme::RADIUS_SM).bg(black().opacity(0.6)).text_color(white()).text_xs().child(text.into())
}

/// A box with a tick.
fn tick(on: bool, p: &Palette) -> Div {
    div()
        .size(px(16.))
        .flex_shrink_0()
        .rounded(px(4.))
        .border_1()
        .border_color(if on { p.accent } else { p.text_tertiary })
        .when(on, |d| d.bg(p.accent).flex().items_center().justify_center().child(Icon::new(L::Check).size(icon::XS).text_color(p.accent_text)))
}

/// A row that is clicked, or reached with Tab and pressed with Space or Enter.
fn row(id: impl Into<ElementId>, p: &Palette) -> Stateful<Div> {
    let (hover, ring) = (p.hover, p.accent);
    h_flex()
        .id(id)
        .h(px(32.))
        .px_2()
        .gap_2()
        .items_center()
        .rounded(theme::RADIUS_SM)
        .border_1()
        .border_color(transparent_black())
        .text_sm()
        .cursor_pointer()
        .tab_index(0)
        .hover(move |s| s.bg(hover))
        .focus_visible(move |s| s.border_color(ring))
}

fn button(id: &'static str, label: &'static str, primary: bool, p: &Palette) -> Stateful<Div> {
    let p = *p;
    div()
        .id(id)
        .min_w(px(96.))
        .h(px(32.))
        .px_4()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(theme::RADIUS_SM)
        .text_sm()
        .cursor_pointer()
        .border_2()
        .border_color(transparent_black())
        .tab_index(0)
        .focus_visible(move |s| s.border_color(p.text))
        .when(primary, |d| d.bg(p.accent).text_color(p.accent_text).hover(move |s| p.dialog_primary_hover(s)).active(move |s| s.bg(p.dialog_colored_button(p.accent, true))))
        .when(!primary, |d| d.bg(p.hover).hover(move |s| s.bg(p.dialog_button_hover())).active(move |s| s.bg(p.dialog_button_pressed())))
        .child(label)
}

fn caption(text: &'static str, p: &Palette) -> Div {
    div().text_xs().text_color(p.text_secondary).child(text)
}

// ---- the picture's side

impl ConvertWindow {
    fn picture(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let room = self.split.room.clone();
        let (line, dark) = (self.split.line, p.dark);
        let drawn = self.placed.zip(self.result.as_ref().map(|r| r.pictures.clone()));
        let split = drawn.as_ref().is_some_and(|(_, pictures)| pictures.after.is_some());
        let message: Option<SharedString> = match (&self.failed, &self.result) {
            (Some(why), _) => Some(format!("{}: {why}", t!("Önizleme hazırlanamadı")).into()),
            (None, None) => Some(t!("Hesaplanıyor…").into()),
            (None, Some(_)) => None,
        };
        div()
            .id("convert-picture")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .rounded(theme::RADIUS_SM)
            .bg(p.card_bg)
            .map(|d| if self.split.one_to_one { d.cursor_grab() } else { d.cursor_ew_resize() })
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                this.split.press(ev.position);
                cx.notify();
            }))
            .child(
                canvas(
                    move |b, window, _| {
                        // the picture is asked for at the size of its room, which is known only now
                        if room.replace(b).size != b.size {
                            window.request_animation_frame();
                        }
                    },
                    move |b, _, window, _| {
                        if let Some((placed, pictures)) = &drawn {
                            paint(b, *placed, pictures, line, dark, window);
                        }
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
            .when(split, |d| {
                d.child(crate::rtl::from_the_left(div()).p_2().child(tag(t!("Öncesi"))))
                    .child(div().absolute().top_0().right_0().p_2().child(tag(t!("Sonrası"))))
                    .child(
                        div()
                            .absolute()
                            .left(relative(line))
                            .top(relative(0.5))
                            .ml(px(-14.))
                            .mt(px(-14.))
                            .size(px(28.))
                            .rounded_full()
                            .bg(white())
                            .border_1()
                            .border_color(crate::convert_split::line_edge())
                            .shadow_md()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_ew_resize()
                            .child(Icon::new(L::MoveHorizontal).size(icon::SM).text_color(black())),
                    )
            })
            .when(self.result.as_ref().is_some_and(|r| r.format == Some(self.format)) && !split, |d| {
                d.child(div().absolute().left_0().right_0().bottom_0().p_2().flex().justify_center().child(tag(t!("Bu bilgisayar bu biçimi gösteremiyor. Dosya yine de yazılır."))))
            })
            .children(message.map(|m| {
                div().absolute().inset_0().p_4().flex().items_center().justify_center().text_sm().text_color(p.text_secondary).child(div().min_w_0().text_center().child(m))
            }))
            .into_any_element()
    }

    /// The sizes before and after.
    fn sizes(&self, wide: bool, p: &Palette) -> AnyElement {
        let side = |title: &'static str, bytes: Option<u64>, size: Option<(u32, u32)>, kind: String, color: Hsla| {
            let sides = size.map(|(w, h)| format!("{w} × {h}, ")).unwrap_or_default();
            v_flex()
                .min_w_0()
                .child(caption(title, p))
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).whitespace_nowrap().text_color(color).child(bytes.map_or_else(|| "–".to_string(), rf_core::format::size)))
                .child(div().text_xs().text_color(p.text_secondary).truncate().child(format!("{sides}{kind}")))
        };
        let kind = self.source.as_ref().map(|(path, _)| rf_convert::ext_of(path).to_uppercase()).unwrap_or_default();
        // (another format's size says nothing about this one: a dash until its own is there)
        let result = self.result.as_ref().filter(|r| r.format == Some(self.format));
        // (an icon is a square around the picture)
        let square = |(w, h): (u32, u32)| if self.format == PictureFormat::Ico { (w.max(h), w.max(h)) } else { (w, h) };
        // (the last result stays while the next one is worked out, dimmed: it is not what the options say)
        let after = if self.waiting { p.text_tertiary } else { p.accent };
        // (of several pictures one is tried: its name, so that its size is not taken for that of all of them)
        let name = self.source.as_ref().filter(|(path, _)| self.items != std::slice::from_ref(path)).and_then(|(path, _)| path.file_name()).map(|n| n.to_string_lossy());
        let sizes = h_flex()
            .gap_6()
            .items_center()
            .child(side(t!("Öncesi"), self.source.as_ref().map(|s| s.1), self.from, kind, p.text))
            .child(Icon::new(L::ArrowRight).size(icon::MD).text_color(p.text_tertiary))
            .child(side(t!("Sonrası"), result.map(|r| r.bytes), result.map(|r| square(r.size)), self.format.label().to_string(), after))
            .child(div().flex_1())
            .when(wide && self.waiting && self.result.is_some(), |d| d.child(caption(t!("Hesaplanıyor…"), p)));
        v_flex()
            .flex_shrink_0()
            .px_4()
            .py_2()
            .gap_1()
            .rounded(theme::RADIUS_SM)
            .bg(p.hover)
            .children(name.map(|n| div().text_xs().text_color(p.text_secondary).truncate().child(t!("İlk resim: {name}").replace("{name}", &n))))
            .child(sizes)
            .into_any_element()
    }
}

// ---- the fields' side

impl ConvertWindow {
    fn text_field(&self, row: Row, suffix: Option<AnyElement>, window: &Window, cx: &App, p: &Palette) -> rf_ui::input::Input {
        let input = self.input(row);
        let wrong = row.read(&self.text(row, cx), self.format, &mut PictureOptions::default()).is_err();
        let border = if wrong {
            p.danger
        } else if input.read(cx).focus_handle(cx).is_focused(window) {
            p.accent
        } else {
            p.border
        };
        text_box(input, false, suffix, border, p)
    }

    /// What is wrong with the box of `row`.
    fn wrong(&self, row: Row, cx: &App, p: &Palette) -> Option<Div> {
        let why = row.read(&self.text(row, cx), self.format, &mut PictureOptions::default()).err()?;
        Some(div().text_xs().text_color(p.danger).child(why))
    }

    fn quality_field(&self, window: &Window, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let (handle, me, read) = (window.window_handle(), cx.weak_entity(), cx.weak_entity());
        let spec = SliderSpec {
            id: SLIDER_ID,
            max: 99,
            big: 10,
            get: Rc::new(move |cx| read.upgrade().map_or(0, |w| w.read(cx).quality(cx).saturating_sub(1))),
            apply: Rc::new(move |at, cx| {
                let me = me.clone();
                // (a box is filled by its window, which is busy with this step of the slider)
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, cx| me.update(cx, |w, cx| w.put(Row::Quality, (at + 1).to_string(), window, cx)));
                });
            }),
            release: None,
        };
        let usual = PictureOptions::default().quality;
        let usual = SliderDefault { at: usual.saturating_sub(1), words: usual.to_string(), back: None };
        let slider = slider_with_default(spec, Some(usual), p, self.quality(cx).saturating_sub(1), self.slider.clone(), slider_dragged(cx, SLIDER_ID));
        v_flex()
            .gap_1()
            .child(caption(Row::Quality.label(self.format), p))
            .child(h_flex().gap_3().items_center().child(slider).child(div().flex_1().min_w_0().child(self.text_field(Row::Quality, None, window, cx, p))))
            .children(self.wrong(Row::Quality, cx, p))
            .into_any_element()
    }

    fn side_field(&self, window: &Window, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let picks = Row::Side.picks(self.format);
        let on = Row::Side.picked(&self.text(Row::Side, cx), self.format);
        let label = on.and_then(|i| picks.get(i)).map_or_else(|| t!("Özel").into(), |(label, _)| label.clone());
        let me = cx.weak_entity();
        let choices = move |_: &App| -> Vec<Choice> {
            let choice = |(i, (label, text)): (usize, &(SharedString, String))| {
                let (me, text) = (me.clone(), text.clone());
                Choice::new(label.clone(), on == Some(i), move |window, cx| {
                    let _ = me.update(cx, |w, cx| w.put(Row::Side, text.clone(), window, cx));
                })
            };
            picks.iter().enumerate().map(choice).collect()
        };
        let unit = div().flex_shrink_0().pl_1().text_sm().text_color(p.text_tertiary).child("px").into_any_element();
        v_flex()
            .gap_1()
            .child(caption(Row::Side.label(self.format), p))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().min_w_0().child(select_box_fill("convert-side", p, label, 32., choices)))
                    .child(div().w(px(110.)).flex_shrink_0().child(self.text_field(Row::Side, Some(unit), window, cx, p))),
            )
            .children(self.wrong(Row::Side, cx, p))
            .into_any_element()
    }

    fn format_field(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let (me, on) = (cx.weak_entity(), self.format);
        let choices = move |_: &App| -> Vec<Choice> {
            let choice = |format: PictureFormat| {
                let me = me.clone();
                Choice::new(format.label(), format == on, move |window, cx| {
                    let _ = me.update(cx, |w, cx| w.set_format(format, window, cx));
                })
            };
            PictureFormat::ALL.map(choice).into()
        };
        // these hold more than the converter writes
        let hdr = self.source.as_ref().is_some_and(|(path, _)| matches!(rf_convert::ext_of(path).as_str(), "exr" | "hdr"));
        v_flex()
            .gap_1()
            .child(caption(t!("Biçim"), p))
            .child(select_box_fill("convert-format", p, on.label(), 32., choices))
            .when(hdr, |d| d.child(caption(t!("Renk başına 8 bit yazılır, HDR aralığı olmadan"), p)))
            .into_any_element()
    }

    /// The row of a [`Fold`] with what is chosen in it, and its content when it is open.
    fn fold(&self, (fold, icon_name, title): (Fold, L, &'static str), chosen: impl IntoElement, content: impl FnOnce() -> Div, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let open = self.open == Some(fold);
        v_flex()
            .child(
                row(("convert-fold", fold as usize), p)
                    .child(Icon::new(icon_name).size(icon::SM).text_color(p.text_secondary))
                    // (when both do not fit, what is chosen is cut: the open list has it whole)
                    .child(div().flex_shrink_0().child(title))
                    .child(h_flex().flex_1().min_w_0().justify_end().text_color(p.text_secondary).child(div().min_w_0().truncate().child(chosen)))
                    .child(Icon::new(if open { L::ChevronDown } else { L::ChevronRight }).size(icon::SM).text_color(p.text_tertiary))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open = (this.open != Some(fold)).then_some(fold);
                        cx.notify();
                    })),
            )
            .when(open, |d| d.child(content().pl_6().pb_2()))
            .into_any_element()
    }

    fn background_field(&self, window: &Window, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let text = self.text(Row::Background, cx);
        let picks = Row::Background.picks(self.format);
        let on = Row::Background.picked(&text, self.format);
        let label = on.and_then(|i| picks.get(i)).map_or_else(|| text.clone(), |(label, _)| label.clone());
        let swatch = || rf_win::accent::parse_hex(&text).map(|c| div().flex_shrink_0().size(px(14.)).rounded(px(3.)).border_1().border_color(p.border).bg(rgb(c)));
        let mut rows: Vec<AnyElement> = Vec::new();
        for (i, (label, text)) in picks.into_iter().enumerate() {
            rows.push(
                row(("convert-background", i), p)
                    .child(div().flex_1().child(label))
                    .when(on == Some(i), |d| d.child(Icon::new(L::Check).size(icon::SM).text_color(p.accent)))
                    .on_click(cx.listener(move |this, _, window, cx| this.put(Row::Background, text.clone(), window, cx)))
                    .into_any_element(),
            );
        }
        let field = self.text_field(Row::Background, swatch().map(IntoElement::into_any_element), window, cx, p);
        let wrong = self.wrong(Row::Background, cx, p);
        let chosen = h_flex().gap_2().items_center().children(swatch()).child(label);
        self.fold(
            (Fold::Background, L::Palette, Row::Background.label(self.format)),
            chosen,
            || v_flex().children(rows).child(div().px_2().pt_1().child(field)).children(wrong),
            p,
            cx,
        )
    }

    /// A [`Fold`] whose content is a list to choose from.
    fn list_field(
        &self,
        head: (Fold, L, &'static str),
        labels: &[&'static str],
        on: usize,
        p: &Palette,
        cx: &mut Context<Self>,
        pick: impl Fn(&mut Self, usize) + Copy + 'static,
    ) -> AnyElement {
        let mut rows = Vec::new();
        for (i, label) in labels.iter().enumerate() {
            rows.push(
                row(SharedString::from(format!("convert-list-{}-{i}", head.0 as usize)), p)
                    .child(div().flex_1().min_w_0().truncate().child(*label))
                    .when(on == i, |d| d.child(Icon::new(L::Check).size(icon::SM).text_color(p.accent)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        pick(this, i);
                        cx.notify();
                    })),
            );
        }
        self.fold(head, labels.get(on).copied().unwrap_or_default(), || v_flex().children(rows), p, cx)
    }

    fn fields(&self, window: &Window, p: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut fields = vec![self.format_field(p, cx)];
        if Row::Quality.counts(self.format) {
            fields.push(self.quality_field(window, p, cx));
        }
        fields.push(self.side_field(window, p, cx));
        let mut folds = Vec::new();
        if Row::Background.counts(self.format) {
            folds.push(self.background_field(window, p, cx));
        }
        // the camera's notes, for the formats that can hold them
        if matches!(self.format, PictureFormat::Jpeg | PictureFormat::Png | PictureFormat::Webp) {
            let labels = [t!("Kaldır"), t!("Konum hariç sakla"), t!("Hepsini sakla")];
            let on = METADATA.iter().position(|m| *m == self.metadata).unwrap_or(0);
            folds.push(self.list_field((Fold::Metadata, L::Tag, t!("Üst veri (EXIF)")), &labels, on, p, cx, |this, i| {
                this.metadata = METADATA.get(i).copied().unwrap_or_default();
            }));
        }
        // the frames of an animated picture, for the formats that can hold them
        if rf_convert::holds_animation(self.format) {
            let labels = [t!("Tüm kareler"), t!("Yalnızca ilk kare")];
            folds.push(self.list_field((Fold::Frames, L::Layers, t!("Kareler")), &labels, usize::from(self.first_frame_only), p, cx, |this, i| this.first_frame_only = i == 1));
        }
        if !folds.is_empty() {
            fields.push(div().h(px(1.)).flex_shrink_0().bg(p.divider).into_any_element());
            fields.push(v_flex().children(folds).into_any_element());
        }
        fields
    }

    fn footer(&self, ready: bool, p: &Palette, cx: &mut Context<Self>) -> Div {
        let format = self.format;
        let reset = kept(cx, format).is_some().then(|| {
            let me = cx.weak_entity();
            icon_button("convert-reset", p, L::RotateCcw, t!("Varsayılanı sıfırla"), move |window, cx| {
                crate::settings::update(cx, move |s| forget_in(s, format));
                let _ = me.update(cx, |w, cx| {
                    let usual = PictureOptions::default();
                    for row in Row::ALL {
                        w.put(row, row.text(&usual), window, cx);
                    }
                    (w.metadata, w.first_frame_only) = (usual.metadata, usual.first_frame_only);
                    // (this button goes away, and with it the keyboard: Esc and Enter would do nothing)
                    window.focus(&w.focus, cx);
                });
            })
        });
        h_flex()
            .flex_shrink_0()
            .px_5()
            .py_3()
            .gap_2()
            .items_center()
            .border_t_1()
            .border_color(p.divider)
            .child(
                // (a long language takes a second line in a small window)
                row("convert-keep", p)
                    .h_auto()
                    .min_h(px(32.))
                    .min_w_0()
                    .child(tick(self.keep, p))
                    .child(div().min_w_0().child(t!("Menüden {format} seçildiğinde bu ayarları kullan").replace("{format}", format.label())))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.keep = !this.keep;
                        cx.notify();
                    })),
            )
            .children(reset)
            .child(div().flex_1())
            .child(button("convert-go", t!("Dönüştür"), true, p).when(!ready, |d| d.opacity(0.5)).on_click(cx.listener(|this, _, window, cx| this.convert(window, cx))))
            .child(button("convert-cancel", t!("İptal"), false, p).on_click(|_, window, _| window.remove_window()))
    }
}

impl Render for ConvertWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let material = theme::cleartype_material(WindowBackgroundAppearance::MicaBackdrop);
        let p = Palette::for_window(window).on_material(material, window);
        self.glass.sync(theme::window_glass(), p.dark, material, window, cx, |w: &mut Self| &mut w.glass);
        let options = self.options(cx).ok();
        self.try_out(options, window.scale_factor());

        let zoom = cx.weak_entity();
        let look = segmented("convert-zoom", &[t!("Ekrana sığdır").into(), crate::i18n::pct(100.).into()], usize::from(self.split.one_to_one), &p, move |i, _, cx| {
            let _ = zoom.update(cx, |w, cx| {
                w.split.one_to_one = i == 1;
                cx.notify();
            });
        });
        let left = v_flex()
            .flex_1()
            .min_w_0()
            .p_4()
            .gap_3()
            .child(self.picture(&p, cx))
            .child(h_flex().flex_shrink_0().child(look.w(px(220.))))
            .child(self.sizes(is_wide(window), &p));
        let right = v_flex()
            .id("convert-fields")
            .w(px(FIELDS_W))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .p_5()
            .gap_4()
            .border_l_1()
            .border_color(p.divider)
            .children(self.fields(window, &p, cx));
        let title = h_flex()
            // (beside the window's own buttons)
            .w((window.viewport_size().width - px(190.)).max(px(120.)))
            .overflow_hidden()
            .gap_2()
            .child(div().flex_shrink_0().child(t!("Dönüştür")))
            .child(div().min_w_0().truncate().text_color(p.text_secondary).child(self.named.clone()));

        v_flex()
            .relative()
            .size_full()
            // (without a material behind it the content's thin wash lies on the window's own ground, issue 6397)
            .bg(if p.window_bg.a >= 1.0 { p.window_bg.blend(p.content_bg) } else { p.content_bg })
            .text_color(p.text)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| match ev.keystroke.key.as_str() {
                "escape" => window.remove_window(),
                // (a box tells of its Enter itself, and a button that has the keyboard is pressed by it)
                "enter" if !ev.is_held && (this.focus.is_focused(window) || this.slider.is_focused(window)) => this.convert(window, cx),
                _ => {}
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                if this.split.drag(ev, this.placed, window.scale_factor()) {
                    cx.notify();
                }
            }))
            .child(p.title_bar(theme::TITLEBAR_H, typography::CAPTION.apply(title)))
            .child(h_flex().flex_1().min_h_0().items_stretch().child(left).child(right))
            .child(self.footer(options.is_some(), &p, cx))
            // (menus and lists are drawn inside the window on Linux, by the window that opened them)
            .children(crate::fluent_menu::current(window, cx))
            .children(crate::select_box::overlay(window, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::first_picture;
    use rf_convert::PictureFormat;

    #[test]
    fn the_first_picture_that_would_be_converted_is_shown() {
        let dir = std::env::temp_dir().join(format!("rf-convert-window-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("empty")).unwrap();
        for (name, bytes) in [("a.jpg", 1), ("b.png", 2), ("c.exr", 3), ("notes.txt", 4)] {
            std::fs::write(dir.join(name), vec![0; bytes]).unwrap();
        }
        let of = |items: &[&str], format| {
            let items: Vec<_> = items.iter().map(|n| dir.join(n)).collect();
            first_picture(&items, format).ok().map(|(p, bytes)| (p.strip_prefix(&dir).unwrap().to_path_buf(), bytes))
        };
        assert_eq!(of(&["c.exr", "b.png"], PictureFormat::Jpeg), Some(("c.exr".into(), 3)));
        assert_eq!(of(&[""], PictureFormat::Jpeg), Some(("b.png".into(), 2)), "a JPEG in a folder is not made again");
        assert_eq!(of(&["empty"], PictureFormat::Jpeg), None);
        assert_eq!(of(&["gone.png"], PictureFormat::Jpeg), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
