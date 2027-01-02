//! The switcher's entrance and exit: the whole window (its glass, what the view draws and the live pictures of DWM alike) fades in as it
//! comes on the screen and fades out as it goes. Neither is waited for: the first picture on the screen comes when it always came, only
//! not yet at full strength, the keys work from the start, and on the way out the chosen window comes to the front and the mouse goes
//! through while the switcher is still fading.
//!
//! No fade when animations are off (Settings › Appearance › Animations) or the Dock runs in its performance mode; the Dock's own
//! animation speed counts here too.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use gpui::{App, BackgroundExecutor};
use rf_win::dock::fade;

use crate::dock::plan;
use crate::settings::Settings;

const IN_MS: u32 = 120;
const OUT_MS: u32 = 90;
/// The fade in is this far on when the window appears: its first picture is to be seen, not a frame of nothing.
const HEAD_START_MS: u32 = 16;
const STEP: Duration = Duration::from_millis(8);

/// One switcher window's fade: how strong it stands on the screen now, and how long its ways in and out take.
#[derive(Clone)]
pub struct Fade {
    hwnd: isize,
    now: Arc<AtomicU8>,
    speed: u8,
}

impl Fade {
    /// `None` when the switcher is to be there and gone at once.
    pub fn wanted(hwnd: isize, cx: &App) -> Option<Fade> {
        crate::dock::preview_fade::wanted(cx).then(|| Fade { hwnd, now: Arc::new(AtomicU8::new(255)), speed: plan::animation_speed(cx.try_global::<Settings>()) })
    }

    fn set(&self, alpha: u8) {
        if self.now.swap(alpha, Ordering::SeqCst) != alpha {
            fade::set_alpha(self.hwnd, alpha);
        }
    }

    /// While the window is still cloaked: the strength it will appear with.
    pub fn before_reveal(&self) {
        self.set(fade::alpha_at(0, 255, HEAD_START_MS as f32 / IN_MS as f32));
    }

    /// The rest of the way in. Dropped (the switcher closes) it stops where it is, and [`Fade::out`] goes on from there.
    pub async fn come_in(self, exec: BackgroundExecutor) {
        self.go(0, 255, HEAD_START_MS, IN_MS, exec).await;
    }

    pub async fn out(self, exec: BackgroundExecutor) {
        let from = self.now.load(Ordering::SeqCst);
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
