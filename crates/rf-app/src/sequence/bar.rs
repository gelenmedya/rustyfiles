//! The player's controls: one strip that lies under the picture, never on it.
//!
//! Only looks are decided here. What a click does is the player's.

use gpui::*;
use rf_ui::{FluentBuilder as _, Icon, IconName as L, h_flex, v_flex};
use rf_win::look::frame::Fault;

use super::player::{Halt, Note, Player, SPEEDS};
use super::timeline::Timeline;
use crate::t;

/// The strip's height.
pub const HEIGHT: f32 = 40.;

/// Below this width only the button, the frame and the line are left.
const NARROW: f32 = 520.;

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

/// The strip. `width` is what it has.
pub fn bar(player: &Entity<Player>, light: bool, width: f32, cx: &mut App) -> AnyElement {
    let now = std::time::Instant::now();
    let slow = player.update(cx, |p, cx| {
        p.seen(cx);
        p.too_slow(now)
    });
    let accent = cx.global::<rf_ui::Theme>().accent;
    let c = Colours::new(light);
    let p = player.read(cx);
    let line = p.line().clone();
    let narrow = width < NARROW;
    let faulty = p.faulty();
    let last = line.len().saturating_sub(1).max(1);
    let at = p.slot() as f32 / last as f32;
    let playing = p.playing();
    let hover = p.hover;
    let problems = line.missing as usize + faulty.iter().filter(|(s, _)| line.file_at(*s).is_some()).count();

    // at the right: what is wrong right now, else how much is wrong at all
    let (words, colour): (SharedString, Hsla) = if let Some(halt) = p.halt() {
        (halt_text(halt).into(), c.wrong)
    } else if let Some(note) = p.note() {
        (note_text(&line, note).into(), c.wrong)
    } else if let Some(n) = slow {
        (t!("{n} / {fps} kare/sn").replace("{n}", &n.to_string()).replace("{fps}", &speed_text(p.fps())).into(), c.faint)
    } else if problems > 0 {
        (t!("Sorunlu kare: {n}").replace("{n}", &problems.to_string()).into(), c.wrong)
    } else {
        (SharedString::default(), c.faint)
    };
    // (in a narrow pane there is room for one of them: what is wrong takes the speed's place)
    let say = !words.is_empty() && (!narrow || p.note().is_some() || p.halt().is_some());
    let number: SharedString = line.number_text(p.number()).into();
    let entry = p.entry().cloned();
    let (nth, of) = line.count_at(p.slot());
    let count: SharedString = format!("{nth} / {of}").into();
    let digits = line.number_text(line.range.0).len().max(line.number_text(line.range.1).len());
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
    let (toggle, back, on, problem, speeds, ask, enter) =
        (player.clone(), player.clone(), player.clone(), player.clone(), player.clone(), player.clone(), player.clone());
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
            d.child(button("sequence-back", L::SkipBack, t!("Önceki kare (←)\n10 kare geri: Shift+←\nÖnceki dosya: ↑")).on_click(move |_, _, cx| back.update(cx, |p, cx| p.step(-1, cx))))
        })
        .child(
            // (one text for both: a tooltip that is up when the button is clicked would go on saying the other)
            button("sequence-play", if playing { L::Pause } else { L::Play }, t!("Oynat ya da duraklat (K)"))
                .on_click(move |_, _, cx| toggle.update(cx, |p, cx| p.toggle(cx))),
        )
        .when(!narrow, |d| {
            d.child(button("sequence-on", L::SkipForward, t!("Sonraki kare (→)\n10 kare ileri: Shift+→\nSonraki dosya: ↓")).on_click(move |_, _, cx| on.update(cx, |p, cx| p.step(1, cx))))
        })
        .child(match entry {
            Some(input) => div()
                .flex_shrink_0()
                .w(px(7.2 * digits as f32 + 34.))
                // The window's own use of these keys (Enter opens the file, Esc and Space close the preview) is not meant here. The other
                // keys go on: a key that is stopped types nothing.
                .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                    let key = ev.keystroke.key.as_str();
                    if matches!(key, "enter" | "escape") {
                        enter.update(cx, |p, cx| p.close_entry(key == "enter", window, cx));
                    }
                    if matches!(key, "enter" | "escape" | "space") {
                        cx.stop_propagation();
                    }
                })
                .child(crate::text_menu::input(&input).h(px(26.)).py(px(0.)).px(px(6.)).text_xs())
                .into_any_element(),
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
                .on_click(move |_, window, cx| ask.update(cx, |p, cx| p.open_entry(window, cx)))
                .child(number)
                .into_any_element(),
        })
        .child(track(player, &line, &faulty, p.in_memory(), at, hover, c, accent))
        .when(say, |d| {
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
                    .text_color(colour)
                    .when(problems > 0, |d| {
                        d.cursor_pointer()
                            .hover(move |s| s.bg(c.hover))
                            .tooltip(|_, cx| rf_ui::tooltip::text(&SharedString::from(t!("Sonraki sorunlu kareye git (N)")), cx))
                            .on_click(move |_, _, cx| problem.update(cx, |p, cx| p.next_problem(cx)))
                    })
                    .child(words),
            )
        })
        .when(!narrow, |d| {
            d.child(
                div()
                    .flex_shrink_0()
                    .min_w(px(7.2 * (of.to_string().len() * 2 + 2) as f32))
                    .text_right()
                    .text_color(c.faint)
                    .child(count),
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
                    .on_click(move |_, _, cx| {
                        speeds.update(cx, |p, cx| {
                            p.speeds_open = !p.speeds_open;
                            cx.notify();
                        })
                    })
                    .child(t!("{n} kare/sn").replace("{n}", &speed_text(p.fps()))),
            )
        })
        .when(p.speeds_open, |d| d.child(speed_menu(player, p.fps(), c, light)))
        .into_any_element()
}

fn speed_text(fps: f32) -> String {
    let text = format!("{fps:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn speed_menu(player: &Entity<Player>, now: f32, c: Colours, light: bool) -> AnyElement {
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
            .children(SPEEDS.iter().enumerate().map(|(i, &fps)| {
                let player = player.clone();
                div()
                    .id(("sequence-speed", i))
                    .px_3()
                    .py_1()
                    .rounded(px(5.))
                    .hover(move |s| s.bg(c.hover))
                    .when((fps - now).abs() < 0.001, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(t!("{n} kare/sn").replace("{n}", &speed_text(fps)))
                    .on_click(move |_, _, cx| {
                        player.update(cx, |p, cx| {
                            p.speeds_open = false;
                            p.set_fps(fps, cx);
                            cx.emit(super::player::PlayerEvent::Speed(fps));
                        })
                    })
            })),
    )
    .into_any_element()
}

/// The line of time: how far the film is, which frames wait ready, and where something is wrong.
#[allow(clippy::too_many_arguments)]
fn track(player: &Entity<Player>, line: &Timeline, faulty: &[(usize, Fault)], ready: Vec<(usize, usize)>, at: f32, hover: Option<usize>, c: Colours, accent: Hsla) -> AnyElement {
    let n = line.len().max(1);
    let last = n.saturating_sub(1).max(1) as f32;
    let marks = marks(line, faulty);
    let slot_at = move |x: Pixels, b: Bounds<Pixels>| {
        let part = (f32::from(x - b.origin.x) / f32::from(b.size.width).max(1.)).clamp(0., 1.);
        (part * last).round() as usize
    };
    let place = |p: &Entity<Player>, cx: &App| p.read(cx).track.get();
    let (down, moved, dragged, up, out, keep, away) =
        (player.clone(), player.clone(), player.clone(), player.clone(), player.clone(), player.clone(), player.clone());
    let label = hover.and_then(|s| line.number_at(s).map(|number| (s as f32 / last, line.number_text(number), line.file_at(s).is_none())));
    div()
        .id("sequence-track")
        .relative()
        .flex_1()
        .min_w(px(40.))
        .h_full()
        .cursor_pointer()
        .child(
            canvas(
                move |b, _, cx| keep.read(cx).track.set(Some(b)),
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
                    let knob = Bounds::centered_at(point(b.origin.x + px(at * w), middle), size(px(12.), px(12.)));
                    window.paint_quad(fill(knob, c.text).corner_radii(px(6.)));
                },
            )
            .absolute()
            .size_full(),
        )
        .children(label.map(|(x, number, missing)| {
            div()
                .absolute()
                .top(px(0.))
                .left(relative(x))
                .child(div().ml(px(-16.)).text_size(px(10.)).text_color(if missing { c.wrong } else { c.faint }).child(number))
        }))
        .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
            cx.stop_propagation();
            if let Some(b) = place(&down, cx) {
                down.update(cx, |p, cx| p.scrub(slot_at(ev.position.x, b), cx));
            }
        })
        .on_mouse_move(move |ev: &MouseMoveEvent, _, cx| {
            if let Some(b) = place(&moved, cx) {
                moved.update(cx, |p, cx| p.set_hover(Some(slot_at(ev.position.x, b)), cx));
            }
        })
        .on_hover(move |inside, _, cx| {
            if !inside {
                away.update(cx, |p, cx| p.set_hover(None, cx));
            }
        })
        // the moves keep coming when the pointer leaves the strip and the window, and the button going up anywhere ends it
        .on_drag(FrameDrag, |_, _, _, cx| cx.new(|_| FrameGhost))
        .on_drag_move(move |ev: &DragMoveEvent<FrameDrag>, _, cx| {
            dragged.update(cx, |p, cx| {
                if !p.scrubbing() {
                    return;
                }
                if ev.event.pressed_button == Some(MouseButton::Left) {
                    let slot = slot_at(ev.event.position.x, ev.bounds);
                    p.set_hover(Some(slot), cx);
                    p.scrub(slot, cx);
                } else {
                    p.end_scrub(cx);
                }
            });
        })
        .on_mouse_up(MouseButton::Left, move |_, _, cx| up.update(cx, |p, cx| p.end_scrub(cx)))
        .on_mouse_up_out(MouseButton::Left, move |_, _, cx| out.update(cx, |p, cx| p.end_scrub(cx)))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use rf_win::look::frame::Fault;

    use super::{marks, note_text, speed_text};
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
    fn speeds_are_written_short() {
        assert_eq!([24., 23.976, 29.97].map(speed_text), ["24", "23.976", "29.97"]);
    }
}
