//! The plate under what the pointer is on, with "Icon magnification" at "Highlight only": it fades in under an icon or a button, is
//! a little stronger while the button is held down on it, and fades out again, as on Windows' taskbar. The middle island's icons, the
//! Start logo and the side islands' buttons all take it from here, so the whole Dock answers alike.
//!
//! The arithmetic is pure and tested ([`Level`], [`Plates`]). A frame is asked for only while something moves: under a resting pointer
//! nothing is drawn. With animations off every change is there at once.

use gpui::*;

use super::look::Palette;
use super::plan;

/// How long the plate takes to come, to go, and to answer the button.
const IN_MS: u32 = 90;
const OUT_MS: u32 = 120;
const PRESS_MS: u32 = 60;

/// [`Level`]'s stations: no plate, the hover plate, the plate of a button held down.
pub(super) const NONE: f32 = 0.0;
pub(super) const HOVER: f32 = 1.0;
pub(super) const PRESSED: f32 = 2.0;

/// The plate's two colours: under the pointer, and with the button held down.
#[derive(Clone, Copy, Debug)]
pub(super) struct Colours {
    hover: Hsla,
    pressed: Hsla,
}

/// The colours for `pal`: a step stronger than the tints the Dock's buttons have otherwise. The plate is all there is to show which
/// icon the pointer is on, and at the usual tenth of white it was not noticed on the glass.
pub(super) fn colours(pal: Palette) -> Colours {
    Colours { hover: pal.pressed_fill().hsla(), pressed: pal.press_plate().hsla() }
}

/// The plate's colours when the Dock answers the pointer with it ("Highlight only"), else `None`.
pub(super) fn on(pal: Palette, cx: &App) -> Option<Colours> {
    cx.try_global::<crate::settings::Settings>().is_some_and(|s| s.dock_hover().highlights()).then(|| colours(pal))
}

/// The plate's corner radius for its shorter side: a fifth of it, within what still reads as a rounded square.
pub(super) fn radius(side: f32) -> f32 {
    (side * 0.2).clamp(4.0, 12.0)
}

/// How the motions run: the Dock's animation speed in percent, or nothing moves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Pace {
    pub animate: bool,
    pub speed: u8,
}

impl Pace {
    pub fn now(cx: &App) -> Pace {
        Pace { animate: crate::settings::animations(), speed: plan::animation_speed(cx.try_global::<crate::settings::Settings>()) }
    }

    fn ms(self, ms: u32) -> u64 {
        if self.animate { u64::from(plan::paced(ms, self.speed)) } else { 0 }
    }
}

/// How strong the plate is: [`NONE`], [`HOVER`], [`PRESSED`], or on its way: from `from`, beginning at `start`, to `to` in `ms`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Level {
    from: f32,
    to: f32,
    start: u64,
    ms: u64,
}

impl Level {
    pub fn go(&mut self, to: f32, now: u64, pace: Pace) {
        if self.to == to {
            return;
        }
        let from = self.at(now);
        let ms = if to == NONE { OUT_MS } else if from >= HOVER { PRESS_MS } else { IN_MS };
        *self = Level { from, to, start: now, ms: pace.ms(ms) };
    }

    pub fn at(&self, now: u64) -> f32 {
        if now >= self.start + self.ms {
            return self.to;
        }
        let t = now.saturating_sub(self.start) as f32 / self.ms as f32;
        self.from + (self.to - self.from) * (1.0 - (1.0 - t).powi(3))
    }

    pub fn moving(&self, now: u64) -> bool {
        self.from != self.to && now < self.start + self.ms
    }
}

/// The plate's colour at `level`.
pub(super) fn tint(level: f32, Colours { hover, pressed }: Colours) -> Hsla {
    if level <= HOVER {
        return hover.opacity(level.max(0.0));
    }
    let (a, b, t) = (Rgba::from(hover), Rgba::from(pressed), (level - HOVER).min(1.0));
    let mix = |a: f32, b: f32| a + (b - a) * t;
    Rgba { r: mix(a.r, b.r), g: mix(a.g, b.g), b: mix(a.b, b.b), a: mix(a.a, b.a) }.into()
}

/// The middle island's plates: every icon has its own (the item it belongs to, and its strength), so the one that was left goes while
/// the next one comes.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Plates(Vec<(usize, Level)>);

impl Plates {
    /// The pointer is on item `target.0` with the strength `target.1`, or on none.
    pub fn follow(&mut self, target: Option<(usize, f32)>, now: u64, pace: Pace) {
        if let Some((ix, _)) = target
            && !self.0.iter().any(|p| p.0 == ix)
        {
            self.0.push((ix, Level::default()));
        }
        for (ix, level) in &mut self.0 {
            level.go(target.filter(|t| t.0 == *ix).map_or(NONE, |t| t.1), now, pace);
        }
        self.0.retain(|(_, level)| level.to != NONE || level.moving(now));
    }

    /// The items with a plate at `now`, and how strong each is.
    pub fn draw(&self, now: u64) -> impl Iterator<Item = (usize, f32)> {
        self.0.iter().map(move |(ix, level)| (*ix, level.at(now)))
    }

    pub fn moving(&self, now: u64) -> bool {
        self.0.iter().any(|(_, level)| level.moving(now))
    }
}

/// What a button's own plate knows between two frames.
#[derive(Default)]
struct Button {
    hovered: bool,
    pressed: bool,
    level: Level,
}

/// A plate that fills its parent, to be its first child: under the parent's content. `held` says whether the pointer is on the parent and
/// whether the button is down on it, for a parent that knows; without it the plate watches the pointer itself. The parent needs an id.
pub(super) fn plate(held: Option<(bool, bool)>, radius: Pixels, colours: Colours) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, cx| {
            let button = window.use_keyed_state("hover-plate", cx, |_, _| Button::default());
            let (now, pace) = (super::backdrop::now_ms(), Pace::now(cx));
            let level = button.update(cx, |b, _| {
                if let Some((h, p)) = held {
                    (b.hovered, b.pressed) = (h, p);
                }
                b.level.go(if !b.hovered { NONE } else if b.pressed { PRESSED } else { HOVER }, now, pace);
                b.level
            });
            if level.moving(now) {
                window.request_animation_frame();
            }
            if level.at(now) > 0.0 {
                window.paint_quad(fill(bounds, tint(level.at(now), colours)).corner_radii(radius));
            }
            if held.is_some() {
                return;
            }
            let set = move |button: &Entity<Button>, hovered: bool, pressed: bool, cx: &mut App| {
                let b = button.read(cx);
                if (b.hovered, b.pressed) != (hovered, pressed) {
                    button.update(cx, |b, cx| {
                        (b.hovered, b.pressed) = (hovered, pressed);
                        cx.notify();
                    });
                }
            };
            let (b, h) = (button.clone(), hitbox.clone());
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    let pressed = b.read(cx).pressed && ev.pressed_button == Some(MouseButton::Left);
                    set(&b, h.is_hovered(window), pressed, cx);
                }
            });
            let (b, h) = (button.clone(), hitbox);
            window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && ev.button == MouseButton::Left && h.is_hovered(window) {
                    set(&b, true, true, cx);
                }
            });
            let b = button.clone();
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                    let hovered = b.read(cx).hovered;
                    set(&b, hovered, false, cx);
                }
            });
            window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    set(&button, false, false, cx);
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

/// How a button of the side islands answers the pointer: with this plate (`soft`), or with the colours `hover` and `pressed`, there and
/// gone at once.
pub(super) trait Answers: Sized {
    fn answers(self, soft: Option<Colours>, radius: Pixels, hover: Hsla, pressed: Hsla) -> Self;
}

impl Answers for Stateful<Div> {
    fn answers(self, soft: Option<Colours>, radius: Pixels, hover: Hsla, pressed: Hsla) -> Self {
        if let Some(colours) = soft {
            self.relative().child(plate(None, radius, colours))
        } else {
            self.hover(move |s| s.bg(hover)).active(move |s| s.bg(pressed))
        }
    }
}

#[cfg(test)]
mod tests {
    // (not `*`: gpui's own `test` would come along and stand in the place of `#[test]`)
    use super::{HOVER, Level, NONE, PRESSED, Pace, Plates, radius};

    const PACE: Pace = Pace { animate: true, speed: 100 };
    const STILL: Pace = Pace { animate: false, speed: 100 };

    #[test]
    fn the_plate_fades_and_then_rests() {
        let mut l = Level::default();
        assert!(!l.moving(0));
        l.go(HOVER, 1000, PACE);
        assert!(l.at(1000) == 0.0 && l.at(1040) > 0.3 && l.at(1040) < 1.0 && l.moving(1040));
        // (left on the way in: it goes from where it was)
        let half = l.at(1040);
        l.go(NONE, 1040, PACE);
        assert_eq!(l.at(1040), half);
        assert!(l.at(1100) < half);
        assert_eq!((l.at(1160), l.moving(1160)), (0.0, false));
        l.go(PRESSED, 2000, STILL);
        assert_eq!((l.at(2000), l.moving(2000)), (PRESSED, false));
    }

    #[test]
    fn every_icon_has_its_own_plate() {
        let mut p = Plates::default();
        let drawn = |p: &Plates, now| p.draw(now).collect::<Vec<_>>();
        p.follow(Some((1, HOVER)), 0, PACE);
        assert_eq!((drawn(&p, 200), p.moving(200)), (vec![(1, HOVER)], false), "a resting pointer asks for no frame");
        // on to the next icon: the first plate goes while the second one comes
        p.follow(Some((2, HOVER)), 200, PACE);
        assert!(p.moving(240));
        assert!(matches!(drawn(&p, 240)[..], [(1, a), (2, b)] if a > 0.0 && a < 1.0 && b > 0.0 && b < 1.0));
        p.follow(Some((2, HOVER)), 400, PACE);
        assert_eq!(drawn(&p, 400), [(2, HOVER)]);
        // held down, and away
        p.follow(Some((2, PRESSED)), 400, PACE);
        assert_eq!(drawn(&p, 500), [(2, PRESSED)]);
        p.follow(None, 500, PACE);
        p.follow(None, 700, PACE);
        assert_eq!(p, Plates::default());
    }

    #[test]
    fn without_animations_nothing_lingers() {
        let mut p = Plates::default();
        p.follow(Some((1, HOVER)), 0, STILL);
        assert_eq!(p.draw(0).collect::<Vec<_>>(), [(1, HOVER)]);
        p.follow(Some((2, PRESSED)), 5, STILL);
        assert_eq!(p.draw(5).collect::<Vec<_>>(), [(2, PRESSED)]);
        p.follow(None, 6, STILL);
        assert!(p.draw(6).next().is_none() && !p.moving(6));
    }

    #[test]
    fn the_radius_follows_the_plate() {
        assert_eq!([radius(12.0), radius(40.0), radius(80.0)], [4.0, 8.0, 12.0]);
    }
}
