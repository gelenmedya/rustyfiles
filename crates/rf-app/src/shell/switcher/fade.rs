//! The switcher's entrance and exit: the whole window (its glass, what the view draws and the live pictures of DWM alike) fades in as it
//! comes on the screen and fades out as it goes. Neither is waited for: the first picture on the screen comes when it always came, only
//! not yet at full strength, the keys work from the start, and on the way out the chosen window comes to the front and the mouse goes
//! through while the switcher is still fading.
//!
//! Two ways more to choose from (Settings › Dock › Alt+Tab): the panel also rises a little, or its cards also grow a little. Both follow
//! the strength of the fade and have no clock of their own, so a switcher that leaves before it was all there goes back from where it is.
//!
//! No fade when animations are off (Settings › Appearance › Animations) or the Dock runs in its performance mode; the Dock's own
//! animation speed counts here too.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use gpui::{App, BackgroundExecutor};
use rf_win::dock::{Rect, fade};

use crate::dock::plan;
use crate::settings::Settings;

const IN_MS: u32 = 120;
const OUT_MS: u32 = 90;
/// The fade in is this far on when the window appears: its first picture is to be seen, not a frame of nothing.
const HEAD_START_MS: u32 = 16;
const STEP: Duration = Duration::from_millis(8);

/// How far below its place the panel starts (logical px).
const RISE: f32 = 14.0;
/// The size the cards start from, as a share of their own.
const GROW_FROM: f32 = 0.93;

/// What goes with the fade (`Settings::dock_switcher_motion`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Fade,
    Rise,
    Grow,
}

impl Way {
    pub fn of(setting: u8) -> Way {
        match setting {
            1 => Way::Rise,
            2 => Way::Grow,
            _ => Way::Fade,
        }
    }
}

/// How far below its place (device px) the rising panel stands at `alpha`.
fn below(alpha: u8, scale: f32) -> i32 {
    (RISE * scale * f32::from(255 - alpha) / 255.0).round() as i32
}

/// The size of the growing cards at `alpha`, as a share of their own.
fn share(alpha: u8) -> f32 {
    GROW_FROM + (1.0 - GROW_FROM) * f32::from(alpha) / 255.0
}

/// `r`, a rectangle in a panel of `size`, drawn `share` as large about the panel's middle.
pub fn about_middle(r: Rect, size: (i32, i32), share: f32) -> Rect {
    let at = |v: i32, whole: i32| {
        let middle = whole as f32 / 2.0;
        (middle + (v as f32 - middle) * share).round() as i32
    };
    Rect::new(at(r.left, size.0), at(r.top, size.1), at(r.right, size.0), at(r.bottom, size.1))
}

/// One switcher window's fade: how strong it stands on the screen now, and how long its ways in and out take.
#[derive(Clone)]
pub struct Fade {
    hwnd: isize,
    now: Arc<AtomicU8>,
    speed: u8,
    way: Way,
    scale: f32,
    /// The rising panel's own place (its top left corner on the screen), read when it stands there.
    home: Option<(i32, i32)>,
}

impl Fade {
    /// `None` when the switcher is to be there and gone at once.
    pub fn wanted(hwnd: isize, scale: f32, cx: &App) -> Option<Fade> {
        let settings = cx.try_global::<Settings>();
        let way = Way::of(settings.map_or(0, |s| s.dock_switcher_motion));
        crate::dock::preview_fade::wanted(cx)
            .then(|| Fade { hwnd, now: Arc::new(AtomicU8::new(255)), speed: plan::animation_speed(settings), way, scale, home: None })
    }

    fn set(&self, alpha: u8) {
        if self.now.swap(alpha, Ordering::SeqCst) != alpha {
            fade::set_alpha(self.hwnd, alpha);
            if let Some((x, y)) = self.home {
                fade::move_to(self.hwnd, x, y + below(alpha, self.scale));
            }
        }
    }

    /// Whether the cards grow with the fade: the view draws them anew at every frame of it then.
    pub fn grows(&self) -> bool {
        self.way == Way::Grow
    }

    /// How large the cards are drawn now, as a share of their size.
    pub fn share(&self) -> f32 {
        if self.grows() { share(self.now.load(Ordering::SeqCst)) } else { 1.0 }
    }

    /// The panel stands at its place now (it does at full strength only).
    fn at_home(&mut self) {
        if self.way == Way::Rise {
            self.home = rf_win::window::rect_of(self.hwnd).map(|r| (r[0], r[1]));
        }
    }

    /// All there, at once: the panel is about to get another place or size.
    pub fn finish(&self) {
        self.set(255);
    }

    /// While the window is still cloaked: the strength it will appear with.
    pub fn before_reveal(&mut self) {
        self.at_home();
        self.set(fade::alpha_at(0, 255, HEAD_START_MS as f32 / IN_MS as f32));
    }

    /// The rest of the way in. Dropped (the switcher closes) it stops where it is, and [`Fade::out`] goes on from there.
    pub async fn come_in(self, exec: BackgroundExecutor) {
        self.go(0, 255, HEAD_START_MS, IN_MS, exec).await;
    }

    pub async fn out(mut self, exec: BackgroundExecutor) {
        let from = self.now.load(Ordering::SeqCst);
        if from == 255 {
            self.at_home();
        }
        self.go(from, 0, 0, fade::span_ms(from, 0, OUT_MS.into()) as u32, exec).await;
    }

    async fn go(&self, from: u8, to: u8, head_start: u32, ms: u32, exec: BackgroundExecutor) {
        let started = Instant::now();
        let whole = plan::paced(ms, self.speed).max(1) as f32;
        loop {
            let t = head_start as f32 / ms.max(1) as f32 + started.elapsed().as_secs_f32() * 1000.0 / whole;
            self.set(fade::alpha_at(from, to, t));
            if t >= 1.0 {
                return;
            }
            exec.timer(STEP).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_that_is_no_way_is_the_plain_fade() {
        assert_eq!([0, 1, 2, 3, 255].map(Way::of), [Way::Fade, Way::Rise, Way::Grow, Way::Fade, Way::Fade]);
        assert_eq!(Way::of(Settings::default().dock_switcher_motion), Way::Fade);
    }

    #[test]
    fn the_panel_rises_to_its_place_and_the_cards_grow_to_their_size() {
        let on_the_way: Vec<u8> = (0..=30).map(|i| fade::alpha_at(0, 255, i as f32 / 30.0)).collect();
        assert!(on_the_way.windows(2).all(|w| below(w[0], 1.25) >= below(w[1], 1.25) && share(w[0]) <= share(w[1])));
        assert_eq!((below(0, 1.0), below(0, 2.0), below(255, 2.0)), (14, 28, 0), "the same distance to the eye on every monitor");
        assert_eq!((share(0), share(255)), (GROW_FROM, 1.0));
    }

    #[test]
    fn the_cards_grow_about_the_middle_and_end_exactly_on_their_places() {
        let (size, card) = ((1000, 400), Rect::new(20, 20, 260, 380));
        assert_eq!(about_middle(card, size, 1.0), card);
        assert_eq!(about_middle(Rect::new(0, 0, 1000, 400), size, 0.9), Rect::new(50, 20, 950, 380), "as far in on either side");
        let small = about_middle(card, size, 0.93);
        assert!(small.left > card.left && small.width() < card.width() && small.height() < card.height());
    }
}
