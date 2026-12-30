//! The hover preview fades in and out instead of appearing and vanishing at once. The whole window is faded (`rf_win::dock::fade`),
//! so the live pictures DWM draws into it go with the cards. One preview window, so one fade at a time: a new one takes over from
//! where the last one was.
//!
//! No fade when animations are off (Settings → Appearance → Animations) or the dock runs in its performance mode.

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use gpui::{App, AsyncApp};
use rf_win::dock::fade;

use crate::settings::Settings;

const IN_MS: u64 = 140;
const OUT_MS: u64 = 110;
const SWAP_OUT_MS: u64 = 70;
const STEP: Duration = Duration::from_millis(8);

/// The fade that is running; a later one makes it stop.
static RUN: AtomicU64 = AtomicU64::new(0);
/// The window's opacity now (255 until the first fade: it is an ordinary window till then).
static NOW: AtomicU8 = AtomicU8::new(255);

pub fn wanted(cx: &App) -> bool {
    // Without an X11 compositor transparent pixels appear black (#4875).
    #[cfg(target_os = "linux")]
    if rf_win::dock::x11_shape::active() { return false; }
    !cx.try_global::<Settings>().is_some_and(|s| s.dock_performance) && crate::settings::animations()
}

fn visible(hwnd: isize, _cx: &mut AsyncApp) -> bool {
    #[cfg(windows)]
    { fade::is_visible(hwnd) }
    #[cfg(target_os = "linux")]
    { _cx.update(|cx| super::hover_preview::linux_opacity(hwnd, None, cx)) }
}

fn set(hwnd: isize, alpha: u8, _cx: &mut AsyncApp) {
    #[cfg(windows)]
    fade::set_alpha(hwnd, alpha);
    #[cfg(target_os = "linux")]
    _cx.update(|cx| super::hover_preview::linux_opacity(hwnd, Some(alpha), cx));
    NOW.store(alpha, Ordering::SeqCst);
}

/// Before the window is shown. A hidden one starts from nothing; one that is still fading out goes on from where it is.
pub fn before_show(hwnd: isize, animate: bool, cx: &mut AsyncApp) {
    RUN.fetch_add(1, Ordering::SeqCst);
    if !animate {
        if NOW.load(Ordering::SeqCst) != 255 {
            set(hwnd, 255, cx);
        }
    } else if !visible(hwnd, cx) {
        set(hwnd, 0, cx);
    }
}

pub async fn fade_in(hwnd: isize, cx: &mut AsyncApp) {
    go(hwnd, 255, IN_MS, cx).await;
}

/// Fades the window out. False when the preview was opened again meanwhile: the window is then not to be hidden.
pub async fn fade_out(hwnd: isize, animate: bool, cx: &mut AsyncApp) -> bool {
    if !animate {
        return true;
    }
    go(hwnd, 0, OUT_MS, cx).await
}

/// The open preview fades out to become another app's (shorter than a closing one: the next is waiting). Gives the fade's number
/// for [`recover`].
pub async fn dip(hwnd: isize, cx: &mut AsyncApp) -> u64 {
    go(hwnd, 0, SWAP_OUT_MS, cx).await;
    RUN.load(Ordering::SeqCst)
}

/// After a [`dip`] whose next preview did not come (nothing has faded since): the window is still open and must not stay unseen.
pub async fn recover(hwnd: isize, run: u64, cx: &mut AsyncApp) {
    cx.background_executor().timer(Duration::from_millis(300)).await;
    if RUN.load(Ordering::SeqCst) == run && visible(hwnd, cx) && NOW.load(Ordering::SeqCst) != 255 {
        go(hwnd, 255, IN_MS, cx).await;
    }
}

async fn go(hwnd: isize, to: u8, full_ms: u64, cx: &mut AsyncApp) -> bool {
    let run = RUN.fetch_add(1, Ordering::SeqCst) + 1;
    let from = NOW.load(Ordering::SeqCst);
    let span = fade::span_ms(from, to, full_ms);
    let started = Instant::now();
    loop {
        let t = if span == 0 { 1.0 } else { started.elapsed().as_millis() as f32 / span as f32 };
        let alpha = fade::alpha_at(from, to, t);
        if alpha != NOW.load(Ordering::SeqCst) {
            set(hwnd, alpha, cx);
        }
        if t >= 1.0 {
            return true;
        }
        cx.background_executor().timer(STEP).await;
        if RUN.load(Ordering::SeqCst) != run {
            return false;
        }
    }
}
