//! The player's controls: one strip that lies under the picture, never on it.
//!
//! Only looks are decided here. The strip is given plain values ([`Shown`]) and says what was asked for ([`Ask`]): what a click does is
//! decided by whoever shows it.

use std::cell::Cell;
use std::rc::Rc;

use gpui::*;
use rf_ui::input::InputState;
use rf_ui::{FluentBuilder as _, Icon, IconName as L, h_flex, v_flex};
use rf_win::look::frame::Fault;

use super::bubble::{self, Under};
use super::player::{Halt, Note, Options, Player, SPEEDS};
use super::timeline::Timeline;
use crate::settings::SequenceEnd;
use crate::t;

/// The strip's height.
pub const HEIGHT: f32 = 40.;

/// Below this width only the button, the frame and the line are left.
const NARROW: f32 = 520.;

/// Below this one there is no room for the last frame's number either.
const ROOM_FOR_THE_LAST: f32 = 360.;

/// Below this one the button for the film's end goes too.
const NARROWEST: f32 = 280.;

/// The field that is open in the place of what it changes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Frame,
    Speed,
}

/// What the strip shows.
pub struct Shown {
    /// The film's length, and the place in it.
    pub len: usize,
    pub at: usize,
    pub playing: bool,
    pub options: Options,
    /// The frame's number, and the letters the longest number has.
    pub number: SharedString,
    pub digits: usize,
    /// The last frame's number, and which frame of how many is on the screen (kept by the player: the hint that says it goes on
    /// counting while it is up).
    pub last: SharedString,
    pub count: Rc<Cell<(i64, i64)>>,
    /// The runs of frames that wait ready (first, how many), and of the ones that are missing or damaged (the last is true).
    pub ready: Vec<(usize, usize)>,
    pub marks: Vec<(usize, usize, bool)>,
    /// How many frames are missing or damaged.
    pub problems: usize,
    /// What there is to say, and how much it matters.
    pub words: Option<(SharedString, Weight)>,
    /// The frame under the pointer.
    pub hover: Option<Under>,
    pub field: Option<(Field, Entity<InputState>)>,
    pub speeds_open: bool,
    /// Where the line of time is on the screen; the strip writes it down for the pointer.
    pub track: Rc<Cell<Option<Bounds<Pixels>>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    /// The film runs slower than it should.
    Slow,
    /// Some frames have a problem, somewhere.
    Problems,
    /// Something is wrong here and now: it is said in a narrow strip too.
    Now,
}

/// What was asked for with the mouse or in a field.
#[derive(Clone, Copy)]
pub enum Ask {
    Toggle,
    Step(isize),
    /// The pointer was pressed on the line of time, moved on it with the button down (`None`: the button is up), and let go.
    Press(usize),
    Drag(Option<usize>),
    LetGo,
    Hover(Option<usize>),
    NextProblem,
    Choose(Options),
    OpenField(Field),
    /// Whether what was typed counts.
    CloseField(bool),
    ToggleSpeeds,
    CloseSpeeds,
}

type Answer = Rc<dyn Fn(Ask, &mut Window, &mut App)>;

struct FrameDrag;
struct FrameGhost;
impl Render for FrameGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// What is wrong with one frame, in words.
pub fn note_text(line: &Timeline, note: Note) -> String {
    let text = match note.fault {
        Fault::Missing => t!("Kare {n} yok"),
        Fault::Locked => t!("Kare {n} başka bir programda açık"),
        Fault::Unfinished => t!("Kare {n} henüz yazılıyor"),
        Fault::Unreachable => t!("Kare {n}: sürücü yanıt vermiyor"),
        Fault::Damaged => t!("Kare {n} bozuk"),
        Fault::TooLarge => t!("Kare {n} çok büyük"),
    };
    text.replace("{n}", &line.number_text(note.number))
}

pub fn halt_text(halt: Halt) -> &'static str {
    match halt {
        Halt::FolderGone => t!("Klasöre ulaşılamıyor"),
        Halt::NothingReads => t!("Hiçbir kare okunamıyor"),
    }
}

/// The colours over a dark or a light picture background.
#[derive(Clone, Copy)]
struct Colours {
    text: Hsla,
    faint: Hsla,
    track: Hsla,
    hover: Hsla,
    ready: Hsla,
    wrong: Hsla,
}

impl Colours {
    fn new(light: bool) -> Self {
        let on = if light { 0. } else { 1. };
        Self {
            text: if light { rgb(0x1a1a1a).into() } else { rgb(0xf0f0f0).into() },
            faint: hsla(0., 0., on, 0.6),
            track: hsla(0., 0., on, 0.2),
            hover: hsla(0., 0., on, 0.1),
            ready: hsla(0., 0., on, 0.45),
            wrong: if light { rgb(0xc4271c).into() } else { rgb(0xff6b5e).into() },
        }
    }
}

/// Neighbouring slots of one kind as runs, so that a hole of a hundred frames is one mark: (first, how many, damaged).
fn marks(line: &Timeline, faulty: &[(usize, Fault)]) -> Vec<(usize, usize, bool)> {
    let mut out: Vec<(usize, usize, bool)> = Vec::new();
    let mut put = |slot: usize, damaged: bool| match out.last_mut() {
        Some((first, n, kind)) if *kind == damaged && *first + *n == slot => *n += 1,
        _ => out.push((slot, 1, damaged)),
    };
    (0..line.len()).filter(|s| line.file_at(*s).is_none()).for_each(|s| put(s, false));
    faulty.iter().filter(|(s, _)| line.file_at(*s).is_some()).for_each(|(s, _)| put(*s, true));
    out
}

/// The strip of a player. `width` is what it has; `pictures`, whether the bubble over the line has a picture of the frame too.
pub fn bar(player: &Entity<Player>, light: bool, width: f32, pictures: bool, cx: &mut App) -> AnyElement {
    let shown = player.update(cx, |p, cx| p.on_the_bar(pictures, cx));
    let player = player.clone();
    strip(shown, light, width, Rc::new(move |ask, window, cx| player.update(cx, |p, cx| p.asked_for(ask, window, cx))), cx)
}

impl Player {
    /// What its strip shows now. It is asked for this whenever the strip is drawn, so the film is known to be seen.
    fn on_the_bar(&mut self, pictures: bool, cx: &mut Context<Self>) -> Shown {
        self.seen(cx);
        self.count.set(self.line().count_at(self.slot()));
        let hover = self.under_the_pointer(pictures, cx);
        let slow = self.too_slow(std::time::Instant::now());
        let line = self.line();
        let faulty = self.faulty();
        let problems = line.missing as usize + faulty.iter().filter(|(s, _)| line.file_at(*s).is_some()).count();
        // what is wrong right now, else how much is wrong at all
        let words = if let Some(halt) = self.halt() {
            Some((halt_text(halt).into(), Weight::Now))
        } else if let Some(note) = self.note() {
            Some((note_text(line, note).into(), Weight::Now))
        } else if let Some(n) = slow {
            Some((t!("{n} / {fps} kare/sn").replace("{n}", &n.to_string()).replace("{fps}", &speed_text(self.fps())).into(), Weight::Slow))
        } else {
            (problems > 0).then(|| (t!("Sorunlu kare: {n}").replace("{n}", &problems.to_string()).into(), Weight::Problems))
        };
        Shown {
            len: line.len(),
            at: self.slot(),
            playing: self.playing(),
            options: self.options(),
            number: line.number_text(self.number()).into(),
            digits: line.number_text(line.range.0).len().max(line.number_text(line.range.1).len()),
            last: line.number_text(line.range.1).into(),
            count: self.count.clone(),
            ready: self.in_memory(),
            marks: marks(line, &faulty),
            problems,
            words,
            hover,
            field: self.field(),
            speeds_open: self.speeds_open,
            track: self.track.clone(),
        }
    }

    fn asked_for(&mut self, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        match ask {
            Ask::Toggle => self.toggle(cx),
            Ask::Step(by) => self.step(by, cx),
            Ask::Press(slot) => self.scrub(slot, cx),
            // (every strip hears of a drag, also of one that began on another)
            Ask::Drag(_) if !self.scrubbing() => {}
            Ask::Drag(Some(slot)) => {
                self.set_hover(Some(slot), cx);
                self.scrub(slot, cx);
            }
            Ask::Drag(None) | Ask::LetGo => self.end_scrub(cx),
            Ask::Hover(slot) => self.set_hover(slot, cx),
            Ask::NextProblem => self.next_problem(cx),
            Ask::Choose(options) => {
                // (the list closes when a speed was chosen in it, and stays for the choices under them)
                let now = self.options();
                self.speeds_open &= (options.end, options.every_frame) != (now.end, now.every_frame);
                self.choose(options, cx);
            }
            Ask::OpenField(field) => self.open_entry(field, window, cx),
            Ask::CloseField(go) => self.close_entry(go, window, cx),
            Ask::ToggleSpeeds => self.toggle_speeds(cx),
            Ask::CloseSpeeds => self.close_speeds(cx),
        }
        // the field for a speed is in the list and goes with it, however that was closed: an open one keeps the player's keys to itself
        if !self.speeds_open && self.field().is_some_and(|(field, _)| field == Field::Speed) {
            self.close_entry(false, window, cx);
        }
    }
}

/// The strip itself.
fn strip(shown: Shown, light: bool, width: f32, answer: Answer, cx: &App) -> AnyElement {
    let accent = cx.global::<rf_ui::Theme>().accent;
    let c = Colours::new(light);
    let narrow = width < NARROW;
    let Shown { playing, options, digits, problems, .. } = shown;
    // (in a narrow pane there is room for one of them: what is wrong takes the speed's place)
    let words = shown.words.clone().filter(|(_, weight)| !narrow || *weight == Weight::Now);
    let say = words.is_some();
    let field_of = |field: Field| shown.field.as_ref().filter(|(f, _)| *f == field).map(|(_, input)| input.clone());
    // an answer to a click
    let ask = |what: Ask| {
        let answer = answer.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| answer(what, window, cx)
    };
    let button = |id: &'static str, icon: L, tip: &'static str| {
        div()
            .id(id)
            .size(px(30.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .hover(move |s| s.bg(c.hover))
            .child(Icon::new(icon).size(rf_ui::tokens::icon::MD).text_color(c.text))
            .tooltip(move |_, cx| rf_ui::tooltip::text(&SharedString::from(tip), cx))
    };
    // (a click goes on to the next of the three)
    let (end_icon, next_end) = match options.end {
        SequenceEnd::Loop => (L::Repeat, SequenceEnd::BackAndForth),
        SequenceEnd::BackAndForth => (L::ArrowLeftRight, SequenceEnd::Once),
        SequenceEnd::Once => (L::ArrowRight, SequenceEnd::Loop),
    };
    h_flex()
        .id("sequence-bar")
        .relative()
        .w_full()
        .h(px(HEIGHT))
        // (in a pane with more than fits it was pressed flat, and moved when something below it came or went)
        .flex_shrink_0()
        .px_2()
        .gap_2()
        .items_center()
        .text_xs()
        .text_color(c.text)
        // the picture above is dragged and zoomed with the mouse: what happens on the strip is the strip's
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .when(!narrow, |d| {
            d.child(button("sequence-back", L::SkipBack, t!("Önceki kare (←)\n10 kare geri: Shift+←\nÖnceki dosya: ↑")).on_click(ask(Ask::Step(-1))))
        })
        .child(
            // (one text for both: a tooltip that is up when the button is clicked would go on saying the other)
            button("sequence-play", if playing { L::Pause } else { L::Play }, t!("Oynat ya da duraklat (K)\nGeri oynat: J, ileri oynat: L"))
                .on_click(ask(Ask::Toggle)),
        )
        .when(!narrow, |d| {
            d.child(button("sequence-on", L::SkipForward, t!("Sonraki kare (→)\n10 kare ileri: Shift+→\nSonraki dosya: ↓")).on_click(ask(Ask::Step(1))))
        })
        .child(match field_of(Field::Frame) {
            Some(input) => field(&answer, &input, 7.2 * digits as f32 + 34.),
            None => div()
                .id("sequence-number")
                .flex_shrink_0()
                .px_1()
                .py_0p5()
                .rounded(px(5.))
                // (as wide as the longest number: the line beside it must not move while the numbers run)
                .min_w(px(7.2 * digits as f32 + 12.))
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .hover(move |s| s.bg(c.hover))
                .tooltip(|_, cx| rf_ui::tooltip::text(&SharedString::from(t!("Kare numarası yaz (F)\nİlk ve son kare: Home, End")), cx))
                .on_click(ask(Ask::OpenField(Field::Frame)))
                .child(shown.number.clone())
                .into_any_element(),
        })
        .child(track(&shown, c, accent, &answer))
        .when_some(words, |d, (words, weight)| {
            d.child(
                div()
                    .id("sequence-problem")
                    .flex_shrink_0()
                    .max_w(relative(0.45))
                    // (as wide for one frame's fault as for how many there are: the two come in turn while the film runs, and the line beside
                    // them must not change its length each time)
                    .when(!narrow, |d| d.min_w(px(150.)).text_right())
                    .px_2()
                    .py_1()
                    .rounded(px(6.))
                    .truncate()
                    .text_color(if weight == Weight::Slow { c.faint } else { c.wrong })
                    .when(problems > 0, |d| {
                        d.cursor_pointer()
                            .hover(move |s| s.bg(c.hover))
                            .tooltip(|_, cx| rf_ui::tooltip::text(&SharedString::from(t!("Sonraki sorunlu kareye git (N)")), cx))
                            .on_click(ask(Ask::NextProblem))
                    })
                    .child(words),
            )
        })
        .when(!narrow || (!say && width >= ROOM_FOR_THE_LAST), |d| {
            let count = shown.count.clone();
            d.child(
                div()
                    .id("sequence-last")
                    .flex_shrink_0()
                    .text_color(c.faint)
                    .tooltip(move |_, cx| {
                        let count = count.clone();
                        rf_ui::tooltip::live(move |_| SharedString::from(count_text(count.get())), cx)
                    })
                    .child(shown.last.clone()),
            )
        })
        .when(!narrow || !say, |d| {
            d.child(
                div()
                    .id("sequence-speed")
                    .flex_shrink_0()
                    .px_2()
                    .py_0p5()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(c.track)
                    .cursor_pointer()
                    .hover(move |s| s.bg(c.hover))
                    .tooltip(|_, cx| rf_ui::tooltip::text(&SharedString::from(t!("Oynatma hızı")), cx))
                    .on_click(ask(Ask::ToggleSpeeds))
                    .child(t!("{n} kare/sn").replace("{n}", &speed_text(options.fps))),
            )
        })
        .when(!narrow || (!say && width >= NARROWEST), |d| {
            d.child(button("sequence-end", end_icon, t!("Sonunda: baştan başla, geri dön ya da dur")).on_click(ask(Ask::Choose(Options { end: next_end, ..options }))))
        })
        .when_some(shown.hover, |d, under| {
            // (the bubble has the colours of the program's hints, whatever the picture's background is)
            let wrong = Colours::new(!cx.global::<rf_ui::Theme>().dark).wrong;
            let at = part_of(under.slot, shown.len);
            d.child(bubble::bubble(under, at, &shown.track, wrong, cx))
        })
        .when(shown.speeds_open, |d| d.child(speed_menu(options, field_of(Field::Speed), c, light, &answer)))
        .into_any_element()
}

/// The text field for a number, in the place of what it changes.
fn field(answer: &Answer, input: &Entity<InputState>, width: f32) -> AnyElement {
    let answer = answer.clone();
    div()
        .flex_shrink_0()
        .w(px(width))
        // The window's own use of these keys (Enter opens the file, Esc and Space close the preview) is not meant here. The other keys go
        // on: a key that is stopped types nothing.
        .on_key_down(move |ev: &KeyDownEvent, window, cx| {
            let key = ev.keystroke.key.as_str();
            if matches!(key, "enter" | "escape") {
                answer(Ask::CloseField(key == "enter"), window, cx);
            }
            if matches!(key, "enter" | "escape" | "space") {
                cx.stop_propagation();
            }
        })
        .child(crate::text_menu::input(input).h(px(26.)).py(px(0.)).px(px(6.)).text_xs())
        .into_any_element()
}

pub(super) fn speed_text(fps: f32) -> String {
    let text = format!("{fps:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn speed_menu(options: Options, field_open: Option<Entity<InputState>>, c: Colours, light: bool, answer: &Answer) -> AnyElement {
    let now = options.fps;
    let own = !SPEEDS.iter().any(|f| (f - now).abs() < 0.001);
    let ask = |what: Ask| {
        let answer = answer.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| answer(what, window, cx)
    };
    let row = move |id: ElementId, chosen: bool, text: String| {
        div()
            .id(id)
            .px_3()
            .py_1()
            .rounded(px(5.))
            .cursor_pointer()
            .hover(move |s| s.bg(c.hover))
            .when(chosen, |d| d.font_weight(FontWeight::SEMIBOLD).bg(c.track))
            .child(text)
    };
    let how = |id: &'static str, every_frame: bool, text: &'static str, tip: &'static str| {
        row(id.into(), options.every_frame == every_frame, text.to_string())
            .tooltip(move |_, cx| rf_ui::tooltip::text(&SharedString::from(tip), cx))
            .on_click(ask(Ask::Choose(Options { every_frame, ..options })))
    };
    deferred(
        v_flex()
            .absolute()
            .bottom(px(HEIGHT - 4.))
            .right(px(8.))
            .p_1()
            .rounded(px(8.))
            .border_1()
            .border_color(c.track)
            .bg(if light { rgb(0xffffff) } else { rgb(0x2a2a2a) })
            .shadow_lg()
            .occlude()
            .on_mouse_down_out({
                let answer = answer.clone();
                move |_, window, cx| answer(Ask::CloseSpeeds, window, cx)
            })
            .children(SPEEDS.iter().enumerate().map(|(i, &fps)| {
                row(("sequence-speed", i).into(), (fps - now).abs() < 0.001, t!("{n} kare/sn").replace("{n}", &speed_text(fps)))
                    .on_click(ask(Ask::Choose(Options { fps, ..options })))
            }))
            .child(match field_open {
                Some(input) => div().px_2().py_1().child(field(answer, &input, 96.)).into_any_element(),
                None => {
                    let text = if own { t!("Başka: {n}").replace("{n}", &speed_text(now)) } else { t!("Başka…").to_string() };
                    row("sequence-speed-own".into(), own, text).on_click(ask(Ask::OpenField(Field::Speed))).into_any_element()
                }
            })
            .child(div().my_1().h(px(1.)).bg(c.track))
            .child(how("sequence-tempo", false, t!("Tempoyu koru"), t!("Geciken kareler atlanır")))
            .child(how("sequence-every", true, t!("Her kareyi göster"), t!("Kareler yetişmezse film yavaşlar"))),
    )
    .into_any_element()
}

/// Which frame it is, of how many: the missing ones are counted too.
fn count_text((nth, all): (i64, i64)) -> String {
    t!("Kare {n} / {total}").replace("{n}", &nth.to_string()).replace("{total}", &all.to_string())
}

/// A frame's place on the line of time, from 0 to 1.
fn part_of(slot: usize, len: usize) -> f32 {
    slot as f32 / len.saturating_sub(1).max(1) as f32
}

/// The frame at a place on the line: the one a click there goes to, and the one the bubble names.
fn slot_at(part: f32, len: usize) -> usize {
    (part.clamp(0., 1.) * len.saturating_sub(1) as f32).round() as usize
}

/// The line of time: how far the film is, which frames wait ready, and where something is wrong.
fn track(shown: &Shown, c: Colours, accent: Hsla, answer: &Answer) -> AnyElement {
    let n = shown.len.max(1);
    let at = part_of(shown.at, n);
    let (ready, marks) = (shown.ready.clone(), shown.marks.clone());
    let slot_under = move |x: Pixels, b: Bounds<Pixels>| slot_at(f32::from(x - b.origin.x) / f32::from(b.size.width).max(1.), n);
    let (keep, place, place_now) = (shown.track.clone(), shown.track.clone(), shown.track.clone());
    let (down, moved, dragged, up, out, away) = (answer.clone(), answer.clone(), answer.clone(), answer.clone(), answer.clone(), answer.clone());
    let under = shown.hover.as_ref().map(|under| part_of(under.slot, n));
    div()
        .id("sequence-track")
        .relative()
        .flex_1()
        .min_w(px(40.))
        .h_full()
        .cursor_pointer()
        .child(
            canvas(
                move |b, _, _| keep.set(Some(b)),
                move |b, _, window, _| {
                    let (w, middle) = (f32::from(b.size.width), b.origin.y + b.size.height / 2.);
                    let mut fill_part = |from: f32, to: f32, height: f32, colour: Hsla| {
                        let left = b.origin.x + px(from.clamp(0., 1.) * w);
                        let width = px(((to - from) * w).max(2.));
                        let area = Bounds::new(point(left, middle - px(height / 2.)), size(width, px(height)));
                        window.paint_quad(fill(area, colour).corner_radii(px((height / 2.).min(2.))));
                    };
                    fill_part(0., 1., 4., c.track);
                    for (first, count) in &ready {
                        fill_part(*first as f32 / n as f32, (first + count) as f32 / n as f32, 4., c.ready);
                    }
                    fill_part(0., at, 4., accent);
                    for (first, count, damaged) in &marks {
                        let from = *first as f32 / n as f32;
                        // (a damaged frame stands higher than a hole)
                        fill_part(from, from + *count as f32 / n as f32, if *damaged { 12. } else { 6. }, c.wrong);
                    }
                    // where a click goes to: with few frames in a long line that is not where the pointer is
                    if let Some(part) = under {
                        let mark = Bounds::centered_at(point(b.origin.x + px(part * w), middle), size(px(2.), px(20.)));
                        window.paint_quad(fill(mark, c.text).corner_radii(px(1.)));
                    }
                    let knob = Bounds::centered_at(point(b.origin.x + px(at * w), middle), size(px(12.), px(12.)));
                    window.paint_quad(fill(knob, c.text).corner_radii(px(6.)));
                },
            )
            .absolute()
            .size_full(),
        )
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            cx.stop_propagation();
            if let Some(b) = place.get() {
                down(Ask::Press(slot_under(ev.position.x, b)), window, cx);
            }
        })
        .on_mouse_move(move |ev: &MouseMoveEvent, window, cx| {
            if let Some(b) = place_now.get() {
                moved(Ask::Hover(Some(slot_under(ev.position.x, b))), window, cx);
            }
        })
        // (whatever was used last: GPUI's plain hover is off after every key press, and with Space held the
        // bubble went out at every key repeat and came back at every move of the mouse)
        .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
        .on_hover(move |inside, window, cx| {
            if !inside {
                away(Ask::Hover(None), window, cx);
            }
        })
        // the moves keep coming when the pointer leaves the strip and the window, and the button going up anywhere ends it
        .on_drag(FrameDrag, |_, _, _, cx| cx.new(|_| FrameGhost))
        .on_drag_move(move |ev: &DragMoveEvent<FrameDrag>, window, cx| {
            let held = ev.event.pressed_button == Some(MouseButton::Left);
            dragged(Ask::Drag(held.then(|| slot_under(ev.event.position.x, ev.bounds))), window, cx);
        })
        .on_mouse_up(MouseButton::Left, move |_, window, cx| up(Ask::LetGo, window, cx))
        .on_mouse_up_out(MouseButton::Left, move |_, window, cx| {
            out(Ask::LetGo, window, cx);
            out(Ask::Hover(None), window, cx);
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use rf_win::look::frame::Fault;

    use super::{count_text, marks, note_text, part_of, slot_at, speed_text};
    use crate::sequence::player::Note;
    use crate::sequence::timeline::{Stamp, Timeline};

    #[test]
    fn a_hole_is_one_mark_and_damaged_frames_another() {
        let files: Vec<_> = [1, 2, 3, 7, 8, 9, 10].iter().map(|n| (format!("a.{n:04}.png"), Stamp::default())).collect();
        let line = Timeline::find(std::path::Path::new("d"), "a.0001.png", &files).unwrap();
        assert_eq!(marks(&line, &[(7, Fault::Damaged), (8, Fault::Locked)]), [(3, 3, false), (7, 2, true)]);
        assert_eq!(note_text(&line, Note { number: 4, fault: Fault::Missing }).matches("0004").count(), 1);
    }

    #[test]
    fn a_click_goes_to_the_frame_the_bubble_names() {
        for len in [3, 200, 2000] {
            // (also where several frames share a pixel, the mark stands over the frame it is for)
            assert!((0..len).all(|slot| slot_at(part_of(slot, len), len) == slot), "{len}");
            assert_eq!([-0.2, 0., 1., 1.2].map(|part| slot_at(part, len)), [0, 0, len - 1, len - 1]);
        }
        assert_eq!((part_of(0, 1), slot_at(0.7, 1), slot_at(0.5, 0)), (0., 0, 0));
    }

    /// The number of the frame at a slot, the last one, and which one it is, as they stand on the strip.
    fn told(names: &[String], slot: usize) -> (String, String, String) {
        let files: Vec<_> = names.iter().map(|n| (n.clone(), Stamp::default())).collect();
        let line = Timeline::find(std::path::Path::new("d"), &names[0], &files).unwrap();
        (line.number_text(line.number_at(slot).unwrap()), line.number_text(line.range.1), count_text(line.count_at(slot)))
    }

    #[test]
    fn the_numbers_are_the_ones_in_the_names() {
        let named = |numbers: &mut dyn Iterator<Item = i64>, width: usize| -> Vec<String> { numbers.map(|n| format!("a.{n:0width$}.png")).collect() };
        let both = |a: &str, b: &str, nth: i64, all: i64| (a.to_string(), b.to_string(), count_text((nth, all)));
        assert_eq!(told(&named(&mut (1001..=1200), 4), 35), both("1036", "1200", 36, 200));
        // every second one
        assert_eq!(told(&named(&mut (1001..=1199).step_by(2), 4), 2), both("1005", "1199", 3, 100));
        // a hole counts as frames
        assert_eq!(told(&named(&mut (1001..=1200).filter(|n| !(1010..1020).contains(n)), 4), 20), both("1021", "1200", 21, 200));
        assert_eq!(told(&named(&mut (1..=9), 1), 4), both("5", "9", 5, 9));
        assert_eq!(told(&named(&mut (100_001..=100_200), 6), 199), both("100200", "100200", 200, 200));
        assert_eq!(told(&named(&mut (1..=120), 4), 6), both("0007", "0120", 7, 120));
        assert_eq!(told(&["a.-0002.png", "a.-0001.png", "a.0000.png", "a.0001.png"].map(String::from), 1), both("-0001", "0001", 2, 4));
    }

    #[test]
    fn speeds_are_written_short() {
        assert_eq!([24., 23.976, 29.97].map(speed_text), ["24", "23.976", "29.97"]);
    }
}
