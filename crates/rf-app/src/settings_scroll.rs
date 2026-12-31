//! A category of Settings as one page to scroll through: its sub-pages stand under each other as chapters, the list on the left
//! marks the chapter being read, and a click there glides to it (issue 5624). The sums and what the page measured of itself at its
//! last paint; `settings_view` draws it.

use std::cell::RefCell;
use std::time::Instant;

use gpui::*;

use crate::settings_nav::{Place, Sub};

/// Which of `tops` is being read. The reading line comes down with the page: at the very top it is the first, at the very bottom the
/// last, also when that one is so short that it can never reach the top of the pane.
pub(crate) fn reading(tops: &[f32], scroll: f32, most: f32, view: f32) -> Option<usize> {
    let part = if most > 0. { (scroll / most).clamp(0., 1.) } else { 0. };
    let line = scroll + LEAD + 1. + view * part;
    tops.iter().rposition(|top| *top <= line)
}

/// How far above a chapter or heading the page stops, logical px.
pub(crate) const LEAD: f32 = 12.;
/// How fast it gets there: nearly there after some 0.3 s, then it slows down.
const STIFF: f32 = 15.;
/// Closer than this (logical px) and nearly still: there.
const NEAR: f32 = 0.4;
/// A frame that took longer counts as this many seconds, so that a slow one is no jump.
const SLOW: f32 = 0.05;

/// Goes to a place like a spring that does not swing back; a new target on the way keeps the speed it had.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Glide {
    speed: f32,
}

impl Glide {
    /// From `from` towards `to` after `dt` seconds; `None`: it is there.
    pub(crate) fn step(&mut self, from: f32, to: f32, dt: f32) -> Option<f32> {
        let dt = dt.clamp(0., SLOW);
        let away = from - to;
        let push = self.speed + STIFF * away;
        let fade = (-STIFF * dt).exp();
        let next = (away + push * dt) * fade;
        self.speed = (self.speed - STIFF * push * dt) * fade;
        (next.abs() > NEAR || self.speed.abs() > 20.).then_some(to + next)
    }
}

/// A chapter's top (`head` is `None`) or a heading in it, in the page's own coordinates.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Mark {
    pub sub: Sub,
    pub head: Option<String>,
    pub top: f32,
}

/// Where the page is going, by a click or a link.
struct Going {
    sub: Sub,
    head: Option<String>,
    glide: Glide,
    last: Option<Instant>,
    /// Where the last step left the page: anywhere else, the user has scrolled and the glide is over.
    left_at: Option<f32>,
    at_once: bool,
}

#[derive(Default)]
struct State {
    marks: Vec<Mark>,
    /// The marks of the paint going on (`marks` stays whole for a click between two paints).
    next: Vec<Mark>,
    going: Option<Going>,
    head: Option<String>,
    /// The offset the marked chapter holds for: only a scroll away from it asks again which one is read. So a click on a short last
    /// chapter, which cannot come to the top, stays on that chapter.
    settled: f32,
    /// The page's width at the last paint.
    width: f32,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

/// Goes to a chapter, or a heading in it.
pub(crate) fn go(sub: Sub, head: Option<String>, at_once: bool) {
    with(|s| {
        let glide = s.going.as_ref().map(|g| g.glide).unwrap_or_default();
        s.head = head.clone();
        s.going = Some(Going { sub, head, glide, last: None, left_at: None, at_once });
    });
}

/// The page is put somewhere by other means (its top, a marked row): no glide, and the chapter opened stays the marked one there.
pub(crate) fn put(y: f32) {
    with(|s| {
        s.going = None;
        s.head = None;
        s.settled = y;
    });
}

/// No glide any more; the page stays where it is.
pub(crate) fn stop() {
    with(|s| s.going = None);
}

/// The heading being read, and the headings of a chapter.
pub(crate) fn headings(sub: Sub) -> (Option<String>, Vec<String>) {
    with(|s| (s.head.clone(), s.marks.iter().filter(|m| m.sub == sub).filter_map(|m| m.head.clone()).collect()))
}

/// Notes where a chapter or heading stands, at each paint. Goes into an element that is `relative()`.
pub(crate) fn mark(sub: Sub, head: Option<String>, scroll: &ScrollHandle) -> AnyElement {
    let scroll = scroll.clone();
    canvas(
        move |bounds, _, _| {
            let top = f32::from(bounds.top() - scroll.bounds().top() - scroll.offset().y);
            with(|s| s.next.push(Mark { sub, head, top }));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}

/// The last thing in the page: takes the marks of this paint, moves the page a step where it is going, and marks what is read.
pub(crate) fn follow(at: Place, scroll: &ScrollHandle, read: impl Fn(Sub, &mut App) + 'static) -> AnyElement {
    let scroll = scroll.clone();
    canvas(
        move |_, window, cx| {
            let view = f32::from(scroll.bounds().size.height);
            let width = f32::from(scroll.bounds().size.width);
            let most = f32::from(scroll.max_offset().y).max(0.);
            let y = -f32::from(scroll.offset().y);
            let mut again = false;
            let now_read = with(|s| {
                s.marks = std::mem::take(&mut s.next);
                // (another width wraps the texts anew and every chapter moves: the page stays at the one being read)
                let was = std::mem::replace(&mut s.width, width);
                if was > 0. && (was - width).abs() > 1. && y > 1. && s.going.is_none() {
                    if let Some(sub) = at.sub {
                        s.going = Some(Going { sub, head: s.head.clone(), glide: Glide::default(), last: None, left_at: None, at_once: true });
                    }
                }
                if s.going.as_ref().is_some_and(|g| g.left_at.is_some_and(|l| (l - y).abs() > 1.5)) {
                    s.going = None;
                }
                if let Some(g) = s.going.as_mut() {
                    let to = s.marks.iter().find(|m| m.sub == g.sub && m.head == g.head).map(|m| (m.top - LEAD).clamp(0., most));
                    if let Some(to) = to {
                        let now = Instant::now();
                        let dt = g.last.replace(now).map_or(1. / 60., |l| (now - l).as_secs_f32());
                        let next = if g.at_once { None } else { g.glide.step(y, to, dt) };
                        let stands = next.unwrap_or(to).clamp(0., most);
                        scroll.set_offset(point(scroll.offset().x, px(-stands)));
                        g.left_at = Some(stands);
                        s.settled = stands;
                        again = true;
                        if next.is_none() {
                            s.going = None;
                        }
                        return None;
                    }
                    s.going = None;
                }
                if (y - s.settled).abs() <= 1.5 {
                    return None;
                }
                s.settled = y;
                let tops: Vec<f32> = s.marks.iter().map(|m| m.top).collect();
                let i = reading(&tops, y, most, view)?;
                let (sub, head) = (s.marks[i].sub, s.marks[i].head.clone());
                let new = at.sub != Some(sub) || s.head != head;
                s.head = head;
                new.then_some(sub)
            });
            if again {
                window.request_animation_frame();
            }
            if let Some(sub) = now_read {
                read(sub, cx);
                // (after this paint: a window that is being drawn does not take a request to be drawn again)
                cx.defer(|cx| cx.refresh_windows());
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{Glide, reading};

    #[test]
    fn every_chapter_is_read_once_on_the_way_down() {
        let tops = [0., 700., 900., 1080., 1980.];
        let (height, view) = (2100., 500.);
        let mut seen: Vec<usize> = Vec::new();
        for y in 0..=(height - view) as i32 {
            let i = reading(&tops, y as f32, height - view, view).unwrap();
            if seen.last() != Some(&i) {
                seen.push(i);
            }
        }
        assert_eq!(seen, [0, 1, 2, 3, 4]);
        assert_eq!(reading(&tops[..1], 0., 0., view), Some(0), "all of it fits");
        assert_eq!(reading(&[], 0., 0., view), None);
    }

    #[test]
    fn a_glide_arrives_soon_and_never_goes_past() {
        for (from, to) in [(0.0f32, 1800.0f32), (900., 40.), (0., 30.)] {
            let (mut glide, mut y, mut frames) = (Glide::default(), from, 0);
            while let Some(next) = glide.step(y, to, 1. / 60.) {
                assert!((next - y) * (to - from).signum() >= -0.01, "back at {y}");
                y = next;
                frames += 1;
                assert!(frames < 60, "{from} to {to} takes over a second");
            }
        }
    }
}
