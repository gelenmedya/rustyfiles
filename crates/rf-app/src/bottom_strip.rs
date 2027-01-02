//! The strips at the window's foot (a notice, a tip, the star and the coffee): one look for all of them, and how they come and go.
//!
//! WHY THE HEIGHT MOVES. A strip takes its line from the list. It used to take it, and give it back, in one frame, and the rows at
//! the window's foot jumped under the pointer. Now the strip slides out from the edge under it while the list gives way, and back
//! when it is answered. Frames are asked for only while something moves.

use std::rc::Rc;
use std::time::Instant;

use gpui::*;
use rf_ui::tokens::{icon, motion};
use rf_ui::{FluentBuilder as _, Icon, IconName as L, h_flex};

use crate::theme::{self, Palette};

type Press = Rc<dyn Fn(&mut Window, &mut App)>;

struct Button {
    id: &'static str,
    label: &'static str,
    accent: bool,
    press: Press,
}

/// What a strip says. Kept as data, not as an element: one that was answered is drawn for a moment more, while it slides out.
pub struct Strip {
    icon: L,
    text: SharedString,
    buttons: Vec<Button>,
}

impl Strip {
    pub fn new(icon: L, text: impl Into<SharedString>) -> Self {
        Self { icon, text: text.into(), buttons: Vec::new() }
    }

    pub fn button(mut self, id: &'static str, label: &'static str, accent: bool, press: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.buttons.push(Button { id, label, accent, press: Rc::new(press) });
        self
    }

    /// `live`: its buttons can be pressed. One that slides out was answered already: a second press must not answer again.
    fn element(&self, p: &Palette, live: bool) -> AnyElement {
        let p = *p;
        h_flex()
            .flex_shrink_0()
            .px_3()
            .py_1()
            .gap_2()
            .items_center()
            .border_t_1()
            .border_color(p.divider)
            .text_xs()
            .text_color(p.text_secondary)
            .child(Icon::new(self.icon).size(icon::XS).text_color(p.accent))
            .child(div().flex_1().min_w_0().child(self.text.clone()))
            .children(self.buttons.iter().map(|b| {
                let press = b.press.clone();
                rf_ui::a11y::button(div().id(b.id), b.label)
                    .px_2()
                    .py_0p5()
                    .flex_shrink_0()
                    .rounded(theme::RADIUS_SM)
                    .when(b.accent, |d| d.text_color(p.accent))
                    .child(b.label)
                    .when(live, |d| d.cursor_pointer().hover(|s| s.bg(p.hover)).on_click(move |_, window, cx| press(window, cx)))
            }))
            .into_any_element()
    }
}

/// How much of a strip is out, from 0 to 1.
#[derive(Default)]
struct Motion {
    /// None until the first draw of the window: what is there then was not brought in by anything, and does not move.
    shown: Option<bool>,
    from: f32,
    since: Option<Instant>,
}

impl Motion {
    /// The share to draw at `now`, and whether it still moves.
    fn step(&mut self, show: bool, now: Instant, animate: bool) -> (f32, bool) {
        if self.shown != Some(show) {
            // (turned round halfway, it goes on from where it is)
            let at = self.share(now, animate);
            self.since = self.shown.is_some().then_some(now);
            self.from = at;
            self.shown = Some(show);
        }
        let share = self.share(now, animate);
        let moves = share != f32::from(u8::from(show));
        if !moves {
            self.since = None;
        }
        (share, moves)
    }

    fn share(&self, now: Instant, animate: bool) -> f32 {
        let show = self.shown == Some(true);
        let to = f32::from(u8::from(show));
        let Some(since) = self.since else { return to };
        let duration = if show { motion::STANDARD } else { motion::QUICK };
        rf_ui::motion::fade(self.from, to, now.saturating_duration_since(since), duration, animate)
    }
}

/// One place at the window's foot: the strip in it, and the one that just left it.
#[derive(Default)]
pub struct Slot {
    motion: Motion,
    last: Option<Strip>,
}

impl Slot {
    /// `strip`: what is due now; `width`: the room it has, for the height of a text that takes two lines.
    pub fn draw(&mut self, strip: Option<Strip>, p: &Palette, width: f32, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
        let live = strip.is_some();
        let (share, moves) = self.motion.step(live, Instant::now(), crate::settings::animations());
        if live {
            self.last = strip;
        }
        if !moves {
            if !live {
                self.last = None;
            }
            return self.last.as_ref().map(|s| s.element(p, true));
        }
        window.request_animation_frame();
        let strip = self.last.as_ref()?;
        let room = size(AvailableSpace::Definite(px(width.max(0.))), AvailableSpace::MinContent);
        let height = strip.element(p, false).layout_as_root(room, window, cx).height;
        Some(
            div()
                .flex_shrink_0()
                .h(height * share)
                .overflow_hidden()
                .child(div().h(height).child(strip.element(p, live)))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::Motion;
    use rf_ui::tokens::motion::{QUICK, STANDARD};
    use std::time::Instant;

    #[test]
    fn a_strip_that_was_there_from_the_start_does_not_move() {
        let mut m = Motion::default();
        assert_eq!(m.step(true, Instant::now(), true), (1., false));
        let mut m = Motion::default();
        assert_eq!(m.step(false, Instant::now(), true), (0., false));
    }

    #[test]
    fn it_comes_and_goes_once_and_then_asks_for_no_more_frames() {
        let t = Instant::now();
        let mut m = Motion::default();
        m.step(false, t, true);
        assert_eq!(m.step(true, t, true), (0., true));
        let (half, moves) = m.step(true, t + STANDARD / 2, true);
        assert!(moves && half > 0.5 && half < 1.);
        assert_eq!(m.step(true, t + STANDARD, true), (1., false));
        let t = t + STANDARD * 2;
        assert_eq!(m.step(false, t, true), (1., true));
        assert_eq!(m.step(false, t + QUICK, true), (0., false));
        assert_eq!(m.step(false, t + QUICK * 9, true), (0., false));
    }

    #[test]
    fn turned_round_halfway_it_does_not_jump() {
        let t = Instant::now();
        let mut m = Motion::default();
        m.step(false, t, true);
        m.step(true, t, true);
        let (at, _) = m.step(true, t + STANDARD / 3, true);
        assert_eq!(m.step(false, t + STANDARD / 3, true), (at, true));
    }

    #[test]
    fn without_animations_it_is_there_or_gone_at_once() {
        let t = Instant::now();
        let mut m = Motion::default();
        m.step(false, t, false);
        assert_eq!(m.step(true, t, false), (1., false));
        assert_eq!(m.step(false, t, false), (0., false));
    }
}
