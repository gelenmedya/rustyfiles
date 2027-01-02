//! A tab that opens widens from nothing into the strip, and one that closes narrows to nothing, while the tabs beside it and the "+" give
//! way or move up. Each tab only has a share of its place (0 to 1); all widths follow from the sum of the shares, so any number of tabs can
//! come and go at once and the strip never has a hole or a jump. Purely visual: a tab is open, or closed, at once.
//! Off with Settings > Animations.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::*;
use rf_ui::{FluentBuilder as _, Icon, IconName as L, h_flex, motion, tokens::icon};

use crate::theme::Palette;

const IN: Duration = rf_ui::tokens::motion::STANDARD;
const OUT: Duration = rf_ui::tokens::motion::QUICK;

/// The way of one tab in or out. It begins with the first frame that is drawn, not with the key: a folder that takes a while to open would
/// use up the time before anything is seen.
struct Way {
    from: f32,
    since: Option<Instant>,
    share: f32,
}

impl Way {
    fn begin(from: f32) -> Self {
        Self { from, since: None, share: from }
    }

    /// Where it is at `now`; whether it goes on.
    fn step(&mut self, to: f32, time: Duration, now: Instant) -> bool {
        let since = *self.since.get_or_insert(now);
        self.share = motion::fade(self.from, to, now.saturating_duration_since(since), time, true);
        self.share != to
    }
}

/// What is still drawn of a tab that has closed.
pub(super) struct Face {
    pub(super) name: SharedString,
    pub(super) icon: L,
    pub(super) picture: Option<Arc<RenderImage>>,
    /// Its own width, for tabs that are not all as wide as each other.
    pub(super) width: Option<f32>,
    pub(super) active: bool,
    /// The room before its icon and after its last button.
    pub(super) pads: (f32, f32),
}

struct Leaving {
    /// The tab after it (its left pane's entity); none: it was the last one.
    next: Option<u64>,
    way: Way,
    face: Face,
}

/// The tabs (by their left pane's entity) on their way in and out.
#[derive(Default)]
pub(super) struct TabMotion {
    coming: Vec<(u64, Way)>,
    leaving: Vec<Leaving>,
    /// Where a tab was closed with the mouse, and the tab that is moving to that place.
    under: Option<(MouseButton, Point<Pixels>, u64)>,
}

impl TabMotion {
    /// Everything stands where it belongs, at once.
    pub(super) fn settle(&mut self) {
        self.coming.clear();
        self.leaving.clear();
        self.under = None;
    }

    /// A tab was closed with the mouse at `at`, and `next` comes to stand there just as it did (none: it will not).
    pub(super) fn closed_at(&mut self, button: MouseButton, at: Point<Pixels>, next: Option<u64>) {
        self.under = next.map(|tab| (button, at, tab));
    }

    /// The tab a press closes that comes at the same place while the next tab is still on its way there: several tabs are closed with
    /// quick clicks and the pointer at rest, and such a click must not fall on what passes under it.
    pub(super) fn pressed_again(&self, button: MouseButton, at: Point<Pixels>) -> Option<u64> {
        let (b, was, tab) = self.under.filter(|_| !self.leaving.is_empty())?;
        (b == button && (at.x - was.x).abs() <= px(4.) && (at.y - was.y).abs() <= px(4.)).then_some(tab)
    }

    pub(super) fn opened(&mut self, tab: u64) {
        self.coming.push((tab, Way::begin(0.)));
    }

    /// `tab` has closed, in front of `next`. It goes on from where it is, also when it was still opening.
    pub(super) fn closed(&mut self, tab: u64, next: Option<u64>, face: Face) {
        let from = self.share(tab);
        self.coming.retain(|(t, _)| *t != tab);
        // (those that stood before it are now before the one after it, and before those that already are)
        let (mut before, mut rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.leaving).into_iter().partition(|l| l.next == Some(tab));
        before.iter_mut().for_each(|l| l.next = next);
        before.push(Leaving { next, way: Way::begin(from), face });
        before.append(&mut rest);
        self.leaving = before;
    }

    /// For the frame being drawn, with these `tabs`. Whether another one has to follow.
    pub(super) fn step(&mut self, tabs: &[u64], now: Instant, animate: bool) -> bool {
        if !animate {
            self.settle();
        }
        // (the tab after it may have gone another way, with "Close other tabs" or into another window: it is then at the end, before those
        // that already were)
        self.leaving.sort_by_key(|l| l.next.is_none_or(|n| tabs.contains(&n)));
        for l in &mut self.leaving {
            l.next = l.next.filter(|n| tabs.contains(n));
        }
        self.coming.retain_mut(|(_, w)| w.step(1., IN, now));
        self.leaving.retain_mut(|l| l.way.step(0., OUT, now));
        self.under = self.under.filter(|_| !self.leaving.is_empty());
        !self.coming.is_empty() || !self.leaving.is_empty()
    }

    /// How much of its place `tab` has.
    pub(super) fn share(&self, tab: u64) -> f32 {
        self.coming.iter().find(|(t, _)| *t == tab).map_or(1., |(_, w)| w.share)
    }

    /// The closed tabs that stand right before `next` (none: after the last tab), with their shares.
    pub(super) fn leaving(&self, next: Option<u64>) -> impl Iterator<Item = (&Face, f32)> {
        self.leaving.iter().filter(move |l| l.next == next).map(|l| (&l.face, l.way.share))
    }

    pub(super) fn all_leaving(&self) -> impl Iterator<Item = (&Face, f32)> {
        self.leaving.iter().map(|l| (&l.face, l.way.share))
    }
}

/// Lays the tabs out on whole pixels of the screen, one after the other. Each width would be rounded on its own, and the roundings of ten
/// tabs added up: while the tabs moved, the "+" after them trembled by up to 3 px. Here each tab makes up for the rounding of those before it.
pub(super) struct Even {
    scale: f32,
    gap: f32,
    left_over: f32,
}

impl Even {
    pub(super) fn new(scale: f32, gap: f32) -> Self {
        Self { scale, gap, left_over: 0. }
    }

    /// The next tab: the margin before it (the strip's own gap is always there, and opens and closes with the tab) and the width of what
    /// there is of it. `own`: the width is its own (a pinned tab, one as wide as its name) and stays as it is.
    pub(super) fn next(&mut self, width: f32, share: f32, own: bool) -> (Pixels, Pixels) {
        let round = |v: f32| (v * self.scale).round() / self.scale;
        let wanted = self.gap * (share - 1.) + width * share + self.left_over;
        let margin = round(self.gap * (share - 1.));
        let width = if own && share == 1. { round(width) } else { round(wanted - margin).max(0.) };
        self.left_over = wanted - margin - width;
        (px(margin), px(width))
    }
}

/// How a closed tab is drawn: as the strip draws the others.
#[derive(Clone, Copy)]
pub(super) struct Look {
    pub(super) height: f32,
    pub(super) radius: Pixels,
    /// The tabs show their icons, and the close buttons of those in the back.
    pub(super) roomy: bool,
    pub(super) close_buttons: bool,
}

/// What is left of a closed tab: nothing in it can be pressed. `place`: from [`Even::next`].
pub(super) fn leaving_tab(face: &Face, share: f32, place: (Pixels, Pixels), bg: Option<Hsla>, look: Look, p: &Palette) -> Div {
    h_flex()
        .flex_shrink_0()
        .overflow_hidden()
        .w(place.1)
        .h(px(look.height))
        .ml(place.0)
        .mb(px(2.))
        .pl(px(face.pads.0 * share))
        .pr(px(face.pads.1 * share))
        .gap_2()
        .items_center()
        .rounded(look.radius)
        .text_sm()
        .text_color(if face.active { p.text } else { p.text_secondary })
        .when_some(bg, |d, bg| d.bg(bg))
        .opacity(share)
        // (a second middle click on it is not one on the empty strip, which would open a new tab)
        .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
        .when(look.roomy, |d| {
            d.child(match &face.picture {
                Some(picture) => img(picture.clone()).size(icon::SM).flex_shrink_0().into_any_element(),
                None => Icon::new(face.icon).size(icon::SM).text_color(if face.active { p.accent } else { p.text_secondary }).into_any_element(),
            })
        })
        .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(face.name.clone()))
        .when(look.close_buttons, |d| {
            let x = div().size(px(22.)).flex_shrink_0().flex().items_center().justify_center();
            d.child(x.when(look.roomy || face.active, |d| d.child(Icon::new(L::X).size(icon::XS))))
        })
}

#[cfg(test)]
mod tests {
    use super::{Even, Face, IN, L, OUT, TabMotion};
    use gpui::{MouseButton, point, px};
    use std::time::Instant;

    fn face(name: &'static str) -> Face {
        Face { name: name.into(), icon: L::Plus, picture: None, width: None, active: false, pads: (12., 4.) }
    }

    fn names(m: &TabMotion, next: Option<u64>) -> Vec<String> {
        m.leaving(next).map(|(f, _)| f.name.to_string()).collect()
    }

    #[test]
    fn a_tab_comes_and_goes_and_then_nothing_moves() {
        let t0 = Instant::now();
        let mut m = TabMotion::default();
        assert!(!m.step(&[1, 2], t0, true), "nothing to do in a strip at rest");
        m.opened(1);
        assert!(m.step(&[1, 2], t0, true) && m.share(1) == 0. && m.share(2) == 1.);
        assert!(m.step(&[1, 2], t0 + IN / 2, true) && m.share(1) > 0.5 && m.share(1) < 1.);
        assert!(!m.step(&[1, 2], t0 + IN, true) && m.share(1) == 1.);
        m.closed(1, None, face("a"));
        assert!(m.step(&[1, 2], t0 + IN * 2, true));
        assert_eq!(m.leaving(None).map(|(_, s)| s).collect::<Vec<_>>(), [1.]);
        assert!(!m.step(&[1, 2], t0 + IN * 2 + OUT, true));
        assert_eq!(m.all_leaving().count(), 0);
    }

    #[test]
    fn closed_while_it_opens_it_goes_back_from_where_it_is() {
        let t0 = Instant::now();
        let mut m = TabMotion::default();
        m.opened(1);
        m.step(&[1, 2], t0, true);
        m.step(&[1, 2], t0 + IN / 4, true);
        let part = m.share(1);
        m.closed(1, None, face("a"));
        m.step(&[1, 2], t0 + IN / 4, true);
        assert_eq!(m.leaving(None).next().map(|(_, s)| s), Some(part));
        assert!(m.coming.is_empty());
    }

    #[test]
    fn tabs_closed_in_any_order_stay_in_their_places() {
        // a b c d: a, then b, then c close
        let mut m = TabMotion::default();
        m.closed(1, Some(2), face("a"));
        m.closed(2, Some(3), face("b"));
        m.closed(3, Some(4), face("c"));
        assert_eq!(names(&m, Some(4)), ["a", "b", "c"]);
        assert!(names(&m, Some(2)).is_empty() && names(&m, Some(3)).is_empty());
        // c, then a, then b
        let mut m = TabMotion::default();
        m.closed(3, Some(4), face("c"));
        m.closed(1, Some(2), face("a"));
        m.closed(2, Some(4), face("b"));
        assert_eq!(names(&m, Some(4)), ["a", "b", "c"]);
        // the last two, from the end
        m.closed(6, None, face("f"));
        m.closed(5, None, face("e"));
        assert_eq!(names(&m, None), ["e", "f"]);
        // the tab they stood before is gone without a way of its own
        m.step(&[9], Instant::now(), true);
        assert_eq!(names(&m, None), ["a", "b", "c", "e", "f"]);
    }

    #[test]
    fn the_plus_stands_still_while_the_tabs_share_the_strip() {
        for scale in [1., 1.25, 1.5] {
            // eight tabs, and one that opens, in a strip of 732 px
            for share in [0., 0.13, 0.5, 0.77, 1.] {
                let mut even = Even::new(scale, 4.);
                let width = 732. / (8. + share) - 4.;
                let places: Vec<_> = (0..9).map(|i| even.next(width, if i < 8 { 1. } else { share }, false)).collect();
                let end: f32 = places.iter().map(|(m, w)| f32::from(*m) + f32::from(*w)).sum::<f32>() + 8. * 4.;
                assert!((end - 728.).abs() <= 0.51 / scale, "{scale} {share}: {end}");
            }
        }
        let mut even = Even::new(1., 4.);
        assert_eq!(f32::from(even.next(100.4, 1., true).1), 100.);
        assert_eq!(f32::from(even.next(100.4, 1., true).1), 100., "a tab as wide as its name keeps that width");
    }

    #[test]
    fn a_quick_second_click_at_the_same_place_closes_the_tab_that_comes_there() {
        let (t0, at) = (Instant::now(), point(px(300.), px(20.)));
        let mut m = TabMotion::default();
        m.closed(1, Some(2), face("a"));
        m.closed_at(MouseButton::Left, at, Some(2));
        m.step(&[2, 3], t0, true);
        assert_eq!(m.pressed_again(MouseButton::Left, at + point(px(2.), px(-1.))), Some(2));
        assert_eq!(m.pressed_again(MouseButton::Left, at + point(px(9.), px(0.))), None, "somewhere else");
        assert_eq!(m.pressed_again(MouseButton::Right, at), None, "another button");
        m.step(&[2, 3], t0 + OUT, true);
        assert_eq!(m.pressed_again(MouseButton::Left, at), None, "nothing moves any more: the click is the tab's own");
    }

    #[test]
    fn with_animations_off_nothing_moves() {
        let mut m = TabMotion::default();
        m.opened(1);
        m.closed(2, None, face("b"));
        assert!(!m.step(&[1], Instant::now(), false));
        assert!(m.share(1) == 1. && m.all_leaving().count() == 0);
    }
}
