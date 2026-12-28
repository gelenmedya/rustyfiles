//! The desktop's icons hide by themselves after a time without use and come back at a click on the desktop (Settings, Desktop: "Hide
//! the icons when not in use"; off by default). Meant for OLED screens, where icons that never move burn in.
//!
//! WHAT COUNTS AS USE: a press, the wheel, a key or a file dragged over the desktop, and the pointer moving over it while the icons are
//! shown. The pointer alone does not bring them back: passing over the desktop on the way to a window would show them all the time.
//! They never go while something is being done with them (a rename, a drag, a rubber band, an open menu or question).
//!
//! The monitors' views hide and show together: each has its own clock, and every use is told to the others.
//!
//! [`IconHide`] is the state and its decisions, without a window; the rest hooks it up to the view.

use std::time::{Duration, Instant};

use gpui::*;

use super::view::DesktopView;
use crate::settings::Settings;

/// How long the icons take to fade out or in.
const FADE: Duration = Duration::from_millis(300);

/// How often the icons are looked at again while something is being done with them.
const BUSY_LOOK: Duration = Duration::from_secs(1);

/// The time without use after which the icons hide; `None` while the setting is off.
pub(super) fn after(s: &Settings) -> Option<Duration> {
    s.desktop_icons_autohide.then(|| Duration::from_secs(u64::from(s.desktop_icons_autohide_after())))
}

/// Whether the icons are away, since when they have not been used, and the fade between the two.
pub(super) struct IconHide {
    used: Instant,
    away: bool,
    fade: Option<Instant>,
}

impl IconHide {
    pub fn new(now: Instant) -> IconHide {
        IconHide { used: now, away: false, fade: None }
    }

    pub fn away(&self) -> bool {
        self.away
    }

    /// The icons were used: they stay, or come back. True when they were away.
    pub fn wake(&mut self, now: Instant) -> bool {
        self.used = now;
        self.turn(false, now)
    }

    /// How long until the icons are due to hide (zero: now).
    pub fn left(&self, now: Instant, after: Duration) -> Duration {
        after.saturating_sub(now.saturating_duration_since(self.used))
    }

    /// Hides the icons. True when they were shown.
    pub fn hide(&mut self, now: Instant) -> bool {
        self.turn(true, now)
    }

    fn turn(&mut self, away: bool, now: Instant) -> bool {
        if self.away == away {
            return false;
        }
        // (turned round in the middle of a fade: it goes on from the opacity it has)
        let done = self.fade.map_or(1.0, |t| fraction(t, now));
        self.away = away;
        self.fade = Some(now.checked_sub(FADE.mul_f32(1.0 - done)).unwrap_or(now));
        true
    }

    /// The icons' opacity now (0: not drawn at all), and whether it is still changing.
    pub fn opacity(&mut self, now: Instant, animate: bool) -> (f32, bool) {
        let done = if animate { self.fade.map_or(1.0, |t| fraction(t, now)) } else { 1.0 };
        if done >= 1.0 {
            self.fade = None;
        }
        (if self.away { 1.0 - done } else { done }, done < 1.0)
    }
}

fn fraction(from: Instant, now: Instant) -> f32 {
    (now.saturating_duration_since(from).as_secs_f32() / FADE.as_secs_f32()).clamp(0.0, 1.0)
}

impl DesktopView {
    /// The desktop was used here: the icons of every monitor stay, or come back.
    pub(super) fn wake_icons(&mut self, cx: &mut Context<Self>) {
        self.wake_own_icons(cx);
        let (me, peers) = (cx.entity_id(), self.peers.clone());
        peers.for_others(me, cx, |v, cx| v.wake_own_icons(cx));
    }

    /// The pointer moved over the desktop: icons that are shown stay, hidden ones stay hidden.
    pub(super) fn keep_icons(&mut self, cx: &mut Context<Self>) {
        if self.icon_task.is_some() && !self.icon_hide.away() {
            self.wake_icons(cx);
        }
    }

    fn wake_own_icons(&mut self, cx: &mut Context<Self>) {
        if self.icon_hide.wake(Instant::now()) {
            cx.notify();
        }
    }

    /// Something is being done with the icons: they do not go now.
    fn icons_busy(&self, cx: &App) -> bool {
        self.renaming.is_some()
            || self.want_rename.is_some()
            || self.drag.is_some()
            || self.band.is_some()
            || self.press.is_some()
            || crate::fluent_menu::is_open(cx)
            || crate::prompt::active_id(cx).is_some()
    }

    /// Keeps the clock in line with the setting: it runs while the setting is on and the icons are shown. Called for every frame, as a
    /// change of the setting and icons that came back both draw one.
    pub(super) fn sync_icon_hide(&mut self, cx: &mut Context<Self>) {
        if after(cx.global::<Settings>()).is_none() {
            self.icon_task = None;
            self.icon_hide.wake(Instant::now());
            return;
        }
        if self.icon_task.is_some() || self.icon_hide.away() {
            return;
        }
        self.icon_hide.wake(Instant::now());
        self.icon_task = Some(cx.spawn(async move |this, cx| {
            let mut wait = Duration::ZERO;
            loop {
                cx.background_executor().timer(wait).await;
                let next = this.update(cx, |v, cx| v.icon_clock(cx));
                match next {
                    Ok(Some(d)) => wait = d,
                    _ => break,
                }
            }
        }));
    }

    /// One look at the clock: how long to wait for the next, or `None` when there is nothing to wait for.
    fn icon_clock(&mut self, cx: &mut Context<Self>) -> Option<Duration> {
        let now = Instant::now();
        let Some(after) = after(cx.global::<Settings>()) else {
            self.icon_task = None;
            cx.notify();
            return None;
        };
        if self.icons_busy(cx) {
            self.wake_icons(cx);
            return Some(BUSY_LOOK);
        }
        let left = self.icon_hide.left(now, after);
        if !left.is_zero() {
            // (at most a second at a time, so that a shorter time chosen in Settings counts at once)
            return Some(left.min(BUSY_LOOK));
        }
        self.icon_hide.hide(now);
        // (nothing stays selected out of sight: Delete would act on it)
        self.sel.clear();
        self.icon_task = None;
        cx.notify();
        None
    }
}

#[cfg(test)]
mod tests {
    // (explicit names: `use super::*` brings in the toolkit's own `test` attribute through its glob and breaks `#[test]`)
    use super::{FADE, IconHide, after};
    use crate::settings::Settings;
    use std::time::{Duration, Instant};

    #[test]
    fn the_icons_go_after_the_time_without_use_and_come_back_at_a_click() {
        let t0 = Instant::now();
        let wait = Duration::from_secs(10);
        let mut h = IconHide::new(t0);
        assert_eq!(h.left(t0 + Duration::from_secs(4), wait), Duration::from_secs(6));
        // used in between: the time starts again
        assert!(!h.wake(t0 + Duration::from_secs(4)), "they were not away");
        assert_eq!(h.left(t0 + Duration::from_secs(10), wait), Duration::from_secs(4));
        assert!(h.left(t0 + Duration::from_secs(14), wait).is_zero());
        assert!(h.hide(t0 + Duration::from_secs(14)) && h.away());
        assert!(!h.hide(t0 + Duration::from_secs(15)), "away already");
        assert!(h.wake(t0 + Duration::from_secs(60)) && !h.away());
        assert_eq!(h.left(t0 + Duration::from_secs(60), wait), wait);
    }

    #[test]
    fn the_fade_ends_and_turns_round_where_it_is() {
        let t0 = Instant::now();
        let mut h = IconHide::new(t0);
        assert_eq!(h.opacity(t0, true), (1.0, false), "at rest: no frames asked for");
        h.hide(t0);
        let (o, going) = h.opacity(t0 + FADE / 2, true);
        assert!((o - 0.5).abs() < 0.01 && going);
        // a click in the middle of it: from the same opacity back up
        h.wake(t0 + FADE / 2);
        assert!((h.opacity(t0 + FADE / 2, true).0 - 0.5).abs() < 0.01);
        assert_eq!(h.opacity(t0 + FADE * 2, true), (1.0, false));
        // with the animations off they go at once
        h.hide(t0 + FADE * 3);
        assert_eq!(h.opacity(t0 + FADE * 3, false), (0.0, false));
    }

    #[test]
    fn off_by_default_and_a_time_written_by_hand_is_cut_to_the_range() {
        assert_eq!(after(&Settings::default()), None);
        let on = |secs| after(&Settings { desktop_icons_autohide: true, desktop_icons_autohide_secs: secs, ..Default::default() });
        assert_eq!(on(25), Some(Duration::from_secs(25)));
        assert_eq!(on(0), Some(Duration::from_secs(1)));
        assert_eq!(on(u16::MAX), Some(Duration::from_secs(3600)));
    }
}
