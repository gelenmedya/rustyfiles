//! Auto-hide with motion (Settings > Dock, "Otomatik gizleme hareketli olsun"): the islands slide down below the screen's edge and
//! fade as they go, and come back up the same way, instead of vanishing and appearing in one frame.
//!
//! WHY. Auto-hide shows and hides the islands' windows: the dock is there in one frame and gone in the next, and the pointer at the
//! bottom edge makes it pop up under it. A user asked for the dock to come and go as a Mac's does, out of the way but seen going. It
//! is a choice of its own, off by default like the livelier animations; with the app's animations off it is the pop it always was.
//!
//! HOW. Pure rules, no window and no clock of their own: the host (`rf-app/src/dock/host.rs`) eases `shown` between 1 (the dock up)
//! and 0 (away) on the frame clock, with the spring the thin dock and the magnification use, and hides the windows once it is at 0.
//! The windows never move (a moved window is a new copy of the screen and a new blur for the glass, every frame): only the glass in
//! each changes, its shape and its opacity, which the engine draws again from the backdrop it has, and so does the part of each
//! window that takes the pointer. The glass goes down by [`travel`], until its top is at the window's bottom edge, which is the
//! screen's while auto-hide reserves no band; the window cuts it there ([`glass`]) as the screen's edge would. The contents go down
//! with it and fade a little ahead of the glass ([`content_opacity`]). A turn in mid motion (the pointer back while the dock is
//! going) goes on from where the dock is with the speed it has: the spring has no jump, and neither has anything here. What keeps the
//! dock up today (a panel, a menu, a hover preview) keeps it up the same way; a full-screen program hides it at once ([`slides`]), and
//! a panel opened while it is away (the Start corner) has it up at once, so that the panel opens from the islands where they stand.

/// Whether auto-hide's going and coming is the slide: only with its switch on (`motion`) and the app's animations on. A full-screen
/// program (a game) hides the dock at once as it always did, whatever the switch says.
pub fn slides(motion: bool, animations: bool, fullscreen: bool) -> bool {
    motion && animations && !fullscreen
}

/// How far the glass `full` (x, y, w, h, device px in its window) goes down until it is wholly out of a window `window_h` px high.
pub fn travel(full: [f32; 4], window_h: f32) -> f32 {
    (window_h - full[1]).max(0.0)
}

/// `shown` as the rules take it: 0 to 1, and a value that is not a number is the dock up (a glass lost for a NaN would look broken).
fn sane(shown: f32) -> f32 {
    if shown.is_nan() { 1.0 } else { shown.clamp(0.0, 1.0) }
}

/// How far down the island is at `shown` (1: up, 0: away), device px, for a [`travel`] of `travel`.
pub fn offset(travel: f32, shown: f32) -> f32 {
    travel * (1.0 - sane(shown))
}

/// The glass at `shown`: the full glass `full` moved down by [`offset`] and cut at the window's bottom edge (`window_h`). Up it is
/// `full` itself, to the bit; away it has no height (nothing drawn, nothing that takes the pointer).
pub fn glass(full: [f32; 4], window_h: f32, shown: f32) -> [f32; 4] {
    if sane(shown) >= 1.0 {
        return full;
    }
    let y = full[1] + offset(travel(full, window_h), shown);
    [full[0], y, full[2], full[3].min(window_h - y).max(0.0)]
}

/// How opaque the glass is at `shown`.
pub fn glass_opacity(shown: f32) -> f32 {
    sane(shown)
}

/// How opaque the islands' contents are at `shown`: its square, never more than the glass's, so that the icons and the clock are gone
/// a little before the glass that holds them, and come in only once it is mostly up.
pub fn content_opacity(shown: f32) -> f32 {
    let s = sane(shown);
    s * s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dock::magnify::{FADE_MS, Presence};

    /// The middle island's glass in its window at 100 %: 52 px from the left, 34 from the top (the headroom), 72 high, in a window
    /// that ends 4 px under it (the bottom margin: the screen's edge).
    const MIDDLE: [f32; 4] = [52.0, 34.0, 600.0, 72.0];
    const MIDDLE_WINDOW_H: f32 = 110.0;

    #[test]
    fn up_is_the_dock_of_today_to_the_bit() {
        assert_eq!(glass(MIDDLE, MIDDLE_WINDOW_H, 1.0), MIDDLE);
        assert_eq!(glass(MIDDLE, MIDDLE_WINDOW_H, 3.0), MIDDLE, "out of the range is up");
        assert_eq!(glass(MIDDLE, MIDDLE_WINDOW_H, f32::NAN), MIDDLE, "not a number is up");
        assert_eq!((offset(76.0, 1.0), glass_opacity(1.0), content_opacity(1.0)), (0.0, 1.0, 1.0));
    }

    #[test]
    fn away_the_glass_is_below_the_window_s_edge_with_nothing_left() {
        assert_eq!(travel(MIDDLE, MIDDLE_WINDOW_H), 76.0, "its height and the bottom margin");
        let g = glass(MIDDLE, MIDDLE_WINDOW_H, 0.0);
        assert_eq!((g[1], g[3]), (MIDDLE_WINDOW_H, 0.0));
        assert_eq!((glass_opacity(0.0), content_opacity(0.0)), (0.0, 0.0));
        assert_eq!(glass(MIDDLE, MIDDLE_WINDOW_H, -2.0), g);
        // a side island the same way, with its own travel
        let side = [4.0, 4.0, 330.0, 48.0];
        assert_eq!(glass(side, 56.0, 0.0)[3], 0.0);
        assert_eq!(travel(side, 56.0), 52.0);
    }

    /// On the way the glass keeps its width and its place across, goes down and is cut at the window's edge, never higher than it was
    /// nor reaching under the window; the contents are fainter than the glass all the way and both only grow with `shown`.
    #[test]
    fn on_the_way_the_glass_slides_and_is_cut_at_the_edge_and_the_contents_lead_the_fade() {
        let (mut last_y, mut last_h) = (f32::MAX, -1.0f32);
        for k in 0..=100 {
            let s = k as f32 / 100.0;
            let g = glass(MIDDLE, MIDDLE_WINDOW_H, s);
            assert_eq!((g[0], g[2]), (MIDDLE[0], MIDDLE[2]), "{s}");
            assert!(g[1] >= MIDDLE[1] && g[1] + g[3] <= MIDDLE_WINDOW_H + 1e-3 && g[3] <= MIDDLE[3], "{s}: {g:?}");
            assert!(g[1] <= last_y + 1e-3 && g[3] >= last_h - 1e-3, "{s}: up as `shown` grows");
            (last_y, last_h) = (g[1], g[3]);
            assert!(content_opacity(s) <= glass_opacity(s) + 1e-6, "{s}");
        }
        // half way: the top half way down, the glass already cut at the edge
        let half = glass(MIDDLE, MIDDLE_WINDOW_H, 0.5);
        assert_eq!(half[1], MIDDLE[1] + 38.0);
        assert_eq!(half[1] + half[3], MIDDLE_WINDOW_H);
    }

    /// The motion the host draws: `shown` on a spring of the frame clock. The pointer back in mid slide turns it round where it is: no
    /// frame of the glass, its opacity or its contents jumps, and the dock goes back up.
    #[test]
    fn a_turn_in_mid_slide_goes_on_from_where_the_dock_is() {
        let mut p = Presence::new(FADE_MS);
        p.enter(0);
        let t0 = 10_000;
        p.leave(t0);
        let frame = 7u64;
        let turn = t0 + 12 * frame;
        let mut last: Option<([f32; 4], f32, f32)> = None;
        let mut biggest = 0.0f32;
        for k in 0..60 {
            let t = t0 + k * frame;
            if t == turn {
                p.enter(t);
            }
            let s = p.value(t);
            let now = (glass(MIDDLE, MIDDLE_WINDOW_H, s), glass_opacity(s), content_opacity(s));
            if let Some((g, o, c)) = last {
                let step = (now.0[1] - g[1]).abs();
                assert!(step < 8.0, "frame {k}: the glass moved {step} px in one frame");
                assert!((now.1 - o).abs() < 0.1, "frame {k}: a jump in the glass's fade");
                // (the contents' fade is the square of the glass's: never more than twice its step)
                assert!((now.2 - c).abs() <= 2.0 * (now.1 - o).abs() + 1e-6, "frame {k}: a jump in the contents' fade");
                biggest = biggest.max(step);
            }
            last = Some(now);
        }
        assert!(biggest > 0.5, "it moved");
        assert!(p.settled(t0 + 60 * frame + 1_000) && p.value(t0 + 60 * frame + 1_000) == 1.0, "and is up again");
        assert!(p.value(turn) < 1.0 && p.value(turn) > 0.0, "the turn came in mid slide");
    }

    #[test]
    fn with_the_switch_off_or_the_animations_off_it_is_the_pop_it_always_was() {
        assert!(slides(true, true, false));
        assert!(!slides(false, true, false), "the switch off");
        assert!(!slides(true, false, false), "the animations off");
        assert!(!slides(true, true, true), "a full-screen program");
        // (what the host does then: a spring of no length, the dock away in the same frame)
        let mut p = Presence::new(0);
        p.enter(0);
        p.leave(5);
        assert_eq!(p.value(5), 0.0);
        assert!(p.settled(5));
        assert_eq!(glass(MIDDLE, MIDDLE_WINDOW_H, p.value(5))[3], 0.0);
        assert_eq!(p.settles_at(), 0, "nothing to wait for before the windows go");
        p.enter(6);
        assert_eq!(glass(MIDDLE, MIDDLE_WINDOW_H, p.value(6)), MIDDLE);
    }

    /// The windows are hidden once the slide is over: from the moment the spring says it is at rest, the glass is wholly away.
    #[test]
    fn the_slide_ends_where_the_spring_comes_to_rest() {
        let mut p = Presence::new(FADE_MS);
        p.enter(0);
        p.leave(1_000);
        let end = p.settles_at();
        assert!(end > 1_000 && end < 1_000 + 2_000, "{end}");
        assert!(!p.settled(end - 1) && p.settled(end));
        assert_eq!(glass(MIDDLE, MIDDLE_WINDOW_H, p.value(end))[3], 0.0);
    }
}
