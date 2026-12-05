//! Full-edge maximised backdrop behind the Dock's floating islands when space is reserved and a maximised window is on that monitor.
//!
//! * `MergeBar`: liquid HyperGlass bar that stretches smoothly from the middle island's rounded, bordered glass over 520 ms,
//!   dissolving the left and right islands' facing inner borders and wiping their individual glasses pixel-by-pixel as its curved
//!   ends glide off the screen edges while filling the entire reserved band from pixel 0 to the last pixel with zero gaps or borders.
//! * `Blur`: live Windows DWM Acrylic frosted blur expanding smoothly from behind the middle island to fill the reserved band.
//! * `Solid`: near-opaque theme-matched bar with a crisp 1 px edge hairline expanding smoothly from behind the middle island.
//!
//! Animations are paced by hardware DWM VSync (`DwmFlush`) while a transition is in flight (0% idle CPU when settled), and
//! right-clicking anywhere on an active backdrop opens the Dock's own menu (`island_menu`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures::StreamExt;
use gpui_kit::*;
use rf_win::dock::band_backdrop::{
    self, Spec, Style, merge_bar_frame, morph_rect, pill_wipe_effects, to_local_shape,
};
use rf_win::dock::layout::{DockEdge, Rect};
use rf_win::glass::GlassEffects;

use super::host::{self, MonId};

const MERGE_MS: u64 = 520;
const ARM_TIMEOUT_MS: u64 = 220;
const WATCH_EVERY: Duration = Duration::from_secs(2);

/// False from [`stop`] on: an update still waiting in the message loop must not recreate the windows.
static ON: AtomicBool = AtomicBool::new(false);
/// True while at least one monitor has an active animation; drives the hardware VSync pacer thread (0% idle CPU when false).
static VSYNC_ON: AtomicBool = AtomicBool::new(false);

/// Snapshot of one monitor's dock state read from `host.rs`.
#[derive(Clone, Copy, Debug)]
pub(super) struct MonInput {
    pub mon: MonId,
    pub wanted: bool,
    pub style: Style,
    pub dark: bool,
    pub use_glass: bool,
    pub edge: DockEdge,
    pub band: Rect,
    pub left_glass: Option<Rect>,
    pub middle_glass: Option<Rect>,
    pub right_glass: Option<Rect>,
    pub left_win: Option<Rect>,
    pub middle_win: Option<Rect>,
    pub right_win: Option<Rect>,
    pub radius_px: f32,
    pub behind_hwnd: isize,
}

struct MonAnim {
    mon: MonId,
    style: Style,
    progress: f32,
    from: f32,
    target: f32,
    started: Instant,
    dur_ms: u64,
    /// Waiting briefly for a newly-attached HyperGlass backdrop window to present its first frame before sweeping outward.
    arming_since: Option<Instant>,
    last: MonInput,
}

impl MonAnim {
    fn new(input: MonInput, now: Instant) -> Self {
        Self {
            mon: input.mon,
            style: input.style,
            progress: 0.0,
            from: 0.0,
            target: 0.0,
            started: now,
            dur_ms: 0,
            arming_since: None,
            last: input,
        }
    }

    fn is_animating(&self) -> bool {
        self.arming_since.is_some() || (self.progress - self.target).abs() > 0.001
    }
}

struct BackdropHost {
    mons: Vec<MonAnim>,
    anim_alive: bool,
    anim_task: Option<Task<()>>,
    _right_clicks: Task<()>,
    _slow: Task<()>,
}

impl Global for BackdropHost {}

fn me(cx: &mut App) -> Option<&mut BackdropHost> {
    if cx.has_global::<BackdropHost>() { Some(cx.global_mut::<BackdropHost>()) } else { None }
}

fn backdrop_duration(_style: Style, animations_on: bool) -> u64 {
    if animations_on { MERGE_MS } else { 0 }
}

fn step_linear(progress: &mut f32, from: f32, target: f32, started: Instant, dur_ms: u64, now: Instant) {
    if (*progress - target).abs() <= 0.001 {
        return;
    }
    if dur_ms == 0 {
        *progress = target;
        return;
    }
    let frac = (now.saturating_duration_since(started).as_secs_f32() * 1000.0 / dur_ms as f32).clamp(0.0, 1.0);
    *progress = from + (target - from) * frac;
    if frac >= 1.0 {
        *progress = target;
    }
}

pub(super) fn start(cx: &mut App) {
    let (rc_tx, mut rc_rx) = futures::channel::mpsc::unbounded::<(u32, i32, i32)>();
    band_backdrop::on_right_click(move |mon, x, y| {
        let _ = rc_tx.unbounded_send((mon, x, y));
    });
    let right_clicks = cx.spawn(async move |cx| {
        while let Some((mon, x, y)) = rc_rx.next().await {
            cx.update(|cx| host::open_backdrop_menu(MonId(mon), x, y, cx));
        }
    });
    let slow = cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(WATCH_EVERY).await;
            cx.update(refresh);
        }
    });
    ON.store(true, Ordering::Relaxed);
    cx.set_global(BackdropHost {
        mons: Vec::new(),
        anim_alive: false,
        anim_task: None,
        _right_clicks: right_clicks,
        _slow: slow,
    });
    refresh(cx);
}

/// Synchronises backdrop windows, per-island progressive clip effects, and solid-mode hand-offs with the docks' current state.
pub(super) fn refresh(cx: &mut App) {
    if !cx.has_global::<BackdropHost>() {
        return;
    }
    let inputs = host::backdrop_inputs(cx);
    let animations_on = crate::settings::animations();
    let now = Instant::now();

    let (specs, handovers, effects, need_anim) = {
        let Some(h) = me(cx) else { return };

        let active_ids: Vec<MonId> = inputs.iter().map(|i| i.mon).collect();
        h.mons.retain(|m| active_ids.contains(&m.mon));

        for &inp in &inputs {
            let entry = match h.mons.iter_mut().find(|m| m.mon == inp.mon) {
                Some(e) => e,
                None => {
                    h.mons.push(MonAnim::new(inp, now));
                    h.mons.last_mut().unwrap()
                }
            };

            if entry.style != inp.style {
                entry.style = inp.style;
                entry.arming_since = None;
                entry.progress = 0.0;
                entry.from = 0.0;
                entry.target = 0.0;
            }

            if inp.wanted || entry.progress > 0.001 || entry.arming_since.is_some() {
                entry.last = inp;
            }

            let want: f32 = if inp.wanted { 1.0 } else { 0.0 };
            if (want - entry.target).abs() > 0.001 {
                let dur = backdrop_duration(inp.style, animations_on);
                entry.target = want;
                entry.from = entry.progress;
                entry.dur_ms = dur;
                entry.started = now;
                if want > 0.5 && inp.style == Style::MergeBar && inp.use_glass && entry.progress <= 0.001 {
                    entry.arming_since = Some(now);
                } else {
                    entry.arming_since = None;
                }
            }

            if let Some(since) = entry.arming_since {
                let ready = band_backdrop::glass_ready(inp.mon.0) || now.saturating_duration_since(since).as_millis() as u64 >= ARM_TIMEOUT_MS;
                if ready {
                    entry.arming_since = None;
                    entry.from = 0.0;
                    entry.started = now;
                    entry.dur_ms = backdrop_duration(inp.style, animations_on);
                    entry.progress = if entry.dur_ms == 0 { entry.target } else { 0.01 };
                }
            } else {
                step_linear(&mut entry.progress, entry.from, entry.target, entry.started, entry.dur_ms, now);
            }
        }

        let mut specs = Vec::new();
        let mut handovers: Vec<(MonId, bool, bool, bool)> = Vec::new();
        let mut effects: Vec<(MonId, GlassEffects, GlassEffects, GlassEffects)> = Vec::new();
        let mut need_anim = false;

        for m in &h.mons {
            need_anim |= m.is_animating();
            let inp = m.last;
            let visible = (m.arming_since.is_some() || m.progress > 0.001) && inp.behind_hwnd != 0;
            if !visible {
                effects.push((m.mon, GlassEffects::default(), GlassEffects::default(), GlassEffects::default()));
                handovers.push((m.mon, false, false, false));
                continue;
            }

            let mut l_fx = GlassEffects::default();
            let mut m_fx = GlassEffects::default();
            let mut r_fx = GlassEffects::default();
            let mut handover = (false, false, false);

            match m.style {
                Style::MergeBar => {
                    let win_rect = inp.band;
                    let start_raw = inp.middle_glass.unwrap_or(win_rect);
                    let start_rect = Rect::new(
                        start_raw.left.clamp(win_rect.left, win_rect.right),
                        start_raw.top.clamp(win_rect.top, win_rect.bottom),
                        start_raw.right.clamp(win_rect.left, win_rect.right),
                        start_raw.bottom.clamp(win_rect.top, win_rect.bottom),
                    );
                    let (bar_ltrb, radius_px, rim_edges) =
                        merge_bar_frame(start_rect, win_rect, inp.radius_px, inp.edge, m.progress);
                    let shape = to_local_shape(bar_ltrb, win_rect);
                    let active_wipe = m.arming_since.is_none() && m.progress > 0.001;

                    let (pl, pm, pr) = pill_wipe_effects(
                        active_wipe,
                        bar_ltrb,
                        inp.radius_px,
                        inp.left_glass.zip(inp.left_win),
                        inp.middle_win,
                        inp.right_glass.zip(inp.right_win),
                        inp.edge,
                    );
                    if inp.use_glass {
                        l_fx = pl;
                        m_fx = pm;
                        r_fx = pr;
                    } else {
                        handover = (pl.clip_rect == Some([0.0; 4]), pm.clip_rect == Some([0.0; 4]), pr.clip_rect == Some([0.0; 4]));
                    }

                    specs.push(Spec {
                        mon: m.mon.0,
                        rect: win_rect,
                        edge: inp.edge,
                        style: m.style,
                        dark: inp.dark,
                        use_glass: inp.use_glass,
                        shape,
                        radius_px,
                        rim_edges,
                        alpha: 1.0,
                        behind_hwnd: inp.behind_hwnd,
                    });
                }
                Style::Blur => {
                    let win_rect = inp.band;
                    let start_raw = inp.middle_glass.unwrap_or(win_rect);
                    let inset = (inp.radius_px * 0.5).round() as i32;
                    let start_rect = match inp.edge {
                        DockEdge::Bottom => {
                            let l = (start_raw.left + inset).min((start_raw.left + start_raw.right) / 2);
                            let r = (start_raw.right - inset).max(l + 1);
                            Rect::new(
                                l.clamp(win_rect.left, win_rect.right),
                                start_raw.top.clamp(win_rect.top, win_rect.bottom),
                                r.clamp(win_rect.left, win_rect.right),
                                start_raw.bottom.clamp(win_rect.top, win_rect.bottom),
                            )
                        }
                        DockEdge::Right => {
                            let t = (start_raw.top + inset).min((start_raw.top + start_raw.bottom) / 2);
                            let b = (start_raw.bottom - inset).max(t + 1);
                            Rect::new(
                                start_raw.left.clamp(win_rect.left, win_rect.right),
                                t.clamp(win_rect.top, win_rect.bottom),
                                start_raw.right.clamp(win_rect.left, win_rect.right),
                                b.clamp(win_rect.top, win_rect.bottom),
                            )
                        }
                    };
                    let (bar_ltrb, _) = morph_rect(start_rect, win_rect, 0.0, 0.0, m.progress);
                    let live_rect = Rect::new(
                        bar_ltrb[0].round() as i32,
                        bar_ltrb[1].round() as i32,
                        bar_ltrb[2].round() as i32,
                        bar_ltrb[3].round() as i32,
                    );
                    let alpha = (m.progress / 0.18).clamp(0.0, 1.0);
                    specs.push(Spec {
                        mon: m.mon.0,
                        rect: live_rect,
                        edge: inp.edge,
                        style: m.style,
                        dark: inp.dark,
                        use_glass: false,
                        shape: [0.0, 0.0, live_rect.width().max(0) as f32, live_rect.height().max(0) as f32],
                        radius_px: 0.0,
                        rim_edges: [0.0; 4],
                        alpha,
                        behind_hwnd: inp.behind_hwnd,
                    });
                }
                Style::Solid => {
                    let win_rect = inp.band;
                    let start_raw = inp.middle_glass.unwrap_or(win_rect);
                    let start_rect = Rect::new(
                        start_raw.left.clamp(win_rect.left, win_rect.right),
                        start_raw.top.clamp(win_rect.top, win_rect.bottom),
                        start_raw.right.clamp(win_rect.left, win_rect.right),
                        start_raw.bottom.clamp(win_rect.top, win_rect.bottom),
                    );
                    let (bar_ltrb, radius_px) = morph_rect(start_rect, win_rect, inp.radius_px, 0.0, m.progress);
                    let shape = to_local_shape(bar_ltrb, win_rect);
                    specs.push(Spec {
                        mon: m.mon.0,
                        rect: win_rect,
                        edge: inp.edge,
                        style: m.style,
                        dark: inp.dark,
                        use_glass: false,
                        shape,
                        radius_px,
                        rim_edges: [0.0; 4],
                        alpha: 1.0,
                        behind_hwnd: inp.behind_hwnd,
                    });
                }
            }

            effects.push((m.mon, l_fx, m_fx, r_fx));
            handovers.push((m.mon, handover.0, handover.1, handover.2));
        }

        (specs, handovers, effects, need_anim)
    };

    host::sync_island_effects(&effects, cx);
    host::sync_merged_islands(&handovers, cx);

    host::on_message_loop(cx, move || {
        if ON.load(Ordering::Relaxed) {
            band_backdrop::sync(&specs);
        }
    });

    sync_animator(need_anim, cx);
}

fn sync_animator(wanted: bool, cx: &mut App) {
    let Some(h) = me(cx) else { return };
    if !wanted {
        VSYNC_ON.store(false, Ordering::Release);
        h.anim_task = None;
        h.anim_alive = false;
        return;
    }
    if h.anim_alive {
        return;
    }
    h.anim_alive = true;
    VSYNC_ON.store(true, Ordering::Release);
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
    let _ = std::thread::Builder::new().name("dock-vsync".into()).spawn(move || {
        while VSYNC_ON.load(Ordering::Acquire) {
            band_backdrop::wait_vsync();
            if !VSYNC_ON.load(Ordering::Acquire) || tx.unbounded_send(()).is_err() {
                break;
            }
        }
    });
    let task = cx.spawn(async move |cx| {
        while rx.next().await.is_some() {
            // Coalesce any extra VSync ticks queued while the UI thread was busy
            while rx.try_recv().is_ok() {}
            let keep = cx.update(|cx| {
                if !cx.has_global::<BackdropHost>() {
                    return false;
                }
                refresh(cx);
                cx.try_global::<BackdropHost>().is_some_and(|h| h.anim_alive)
            });
            if !keep {
                break;
            }
        }
    });
    if let Some(h) = me(cx) {
        h.anim_task = Some(task);
    }
}

pub(super) fn stop(cx: &mut App) {
    ON.store(false, Ordering::Relaxed);
    VSYNC_ON.store(false, Ordering::Release);
    host::sync_island_effects(&[], cx);
    host::sync_merged_islands(&[], cx);
    if cx.has_global::<BackdropHost>() {
        drop(cx.remove_global::<BackdropHost>());
    }
    band_backdrop::clear();
}
