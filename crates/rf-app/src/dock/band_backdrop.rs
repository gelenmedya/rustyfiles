//! Full-edge backdrop behind the Dock's floating islands when space is reserved and a maximised window is on that monitor (or always
//! one bar when `dock_backdrop_always` is enabled).
//!
//! * `MergeBar`: liquid HyperGlass bar that stretches smoothly from the middle island's rounded, bordered glass over 520 ms,
//!   dissolving the left and right islands' facing inner borders and wiping their individual glasses pixel-by-pixel as its curved
//!   ends glide off the screen edges while filling the entire reserved band from pixel 0 to the last pixel with zero gaps or borders.
//! * `Blur`: borderless GPU frosted blur (`rf_win::glass`) expanding smoothly behind the floating islands on a fixed full-band window
//!   with smooth opacity fade (zero per-frame window resizes or DWM Acrylic stalls).
//! * `Solid`: seamless opaque theme-matched bar expanding smoothly behind the floating islands with hardware alpha fade.
//!
//! Another look chosen while the bar stands fades in over the present one (`Change`): the bar never goes.
//!
//! Animations are paced by hardware DWM VSync (`DwmFlush`) while a transition is in flight (0% idle CPU when settled), nothing runs
//! while the setting is `Off`, and right-clicking anywhere on an active backdrop opens the Dock's own menu (`island_menu`).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures::StreamExt;
use gpui::*;
use rf_win::dock::band_backdrop::{
    self, Spec, Style, blur_under_weights, landing, merge_bar_frame, pill_wipe_effects, to_local_shape, unified_frame,
};
use rf_win::dock::layout::{DockEdge, Rect};
use rf_win::glass::{GlassEffects, Sweep};

use super::host::{self, MonId};

const MERGE_MS: u64 = 800;
const ARM_TIMEOUT_MS: u64 = 220;
const DISARM_TIMEOUT_MS: u64 = 120;
const DISARM_SOLID_TICKS: u8 = 3;
const WATCH_EVERY: Duration = Duration::from_secs(2);

/// False from [`stop`] on: an update still waiting in the message loop must not recreate the windows.
static ON: AtomicBool = AtomicBool::new(false);
/// Counts queued refreshes and stops so a delayed closure cannot recreate backdrop windows after a newer update (for example,
/// returning to full screen) was already queued.
static SYNC_GEN: AtomicU64 = AtomicU64::new(0);

fn should_apply(on: bool, sync_gen: u64, current: u64) -> bool {
    on && sync_gen == current
}
/// True while at least one monitor has an active animation; drives the hardware VSync pacer thread (0% idle CPU when false).
static VSYNC_ON: AtomicBool = AtomicBool::new(false);

/// Snapshot of one monitor's dock state read from `host.rs`.
#[derive(Clone, Copy, Debug)]
pub(super) struct MonInput {
    pub mon: MonId,
    pub wanted: bool,
    /// A full-screen app is currently in front on this monitor (islands hide immediately, so the backdrop hides in lockstep).
    pub fullscreen: bool,
    /// Auto hide has tucked this dock away: the bar is hidden, and stands again whole when the dock comes up. (A bar that always stands
    /// slides with its islands, `host::slide_tuck`: for it this is set when the slide is over.)
    pub tucked: bool,
    /// The dock is under way, going or coming.
    pub sliding: bool,
    /// Full monitor rectangle (device px) used for a one-shot full-screen check when starting a retract.
    pub monitor_rect: Rect,
    pub read_pending: bool,
    pub style: Style,
    pub dark: bool,
    pub use_glass: bool,
    pub edge: DockEdge,
    pub band: Rect,
    /// How far (device px) the full middle glass stands out of `band`.
    pub reach: i32,
    /// The middle island does not grow to its whole height as the bar goes (`thin::island_stays_low`).
    pub low_island: bool,
    pub left_glass: Option<Rect>,
    pub middle_glass: Option<Rect>,
    pub right_glass: Option<Rect>,
    pub left_win: Option<Rect>,
    pub middle_win: Option<Rect>,
    pub right_win: Option<Rect>,
    pub radius_px: f32,
    /// The app theme's `(fill_rgb, border_rgb)` for a solid bar while the One bar follows the app's theme (None: the system's tones).
    pub solid_theme: Option<(u32, u32)>,
    pub behind_hwnd: isize,
    pub middle_hwnd: isize,
    /// The style "Tek ada": the three islands are drawn as one Dock. The glass is one pill over `pill`, the islands hand their own
    /// glass over, and nothing else about them changes.
    pub unified: bool,
    /// The bounding rectangle of the three islands' glasses (screen device px): where the unified Dock's glass ends up. `None`
    /// while the islands are not placed.
    pub pill: Option<Rect>,
    /// "No islands on the one bar": the blurred and the solid bar take the islands' ground over, as merged glass does.
    pub no_islands: bool,
}

#[derive(Clone, Copy, Debug)]
struct DisarmState {
    since: Instant,
    mid_seq: u64,
    post_ticks: u8,
    use_glass: bool,
}

struct MonAnim {
    mon: MonId,
    style: Style,
    /// Queued style when the user changes backdrop modes: the current backdrop retracts to 0.0 first before swapping (issue 1065).
    pending_style: Option<Style>,
    progress: f32,
    from: f32,
    target: f32,
    started: Instant,
    dur_ms: u64,
    /// Waiting briefly for a newly-attached GPU glass backdrop window (`MergeBar` or `Blur`) to present its first frame before sweeping.
    arming_since: Option<Instant>,
    /// Symmetric retract-end handoff for `MergeBar`: keeps the backdrop alive behind `middle_hwnd` after unclipping/unmerging it until
    /// the middle island presents its restored frame, preventing a split-second Dock disappearance (issue 1065).
    disarming: Option<DisarmState>,
    /// The bar was put away at once for a fullscreen program or by auto hide. When the dock is back and the bar is wanted it stands
    /// whole again at once instead of merging back while the islands already show (issue 2916).
    fullscreen_hidden: bool,
    last: MonInput,
    /// Which bar of this monitor is the present one (`Spec::turn`).
    turn: u32,
    /// The look the bar had, while the present one takes its place.
    change: Option<Change>,
    /// Since when the islands' shapes are coming or going on the bar.
    shapes: Option<Instant>,
}

/// One look of the whole bar taking another's place. The new bar fades in over the old one, and the old one goes when it is covered:
/// there is a bar under the icons all the time.
#[derive(Clone, Copy, Debug)]
struct Change {
    from: MonInput,
    since: Instant,
    /// When the new bar began to show (`None`: the new glass has not shown its first picture yet, or the islands are still going).
    runs: Option<Instant>,
}

const CHANGE_MS: f32 = 800.0;
/// The islands on a solid bar are glass over it. While glass and a solid bar are both there the islands cannot see the solid one
/// (`band_backdrop::keep_the_later_on_top`), so they go before that and come back after it, each in this time.
const ISLANDS_MS: f32 = 120.0;
/// Until the engine has drawn the islands' last step.
const ISLANDS_REST_MS: f32 = 40.0;
/// Until the engine has the solid bar in its picture again and has drawn from it: glass that is not in front gets 20 pictures a second.
const PICTURE_MS: f32 = 120.0;

fn ms_since(at: Instant, now: Instant) -> f32 {
    now.saturating_duration_since(at).as_secs_f32() * 1000.0
}

impl Change {
    /// The islands' glass is still going from the solid bar. Until it is gone the new bar is not made: it takes the solid one out of the
    /// picture the islands show, and they would light up in the colours of the desktop.
    fn islands_going(&self, now: Instant) -> bool {
        self.from.style == Style::Solid && !self.from.no_islands && ms_since(self.since, now) < ISLANDS_MS + ISLANDS_REST_MS
    }

    /// 0 to 1: how much of the time is over.
    fn way(&self, now: Instant) -> f32 {
        self.runs.map_or(0.0, |r| (ms_since(r, now) / CHANGE_MS).clamp(0.0, 1.0))
    }

    /// 0 to 1: how much of the new bar is there.
    fn cover(&self, now: Instant) -> f32 {
        smooth_alpha(self.way(now), 1.0)
    }

    fn over(&self, to: &MonInput, now: Instant) -> bool {
        self.runs.is_some_and(|r| ms_since(r, now) >= CHANGE_MS + if to.style == Style::Solid && !to.no_islands { PICTURE_MS + ISLANDS_MS } else { 0.0 })
    }
}

/// Keeps a change of the look going, or begins one: `true` while there are two looks, and then nothing else happens to the bar. Only a
/// whole bar at rest is changed so; one that is still coming or going takes the other look as before, and so does every bar while
/// `may_begin` is not set (no animations, or no second bar may be made now). A change that is on its way goes on to its end.
fn change_the_look(entry: &mut MonAnim, inp: MonInput, may_begin: bool, new_glass_ready: impl FnOnce() -> bool, now: Instant) -> bool {
    if let Some(c) = &mut entry.change {
        // (a third look waits: it begins when this one is there)
        let inp = MonInput { style: entry.style, use_glass: entry.last.use_glass, dark: entry.last.dark, solid_theme: entry.last.solid_theme, ..inp };
        if !inp.wanted || inp.sliding || c.over(&inp, now) {
            entry.change = None;
            return false;
        }
        if c.runs.is_none() && !c.islands_going(now) {
            let plain = inp.style == Style::Solid || !inp.use_glass;
            if plain || new_glass_ready() || ms_since(c.since, now) >= ARM_TIMEOUT_MS as f32 + ISLANDS_MS + ISLANDS_REST_MS {
                c.runs = Some(now);
            }
        }
        entry.last = inp;
        return true;
    }
    let whole = entry.progress >= 0.999 && entry.target >= 0.999 && entry.arming_since.is_none() && entry.disarming.is_none();
    if !(whole && may_begin && inp.wanted && !inp.sliding && !inp.read_pending && entry.pending_style.is_none() && inp.style != entry.style) {
        return false;
    }
    entry.change = Some(Change { from: entry.last, since: now, runs: None });
    entry.turn = entry.turn.wrapping_add(1);
    entry.style = inp.style;
    entry.last = inp;
    true
}

/// What the three islands show over a whole bar of this look: their glass, whether an island without glass leaves its fill out, and the
/// tone it is held at.
fn islands_over(inp: &MonInput) -> (GlassEffects, bool, Option<bool>) {
    if inp.no_islands {
        return (AWAY, true, Some(inp.dark));
    }
    match inp.style {
        Style::MergeBar if inp.use_glass => (AWAY, false, None),
        Style::MergeBar => (GlassEffects::default(), true, None),
        Style::Blur if inp.use_glass => {
            (GlassEffects { blur_under: 1.0, blur_under_dark: if inp.dark { 1.0 } else { 0.0 }, ..Default::default() }, false, Some(inp.dark))
        }
        _ => (GlassEffects::default(), false, None),
    }
}

/// Nothing of the island's own glass.
const AWAY: GlassEffects =
    GlassEffects { rim_edges: [1.0; 4], clip_rect: Some([0.0; 4]), opacity: 1.0, acrylic: 0.0, blur_under: 0.0, blur_under_dark: 0.0, sweep: None };

/// How long the islands' shapes take to come or go when "No islands on the one bar" is switched under a bar that stands.
const SHAPES_MS: f32 = 800.0;

/// Begins or ends that, and says since when it runs. Switched back in the middle, the shapes turn round where they are.
fn switch_the_shapes(entry: &mut MonAnim, inp: &MonInput, animations_on: bool, now: Instant) {
    let whole = entry.progress >= 0.999 && entry.target >= 0.999 && entry.change.is_none() && entry.pending_style.is_none();
    if !whole || !inp.wanted || inp.style != entry.last.style || inp.style == Style::MergeBar {
        entry.shapes = None;
    } else if animations_on && inp.no_islands != entry.last.no_islands {
        // (the landing the other way round: the time at which the new way has done what the old one had left)
        let left = entry.shapes.map_or(0.0, |at| 1.0 - landing((ms_since(at, now) / SHAPES_MS).min(1.0)));
        let t = -(1.0 - left * (1.0 - (-10.0f32).exp2())).log2() / 10.0;
        let gone = Duration::from_secs_f32(t.clamp(0.0, 1.0) * SHAPES_MS / 1000.0);
        entry.shapes = Some(now.checked_sub(gone).unwrap_or(now));
    } else if entry.shapes.is_some_and(|at| ms_since(at, now) >= SHAPES_MS) {
        entry.shapes = None;
    }
}

/// One island (its window `win`) on the way: its shape opens from its middle to both ends, or closes the same way.
fn shape_on_the_way(since: Instant, inp: &MonInput, win: Option<Rect>, now: Instant) -> (GlassEffects, bool, Option<bool>) {
    let (whole, _, tone) = islands_over(&MonInput { no_islands: false, ..*inp });
    let Some(win) = win else { return islands_over(inp) };
    let p = landing((ms_since(since, now) / SHAPES_MS).clamp(0.0, 1.0));
    let shown = if inp.no_islands { 1.0 - p } else { p };
    let vertical = matches!(inp.edge, DockEdge::Left | DockEdge::Right);
    let (long, soft) = if vertical { (win.height() as f32, win.width() as f32) } else { (win.width() as f32, win.height() as f32) };
    let front = (long * 0.5 + soft) * shown;
    let sweep = Sweep { from: long * 0.5, clear: front, full: front - soft, vertical };
    // (not handed over while it moves: that takes the island's glass away at once)
    (GlassEffects { sweep: Some(sweep), ..whole }, false, if inp.no_islands { Some(inp.dark) } else { tone })
}

/// One island on the way: its old glass goes as the new bar comes, its new one comes with it.
fn island_on_the_way(c: &Change, to: &MonInput, now: Instant) -> (GlassEffects, bool, Option<bool>) {
    let (old, new) = (islands_over(&c.from), islands_over(to));
    let cover = c.cover(now);
    let (_, handed, tone) = if cover > 0.5 { new } else { old };
    let on_solid = |i: &MonInput| i.style == Style::Solid;
    let fx = if c.runs.is_none() && on_solid(&c.from) {
        GlassEffects { opacity: 1.0 - (ms_since(c.since, now) / ISLANDS_MS).clamp(0.0, 1.0), ..old.0 }
    } else if on_solid(to) && c.way(now) >= 1.0 {
        GlassEffects { opacity: ((ms_since(c.runs.unwrap_or(now), now) - CHANGE_MS - PICTURE_MS) / ISLANDS_MS).clamp(0.0, 1.0), ..new.0 }
    } else {
        match (old.0 != AWAY && !on_solid(&c.from), new.0 != AWAY && !on_solid(to)) {
            (true, true) => {
                let blur_under = old.0.blur_under + (new.0.blur_under - old.0.blur_under) * cover;
                GlassEffects { blur_under, ..if cover > 0.5 { new.0 } else { old.0 } }
            }
            (true, false) => GlassEffects { opacity: 1.0 - cover, ..old.0 },
            (false, true) => GlassEffects { opacity: cover, ..new.0 },
            (false, false) => AWAY,
        }
    };
    (fx, handed, tone)
}

impl MonAnim {
    fn new(input: MonInput, now: Instant) -> Self {
        Self {
            mon: input.mon,
            style: input.style,
            pending_style: None,
            progress: 0.0,
            from: 0.0,
            target: 0.0,
            started: now,
            dur_ms: 0,
            arming_since: None,
            disarming: None,
            fullscreen_hidden: false,
            last: input,
            turn: 0,
            change: None,
            shapes: None,
        }
    }

    fn is_active(&self) -> bool {
        self.arming_since.is_some() || self.disarming.is_some() || self.progress > 0.001
    }

    fn is_animating(&self) -> bool {
        self.change.is_some() || self.shapes.is_some() || self.arming_since.is_some() || self.disarming.is_some() || self.pending_style.is_some() || (self.progress - self.target).abs() > 0.001
    }

    fn uses_glass_surface(&self) -> bool {
        matches!(self.style, Style::MergeBar | Style::Blur) && self.last.use_glass
    }
}

struct BackdropHost {
    mons: Vec<MonAnim>,
    /// True after switching to Off while a backdrop is visible: retracts smoothly to 0.0 and then tears down `BackdropHost`.
    stopping: bool,
    anim_alive: bool,
    anim_task: Option<Task<()>>,
    _right_clicks: Task<()>,
    _double_clicks: Task<()>,
    _slow: Task<()>,
}

impl Global for BackdropHost {}

fn me(cx: &mut App) -> Option<&mut BackdropHost> {
    if cx.has_global::<BackdropHost>() { Some(cx.global_mut::<BackdropHost>()) } else { None }
}

/// 0 to 1: how far the bar of this dock is out (0 too where there is none).
pub(super) fn way_of_the_bar(mon: MonId, cx: &App) -> f32 {
    cx.try_global::<BackdropHost>().and_then(|h| h.mons.iter().find(|m| m.mon == mon)).map_or(0.0, |m| m.progress)
}

/// The bar of this dock is coming or going, or is about to: the settings and the windows ask for another bar than the one that is there.
pub(super) fn on_its_way(mon: MonId, cx: &App) -> bool {
    if !crate::settings::animations() {
        return false;
    }
    let bar = cx.try_global::<BackdropHost>().and_then(|h| h.mons.iter().find(|m| m.mon == mon));
    let there = bar.is_some_and(MonAnim::is_active);
    match host::backdrop_inputs(cx).and_then(|all| all.into_iter().find(|i| i.mon == mon)) {
        Some(i) if i.unified || i.fullscreen || i.tucked => false,
        Some(i) if i.wanted => !bar.is_some_and(|m| m.progress >= 0.999),
        _ => there && !bar.is_some_and(|m| m.last.unified),
    }
}

fn backdrop_duration(_style: Style, animations_on: bool) -> u64 {
    if animations_on { MERGE_MS } else { 0 }
}

fn smooth_alpha(progress: f32, fade_end: f32) -> f32 {
    let t = (progress / fade_end.max(0.001)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The islands' glass under a blurred or a solid bar that takes their ground over ("No islands on the one bar"): the side islands are
/// wiped away by the bar's edge as it passes, as under merged glass. The middle one, which the bar starts from while it still fades
/// in, fades out by as much, so its icons never stand on nothing.
fn islands_give_way(bar_ltrb: [f32; 4], alpha: f32, inp: &MonInput) -> (GlassEffects, GlassEffects, GlassEffects) {
    let (l, _, r) = pill_wipe_effects(alpha > 0.0, bar_ltrb, inp.radius_px, inp.left_glass.zip(inp.left_win), inp.middle_win, inp.right_glass.zip(inp.right_win), inp.edge);
    let m = if alpha >= 0.999 {
        GlassEffects { clip_rect: Some([0.0; 4]), ..Default::default() }
    } else {
        GlassEffects { opacity: 1.0 - alpha.clamp(0.0, 1.0), ..Default::default() }
    };
    (l, m, r)
}

/// Nothing of this island's glass is left: an island that paints its own fill (no glass) leaves that out too.
fn is_away(fx: &GlassEffects) -> bool {
    fx.clip_rect == Some([0.0; 4])
}

/// Per-island adaptive tone lock while GPU `Style::Blur` covers that island (issue 1065).
fn blur_island_tone_lock(use_glass: bool, weight: f32, dark: bool) -> Option<bool> {
    (use_glass && weight > 0.15).then_some(dark)
}

/// When switching backdrop styles while the current backdrop is visible, queue the incoming style and retract the current one first
/// so the outgoing backdrop plays its normal retract animation before the incoming one expands (issue 1065).
fn resolve_style_change(current: Style, incoming: Style, active: bool, animations_on: bool) -> (Style, Option<Style>) {
    if incoming == current {
        (current, None)
    } else if active && animations_on {
        (current, Some(incoming))
    } else {
        (incoming, None)
    }
}

/// Where the blurred and the solid bar are on their way, in the motion of the merged glass: out of the middle island's whole glass and
/// back into it, never lower than the icons. Kept to the bar's own strip, it lay low behind an island that had grown already.
/// The bar, its corner radius and the room its window needs past the strip ([`Spec::reach`]).
fn bar_on_the_way(inp: &MonInput, progress: f32) -> ([f32; 4], f32, i32) {
    let (mut bar_ltrb, radius_px, _) = merge_bar_frame(inp.middle_glass.unwrap_or(inp.band), inp.band, inp.radius_px, inp.edge, progress);
    if inp.low_island {
        return (bar_ltrb, radius_px, inp.reach);
    }
    // (its height from its own way: the island's in `middle_glass` is a frame old, and behind a growing island the bar was low by that much)
    let out = inp.reach as f32 * (1.0 - progress.clamp(0.0, 1.0));
    match inp.edge {
        DockEdge::Bottom => bar_ltrb[1] = inp.band.top as f32 - out,
        DockEdge::Top => bar_ltrb[3] = inp.band.bottom as f32 + out,
        DockEdge::Right => bar_ltrb[0] = inp.band.left as f32 - out,
        DockEdge::Left => bar_ltrb[2] = inp.band.right as f32 + out,
    }
    (bar_ltrb, radius_px, inp.reach)
}

/// Full-screen windows hide the Dock islands immediately (0 ms), so the backdrop hides in lockstep instead of
/// retracting over a game or full-screen video. Probes `probe_fullscreen` at most once when starting a retract,
/// catching the brief gap before the periodic full-screen poll updates `dock.fullscreen`.
fn should_hide_immediately(
    fullscreen: bool,
    want: f32,
    active: bool,
    target: f32,
    arming: bool,
    probe_fullscreen: impl FnOnce() -> bool,
) -> bool {
    if fullscreen {
        return true;
    }
    want <= 0.5 && active && (target > 0.5 || arming) && probe_fullscreen()
}

fn hide_immediately(entry: &mut MonAnim, inp: MonInput) {
    let next_style = entry.pending_style.take().unwrap_or(inp.style);
    entry.change = None;
    entry.shapes = None;
    entry.style = next_style;
    entry.progress = 0.0;
    entry.from = 0.0;
    entry.target = 0.0;
    entry.dur_ms = 0;
    entry.arming_since = None;
    entry.disarming = None;
    entry.fullscreen_hidden = inp.fullscreen || inp.tucked;
    entry.last = MonInput { style: next_style, ..inp };
}

/// The first look after a fullscreen program leaves. A wanted bar stands whole at once so the dock comes back in the
/// shape it went away in. A bar that is not wanted forgets the fullscreen stay so its next merge is a real merge. While
/// the maximised read is still out the stay is remembered until that read says whether the bar is wanted.
fn stand_whole_after_fullscreen(entry: &mut MonAnim, want: f32, read_pending: bool) {
    if !entry.fullscreen_hidden {
        return;
    }
    if want > 0.5 {
        entry.fullscreen_hidden = false;
        entry.progress = 1.0;
        entry.from = 1.0;
        entry.target = 1.0;
        entry.dur_ms = 0;
        entry.arming_since = None;
        entry.disarming = None;
    } else if !read_pending {
        entry.fullscreen_hidden = false;
    }
}

/// The bar's way at `now`: off at once and a long soft landing ([`landing`]).
fn step(progress: &mut f32, from: f32, target: f32, started: Instant, dur_ms: u64, now: Instant) {
    if (*progress - target).abs() <= 0.001 {
        *progress = target;
        return;
    }
    if dur_ms == 0 {
        *progress = target;
        return;
    }
    let frac = (now.saturating_duration_since(started).as_secs_f32() * 1000.0 / dur_ms as f32).clamp(0.0, 1.0);
    *progress = from + (target - from) * landing(frac);
    if frac >= 1.0 {
        *progress = target;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LifecycleAction {
    Start,
    Refresh,
    Stop,
    Nothing,
}

/// Nothing runs while the setting is Off (issue 1065): start the watch/right-click tasks only when enabled and tear them down when
/// switched back off.
fn lifecycle_action(want_on: bool, running: bool) -> LifecycleAction {
    match (want_on, running) {
        (true, false) => LifecycleAction::Start,
        (true, true) => LifecycleAction::Refresh,
        (false, true) => LifecycleAction::Stop,
        (false, false) => LifecycleAction::Nothing,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopAction {
    RunActive,
    AnimateOut,
    StopNow,
}

/// Reconciles live inputs (`Some` = backdrop setting on, `None` = Off) against current retract/active state so no early `refresh`
/// call (e.g., from `apply_reloaded`, `request_layout`, or `thin`) can ever wipe `h.mons` before the Off retract animation plays
/// (issue 1065).
fn reconcile_stop_state(has_inputs: bool, stopping: bool, any_active: bool, animations_on: bool) -> StopAction {
    if has_inputs {
        StopAction::RunActive
    } else if stopping || (any_active && animations_on) {
        StopAction::AnimateOut
    } else {
        StopAction::StopNow
    }
}

pub(super) fn start(cx: &mut App) {
    on_settings(cx);
}

/// Starts, refreshes, or tears down the backdrop tasks when `dock_maximized_backdrop`, `dock_unified` or related dock settings change (issue 1065).
pub(super) fn on_settings(cx: &mut App) {
    let remote_plain = super::host::is_remote_plain(cx);
    let want_on = cx
        .try_global::<crate::settings::Settings>()
        .is_some_and(|s| {
            !s.desktop_only
                && ((!s.dock_unified && s.dock_maximized_backdrop.is_on())
                    || (s.dock_unified && !s.dock_opaque && !s.dock_performance && !remote_plain && crate::settings::glass_available()))
        });
    match lifecycle_action(want_on, cx.has_global::<BackdropHost>()) {
        LifecycleAction::Start => start_running(cx),
        LifecycleAction::Refresh => {
            if let Some(h) = me(cx) {
                h.stopping = false;
            }
            refresh(cx);
        }
        LifecycleAction::Stop => {
            let animate_out = crate::settings::animations()
                && cx.try_global::<BackdropHost>().is_some_and(|h| h.mons.iter().any(|m| m.is_active() && !m.last.unified));
            if animate_out {
                if let Some(h) = me(cx) {
                    h.stopping = true;
                }
                refresh(cx);
            } else {
                stop_live(cx);
            }
        }
        LifecycleAction::Nothing => {}
    }
}

fn start_running(cx: &mut App) {
    let (rc_tx, mut rc_rx) = futures::channel::mpsc::unbounded::<(u32, i32, i32)>();
    band_backdrop::on_right_click(move |mon, x, y| {
        let _ = rc_tx.unbounded_send((mon, x, y));
    });
    let right_clicks = cx.spawn(async move |cx| {
        while let Some((mon, x, y)) = rc_rx.next().await {
            cx.update(|cx| host::open_backdrop_menu(MonId(mon), x, y, cx));
        }
    });
    let (dc_tx, mut dc_rx) = futures::channel::mpsc::unbounded::<u32>();
    band_backdrop::on_double_click(move |mon| {
        let _ = dc_tx.unbounded_send(mon);
    });
    let double_clicks = cx.spawn(async move |cx| {
        while let Some(_mon) = dc_rx.next().await {
            cx.update(|_| crate::shell::keylayer::toggle_show_desktop());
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
        stopping: false,
        anim_alive: false,
        anim_task: None,
        _right_clicks: right_clicks,
        _double_clicks: double_clicks,
        _slow: slow,
    });
    refresh(cx);
}

fn stop_live(cx: &mut App) {
    ON.store(false, Ordering::Relaxed);
    SYNC_GEN.fetch_add(1, Ordering::Relaxed);
    VSYNC_ON.store(false, Ordering::Release);
    band_backdrop::clear_right_click();
    band_backdrop::clear_double_click();
    host::sync_island_effects(&[], cx);
    host::sync_merged_islands(&[], cx);
    if cx.has_global::<BackdropHost>() {
        drop(cx.remove_global::<BackdropHost>());
    }
    super::thin::bar_moved(cx);
    // the bar's snow goes with it: with the host gone `refresh` returns early and would never close the strip
    super::snow_strip::stop(cx);
    host::on_message_loop(cx, || {
        if !ON.load(Ordering::Relaxed) {
            band_backdrop::clear();
        }
    });
}

/// Synchronises backdrop windows, per-island progressive clip effects, and solid-mode hand-offs with the docks' current state.
pub(super) fn refresh(cx: &mut App) {
    if !cx.has_global::<BackdropHost>() {
        return;
    }
    // (the islands go opaque while the switch is on and a window is maximized: the bar's own glass would still look translucent)
    super::host::sync_plain(cx);
    let inputs = host::backdrop_inputs(cx);
    let animations_on = crate::settings::animations();
    let now = Instant::now();
    // (a bar whose setting is off has no inputs, and the island it goes back into still grows)
    let middles: Vec<(MonId, Rect)> = if inputs.is_some() {
        Vec::new()
    } else {
        let ids: Vec<MonId> = cx.try_global::<BackdropHost>().map(|h| h.mons.iter().map(|m| m.mon).collect()).unwrap_or_default();
        ids.into_iter().filter_map(|id| Some((id, host::middle_glass_now(id, cx)?))).collect()
    };

    let step = 'step: {
        let Some(h) = me(cx) else { return };
        let mut tone_refresh = false;
        let action = reconcile_stop_state(inputs.is_some(), h.stopping, h.mons.iter().any(MonAnim::is_active), animations_on);

        match action {
            StopAction::StopNow => break 'step None,
            StopAction::AnimateOut => {
                h.stopping = true;
                for entry in &mut h.mons {
                    entry.pending_style = None;
                    if let Some((_, glass)) = middles.iter().find(|(id, _)| *id == entry.mon) {
                        entry.last.middle_glass = Some(*glass);
                    }
                    advance_mon(entry, None, 0.0, animations_on, now, &mut tone_refresh);
                }
            }
            StopAction::RunActive => {
                h.stopping = false;
                let inputs = inputs.unwrap();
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

                    if inp.unified {
                        if inp.fullscreen || !inp.wanted {
                            hide_immediately(entry, inp);
                            continue;
                        }
                        entry.style = inp.style;
                        entry.pending_style = None;
                        entry.progress = 1.0;
                        entry.from = 1.0;
                        entry.target = 1.0;
                        entry.dur_ms = 0;
                        entry.arming_since = None;
                        entry.disarming = None;
                        entry.fullscreen_hidden = false;
                        entry.last = inp;
                        continue;
                    }
                    if inp.fullscreen || inp.tucked {
                        hide_immediately(entry, inp);
                        continue;
                    }

                    switch_the_shapes(entry, &inp, animations_on, now);
                    let (mon, turn) = (entry.mon.0, entry.turn);
                    // (a full-screen program on another monitor: a new bar is not put in its place behind the islands until that has gone, so
                    // the one bar changes as before; issue 6391)
                    let may_begin = animations_on && !rf_win::dock::island::topmost_suppressed();
                    if change_the_look(entry, inp, may_begin, || band_backdrop::glass_ready(mon, turn), now) {
                        continue;
                    }
                    let (next_style, pending) = resolve_style_change(entry.style, inp.style, entry.is_active(), animations_on);
                    if next_style != entry.style {
                        entry.style = next_style;
                        entry.arming_since = None;
                        entry.disarming = None;
                        entry.progress = 0.0;
                        entry.from = 0.0;
                        entry.target = 0.0;
                    }
                    entry.pending_style = pending;

                    if entry.pending_style.is_some() {
                        // Keep the outgoing style, surface kind, and adaptive tone while retracting, refreshing only live geometry/hwnds.
                        let keep_style = entry.style;
                        let keep_glass = entry.last.use_glass;
                        let keep_dark = entry.last.dark;
                        entry.last = MonInput { style: keep_style, use_glass: keep_glass, dark: keep_dark, ..inp };
                    } else if inp.wanted || entry.is_active() {
                        entry.last = inp;
                    }

                    let want: f32 = if entry.pending_style.is_some() {
                        0.0
                    } else if inp.read_pending && entry.is_active() {
                        entry.target
                    } else if inp.wanted {
                        1.0
                    } else {
                        0.0
                    };
                    if should_hide_immediately(
                        inp.fullscreen,
                        want,
                        entry.is_active(),
                        entry.target,
                        entry.arming_since.is_some(),
                        || rf_win::dock::fullscreen::on_monitor(inp.monitor_rect),
                    ) {
                        hide_immediately(entry, inp);
                        // the probe found the fullscreen program before the poll did
                        entry.fullscreen_hidden = true;
                        continue;
                    }
                    stand_whole_after_fullscreen(entry, want, inp.read_pending);
                    log::debug!("dock: backdrop of dock {}: wanted {} want {want} progress {:.2} behind {:#x}", inp.mon.0, inp.wanted, entry.progress, inp.behind_hwnd);
                    advance_mon(entry, Some(inp), want, animations_on, now, &mut tone_refresh);
                }
            }
        }

        let mut specs = Vec::new();
        let mut handovers: Vec<(MonId, bool, bool, bool)> = Vec::new();
        let mut effects: Vec<(MonId, GlassEffects, GlassEffects, GlassEffects, [Option<bool>; 3])> = Vec::new();
        let mut need_anim = false;
        // the New Year's snow along each bar that is fully out (snow_strip.rs)
        let mut snow: Vec<super::snow_strip::Want> = Vec::new();

        for m in &h.mons {
            need_anim |= m.is_animating();
            let inp = m.last;
            // (the one Dock needs its islands' rectangle: without one there is nowhere to put the pill, so nothing is drawn)
            let visible = m.is_active() && inp.behind_hwnd != 0 && (!inp.unified || inp.pill.is_some());
            if visible && m.progress >= 0.999 && !m.is_animating() && !inp.unified && !inp.sliding {
                snow.push(super::snow_strip::Want { mon: m.mon, band: inp.band, dark: inp.dark, behind: inp.behind_hwnd });
            }
            if !visible {
                effects.push((m.mon, GlassEffects::default(), GlassEffects::default(), GlassEffects::default(), [None; 3]));
                handovers.push((m.mon, false, false, false));
                continue;
            }

            let mut l_fx = GlassEffects::default();
            let mut m_fx = GlassEffects::default();
            let mut r_fx = GlassEffects::default();
            let mut handover = (false, false, false);
            let mut tone_locks = [None; 3];
            // (the bar as it is drawn now and how opaque it is, where the islands give it their ground)
            let mut ground: Option<([f32; 4], f32)> = None;

            match m.style {
                Style::MergeBar => {
                    // "Tek ada": the same hand-off and wipe as the one bar, but the glass ends as one pill over the three islands
                    // instead of a bar across the whole edge. Its window is the pill itself, so no strip of the screen is taken.
                    let win_rect = if inp.unified { inp.pill.unwrap_or(inp.band) } else { inp.band };
                    let start_raw = inp.middle_glass.unwrap_or(win_rect);
                    let start_rect = Rect::new(
                        start_raw.left.clamp(win_rect.left, win_rect.right),
                        start_raw.top.clamp(win_rect.top, win_rect.bottom),
                        start_raw.right.clamp(win_rect.left, win_rect.right),
                        start_raw.bottom.clamp(win_rect.top, win_rect.bottom),
                    );
                    let (bar_ltrb, radius_px, rim_edges) = if inp.unified {
                        unified_frame(start_rect, win_rect, inp.radius_px, m.progress)
                    } else {
                        // (the island's whole glass: its window has room for it, `Spec::reach`)
                        merge_bar_frame(start_raw, win_rect, inp.radius_px, inp.edge, m.progress)
                    };
                    let shape = to_local_shape(bar_ltrb, win_rect);
                    let active_wipe = m.arming_since.is_none() && m.disarming.is_none() && m.progress > 0.001;

                    if inp.unified {
                        if inp.use_glass {
                            l_fx.clip_rect = inp.left_win.map(|_| [0.0; 4]);
                            m_fx.clip_rect = inp.middle_win.map(|_| [0.0; 4]);
                            r_fx.clip_rect = inp.right_win.map(|_| [0.0; 4]);
                        } else {
                            handover = (true, true, true);
                        }
                    } else {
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
                    }

                    specs.push(Spec {
                        mon: m.mon.0,
                        turn: 0,
                        rect: win_rect,
                        reach: inp.reach,
                        edge: inp.edge,
                        style: m.style,
                        dark: inp.dark,
                        use_glass: inp.use_glass,
                        shape,
                        radius_px,
                        rim_edges,
                        // (the Dock's opacity slider is the islands' own; the one Dock's glass is an island's glass too)
                        alpha: if inp.unified { super::look::opacity().map_or(1.0, |v| f32::from(v.min(100)) / 100.0) } else { 1.0 },
                        solid_theme: inp.solid_theme,
                        behind_hwnd: inp.behind_hwnd,
                    });
                }
                Style::Blur => {
                    let win_rect = inp.band;
                    let (bar_ltrb, radius_px, reach) = bar_on_the_way(&inp, m.progress);
                    let shape = to_local_shape(bar_ltrb, win_rect);
                    let alpha = smooth_alpha(m.progress, 0.28);
                    ground = Some((bar_ltrb, alpha));
                    if inp.use_glass {
                        let (lw, mw, rw) = blur_under_weights(bar_ltrb, alpha, inp.left_glass, inp.right_glass, inp.edge);
                        let dark_f = if inp.dark { 1.0 } else { 0.0 };
                        if lw > 0.0 {
                            l_fx.blur_under = lw;
                            l_fx.blur_under_dark = dark_f;
                        }
                        if mw > 0.0 {
                            m_fx.blur_under = mw;
                            m_fx.blur_under_dark = dark_f;
                        }
                        if rw > 0.0 {
                            r_fx.blur_under = rw;
                            r_fx.blur_under_dark = dark_f;
                        }
                        tone_locks = [
                            blur_island_tone_lock(true, lw, inp.dark),
                            blur_island_tone_lock(true, mw, inp.dark),
                            blur_island_tone_lock(true, rw, inp.dark),
                        ];
                    }
                    specs.push(Spec {
                        mon: m.mon.0,
                        turn: 0,
                        rect: win_rect,
                        reach,
                        edge: inp.edge,
                        style: m.style,
                        dark: inp.dark,
                        use_glass: inp.use_glass,
                        shape,
                        radius_px,
                        rim_edges: [0.0; 4],
                        alpha,
                        solid_theme: inp.solid_theme,
                        behind_hwnd: inp.behind_hwnd,
                    });
                }
                Style::Solid => {
                    let win_rect = inp.band;
                    let (bar_ltrb, radius_px, reach) = bar_on_the_way(&inp, m.progress);
                    let shape = to_local_shape(bar_ltrb, win_rect);
                    let alpha = smooth_alpha(m.progress, 0.35);
                    ground = Some((bar_ltrb, alpha));
                    specs.push(Spec {
                        mon: m.mon.0,
                        turn: 0,
                        rect: win_rect,
                        reach,
                        edge: inp.edge,
                        style: m.style,
                        dark: inp.dark,
                        use_glass: false,
                        shape,
                        radius_px,
                        rim_edges: [0.0; 4],
                        alpha,
                        solid_theme: inp.solid_theme,
                        behind_hwnd: inp.behind_hwnd,
                    });
                }
            }

            if let Some((bar, alpha)) = ground.filter(|_| inp.no_islands && m.arming_since.is_none()) {
                let fx = islands_give_way(bar, alpha, &inp);
                handover = (is_away(&fx.0), is_away(&fx.1), is_away(&fx.2));
                (l_fx, m_fx, r_fx) = fx;
                // (what stood on the islands' glass stands on the bar now, and reads against its tone)
                tone_locks = [Some(inp.dark); 3];
            }

            if let Some(at) = m.shapes {
                let [l, mid, r] = [inp.left_win, inp.middle_win, inp.right_win].map(|w| shape_on_the_way(at, &inp, w, now));
                (l_fx, m_fx, r_fx) = (l.0, mid.0, r.0);
                handover = (l.1, mid.1, r.1);
                tone_locks = [l.2, mid.2, r.2];
            }

            let mine = |s: &&mut Spec| s.mon == m.mon.0;
            if let Some(new) = specs.last_mut().filter(mine) {
                new.turn = m.turn;
            }
            if let (Some(c), Some(new)) = (&m.change, specs.last_mut().filter(mine)) {
                let old = Spec {
                    turn: m.turn.wrapping_sub(1),
                    style: c.from.style,
                    dark: c.from.dark,
                    use_glass: c.from.use_glass,
                    solid_theme: c.from.solid_theme,
                    ..*new
                };
                if c.islands_going(now) {
                    *new = old;
                } else if c.way(now) < 1.0 {
                    new.alpha *= c.cover(now);
                    let top = specs.len() - 1;
                    specs.insert(top, old);
                }
                let (fx, handed, tone) = island_on_the_way(c, &inp, now);
                (l_fx, m_fx, r_fx) = (fx, fx, fx);
                handover = (handed, handed, handed);
                tone_locks = [tone; 3];
            }

            effects.push((m.mon, l_fx, m_fx, r_fx, tone_locks));
            handovers.push((m.mon, handover.0, handover.1, handover.2));
        }

        let finished_stopping = h.stopping && !need_anim;
        Some((specs, handovers, effects, need_anim, finished_stopping, tone_refresh, snow))
    };

    let Some((specs, handovers, effects, need_anim, finished_stopping, tone_refresh, snow)) = step else {
        stop_live(cx);
        return;
    };
    super::snow_strip::sync(snow, cx);

    if finished_stopping {
        stop_live(cx);
        if tone_refresh {
            host::poll_tones_now(cx);
        }
        return;
    }

    host::sync_island_effects(&effects, cx);
    host::sync_merged_islands(&handovers, cx);

    let sync_gen = SYNC_GEN.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    host::on_message_loop(cx, move || {
        if should_apply(ON.load(Ordering::Relaxed), sync_gen, SYNC_GEN.load(Ordering::Relaxed)) {
            band_backdrop::sync(&specs);
        }
    });

    if tone_refresh {
        host::poll_tones_now(cx);
    }

    super::thin::bar_moved(cx);
    sync_animator(need_anim, cx);
}

fn advance_mon(entry: &mut MonAnim, live_inp: Option<MonInput>, want: f32, animations_on: bool, now: Instant, tone_refresh: &mut bool) {
    if want > 0.5 && entry.disarming.is_some() {
        entry.disarming = None;
    }

    if (want - entry.target).abs() > 0.001 {
        let dur = backdrop_duration(entry.style, animations_on);
        entry.target = want;
        entry.from = entry.progress;
        entry.dur_ms = dur;
        entry.started = now;
        if want > 0.5 && entry.uses_glass_surface() && entry.progress <= 0.001 {
            entry.arming_since = Some(now);
        } else {
            entry.arming_since = None;
        }
    }

    let prev_progress = entry.progress;
    if let Some(since) = entry.arming_since {
        if entry.target <= 0.5 {
            entry.arming_since = None;
        } else {
            let ready = band_backdrop::glass_ready(entry.mon.0, entry.turn)
                || now.saturating_duration_since(since).as_millis() as u64 >= ARM_TIMEOUT_MS;
            if ready {
                entry.arming_since = None;
                entry.from = 0.0;
                entry.started = now;
                entry.dur_ms = backdrop_duration(entry.style, animations_on);
                entry.progress = if entry.dur_ms == 0 { entry.target } else { 0.01 };
            }
        }
    } else if let Some(mut d) = entry.disarming {
        let timed_out = now.saturating_duration_since(d.since).as_millis() as u64 >= DISARM_TIMEOUT_MS;
        let done = if d.use_glass {
            if rf_win::glass::present_seq(entry.last.middle_hwnd) > d.mid_seq {
                d.post_ticks = d.post_ticks.saturating_add(1);
            }
            d.post_ticks >= 2 || timed_out
        } else {
            d.post_ticks = d.post_ticks.saturating_add(1);
            d.post_ticks >= DISARM_SOLID_TICKS || timed_out
        };
        entry.disarming = if done { None } else { Some(d) };
    } else {
        step(&mut entry.progress, entry.from, entry.target, entry.started, entry.dur_ms, now);
        if prev_progress > 0.001 && entry.progress <= 0.001 && entry.target <= 0.001 {
            if entry.style == Style::MergeBar && entry.last.behind_hwnd != 0 {
                entry.disarming = Some(DisarmState {
                    since: now,
                    mid_seq: rf_win::glass::present_seq(entry.last.middle_hwnd),
                    post_ticks: 0,
                    use_glass: entry.last.use_glass,
                });
            } else if entry.style == Style::Solid {
                *tone_refresh = true;
            }
        }
    }

    // Once the outgoing style finishes retracting and disarming, swap to the queued style and expand cleanly.
    if !entry.is_active()
        && let Some(next_style) = entry.pending_style.take()
    {
        entry.style = next_style;
        if let Some(inp) = live_inp {
            entry.last = inp;
            if inp.wanted {
                let dur = backdrop_duration(next_style, animations_on);
                entry.target = 1.0;
                entry.from = 0.0;
                entry.dur_ms = dur;
                entry.started = now;
                if entry.uses_glass_surface() {
                    entry.arming_since = Some(now);
                }
            }
        }
    }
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
    super::snow_strip::stop(cx);
    let was_on = ON.swap(false, Ordering::Relaxed) || cx.has_global::<BackdropHost>();
    SYNC_GEN.fetch_add(1, Ordering::Relaxed);
    VSYNC_ON.store(false, Ordering::Release);
    if !was_on {
        return;
    }
    band_backdrop::clear_right_click();
    band_backdrop::clear_double_click();
    host::sync_island_effects(&[], cx);
    host::sync_merged_islands(&[], cx);
    if cx.has_global::<BackdropHost>() {
        drop(cx.remove_global::<BackdropHost>());
    }
    band_backdrop::clear();
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use rf_win::dock::layout::{DockEdge, Rect};

    use super::{
        band_backdrop, Change, DisarmState, GlassEffects, LifecycleAction, MonAnim, MonInput, StopAction, Style, bar_on_the_way, blur_island_tone_lock, change_the_look, hide_immediately, is_away, island_on_the_way, islands_give_way,
        lifecycle_action, reconcile_stop_state, resolve_style_change, should_hide_immediately, smooth_alpha,
        shape_on_the_way, stand_whole_after_fullscreen, switch_the_shapes,
    };
    use crate::dock::host::MonId;

    fn sample_input(style: Style, wanted: bool, fullscreen: bool) -> MonInput {
        let band = Rect::new(0, 1380, 2560, 1440);
        MonInput {
            mon: MonId::HOME,
            wanted,
            fullscreen,
            tucked: false,
            sliding: false,
            monitor_rect: Rect::new(0, 0, 2560, 1440),
            read_pending: false,
            style,
            dark: true,
            use_glass: true,
            edge: DockEdge::Bottom,
            band,
            reach: 0,
            low_island: false,
            left_glass: None,
            middle_glass: Some(Rect::new(900, 1388, 1660, 1436)),
            right_glass: None,
            left_win: None,
            middle_win: Some(Rect::new(900, 1388, 1660, 1436)),
            right_win: None,
            radius_px: 14.0,
            solid_theme: None,
            behind_hwnd: 100,
            middle_hwnd: 200,
            unified: false,
            pill: None,
            no_islands: false,
        }
    }

    /// "No islands on the one bar" switched under a whole bar: the shapes close to their middle and open from it, and turn round where
    /// they are when it is switched back on the way.
    #[test]
    fn the_shapes_open_and_close_from_their_middle() {
        let now = Instant::now();
        let at = |ms: u64| now + Duration::from_millis(ms);
        let on = sample_input(Style::Blur, true, false);
        let off = MonInput { no_islands: true, ..on };
        let mut e = MonAnim { progress: 1.0, from: 1.0, target: 1.0, ..MonAnim::new(on, now) };
        let shows = |e: &MonAnim, inp: &MonInput, t: Instant, x: f32| shape_on_the_way(e.shapes.unwrap(), inp, inp.middle_win, t).0.sweep.unwrap().at(x);

        switch_the_shapes(&mut e, &on, true, now);
        assert!(e.shapes.is_none(), "nothing was switched");
        switch_the_shapes(&mut e, &off, true, now);
        e.last = off;
        assert!(shows(&e, &off, now, 0.0) > 0.99 && shows(&e, &off, now, 380.0) > 0.99);
        assert!(shows(&e, &off, at(80), 0.0) < 0.01 && shows(&e, &off, at(80), 380.0) > 0.99, "the ends go first");
        assert!(shows(&e, &off, at(799), 380.0) < 0.05);
        assert!(!shape_on_the_way(now, &off, off.middle_win, at(436)).1, "the island keeps its glass until the end");
        // back on the way: no jump
        let before = shows(&e, &off, at(80), 200.0);
        switch_the_shapes(&mut e, &on, true, at(80));
        e.last = on;
        assert!((shows(&e, &on, at(80), 200.0) - before).abs() < 0.02);
        assert!(shows(&e, &on, at(727), 0.0) > 0.9);
        switch_the_shapes(&mut e, &on, true, at(1000));
        assert!(e.shapes.is_none());
        // no animations: at once
        switch_the_shapes(&mut e, &off, false, at(1100));
        assert!(e.shapes.is_none());
    }

    /// The blurred and the solid bar are as tall as the island on them all the way, as the merged glass is, and end as the bar's strip.
    #[test]
    fn a_blurred_or_solid_bar_is_never_lower_than_the_island_on_it() {
        // (the island is as tall as the bar leaves it room: 72 px on its own, 44 px on the whole bar)
        let top_at = |t: f32| 1392 - (28.0 * band_backdrop::room_for_the_island(t)).round() as i32;
        for style in [Style::Blur, Style::Solid] {
            // how far the bar got since the height of the island was read: coming, standing, going
            for late in [-0.2, 0.0, 0.2] {
                let mut inp = MonInput { reach: 16, ..sample_input(style, true, false) };
                let mut last = f32::MIN;
                for i in 0..=100 {
                    let t = i as f32 / 100.0;
                    let top = top_at(t);
                    inp.middle_glass = Some(Rect::new(900, top_at((t + late).clamp(0.0, 1.0)), 1660, 1436));
                    let (bar, radius, reach) = bar_on_the_way(&inp, t);
                    assert!(bar[1].round() <= top as f32 && bar[3] >= 1436.0, "{style:?} at {t}, {late} late: {bar:?} over {top}");
                    assert!(bar[1] >= (inp.band.top - reach) as f32, "{style:?} at {t}: {bar:?} is cut by its window");
                    assert!(bar[1] >= last && (i == 0 || bar[1] - last < 1.5), "{style:?} at {t}, {late} late: {last} then {}", bar[1]);
                    last = bar[1];
                    if i == 0 {
                        assert_eq!((bar, radius), ([900.0, 1364.0, 1660.0, 1436.0], 14.0));
                    }
                    if i == 100 {
                        assert_eq!((bar, radius), ([0.0, 1380.0, 2560.0, 1440.0], 0.0));
                    }
                }
            }
        }
    }

    /// An island that is low for good has a low bar come out of it: grown to the whole dock's height, the bar stood out over the icons.
    #[test]
    fn a_bar_out_of_a_low_island_stays_as_low_as_the_island() {
        let low = Rect::new(900, 1392, 1660, 1436);
        let inp = MonInput { reach: 16, low_island: true, middle_glass: Some(low), ..sample_input(Style::Solid, true, false) };
        for i in 0..=100 {
            let t = i as f32 / 100.0;
            let (bar, ..) = bar_on_the_way(&inp, t);
            assert!(bar[1] <= 1392.0 && bar[1] >= 1380.0 && bar[3] >= 1436.0, "at {t}: {bar:?}");
        }
        assert_eq!(bar_on_the_way(&inp, 0.0).0, [900.0, 1392.0, 1660.0, 1436.0]);
        assert_eq!(bar_on_the_way(&inp, 1.0).0, [0.0, 1380.0, 2560.0, 1440.0]);
    }

    /// Another look for a whole bar comes in over the present one; a bar that is not whole, or stands without animations, changes as before.
    #[test]
    fn a_whole_bar_keeps_standing_while_its_look_changes() {
        let now = Instant::now();
        let at = |ms: u64| now + Duration::from_millis(ms);
        let bar = |style| MonAnim { progress: 1.0, from: 1.0, target: 1.0, ..MonAnim::new(sample_input(style, true, false), now) };
        let (merged, blur, solid) =
            (sample_input(Style::MergeBar, true, false), sample_input(Style::Blur, true, false), MonInput { use_glass: false, ..sample_input(Style::Solid, true, false) });

        assert!(!change_the_look(&mut bar(Style::MergeBar), merged, true, || true, now), "the same look");
        assert!(!change_the_look(&mut bar(Style::MergeBar), blur, false, || true, now), "no animations");
        assert!(!change_the_look(&mut MonAnim { progress: 0.5, ..bar(Style::MergeBar) }, blur, true, || true, now), "still coming");
        assert!(!change_the_look(&mut bar(Style::MergeBar), MonInput { wanted: false, ..blur }, true, || true, now), "going");

        // glass: the new bar waits for its first picture, then there are two until it is whole
        let mut e = bar(Style::MergeBar);
        assert!(change_the_look(&mut e, blur, true, || false, now));
        assert_eq!((e.style, e.turn, e.progress), (Style::Blur, 1, 1.0));
        assert!(change_the_look(&mut e, blur, true, || false, at(50)) && e.change.unwrap().runs.is_none());
        assert!(change_the_look(&mut e, blur, true, || true, at(60)) && e.change.unwrap().runs == Some(at(60)));
        // a third look in the middle of it waits its turn
        assert!(change_the_look(&mut e, solid, true, || true, at(300)) && e.style == Style::Blur && e.last.use_glass);
        assert!(!change_the_look(&mut e, solid, true, || true, at(60 + 800)) && e.change.is_none());
        assert!(change_the_look(&mut e, solid, true, || true, at(870)) && e.style == Style::Solid && e.turn == 2);
        // a full-screen program came on another monitor: the change that runs goes to its end, the next one makes no second bar
        let mut e = bar(Style::MergeBar);
        assert!(change_the_look(&mut e, blur, true, || true, now) && e.change.is_some());
        assert!(change_the_look(&mut e, blur, false, || true, at(300)) && e.change.is_some());
        // (the new bar began to show at 300)
        assert!(!change_the_look(&mut e, solid, false, || true, at(300 + 800)) && e.change.is_none());
        assert_eq!((e.style, e.turn), (Style::Blur, 1));
        // glass that never shows a picture does not hold the change up for ever
        let mut e = bar(Style::MergeBar);
        change_the_look(&mut e, blur, true, || false, now);
        assert!(change_the_look(&mut e, blur, true, || false, at(400)) && e.change.unwrap().runs.is_some());
        // the dock goes: no change any more
        let mut e = bar(Style::MergeBar);
        change_the_look(&mut e, blur, true, || true, now);
        hide_immediately(&mut e, MonInput { fullscreen: true, ..blur });
        assert!(e.change.is_none() && e.style == Style::Blur && e.progress == 0.0);
    }

    /// The new bar is not there at first and whole at the end, and comes without a step between.
    #[test]
    fn the_new_look_fades_in() {
        let now = Instant::now();
        let c = Change { from: sample_input(Style::MergeBar, true, false), since: now, runs: Some(now) };
        let at = |ms: u64| c.cover(now + Duration::from_millis(ms));
        assert_eq!((at(0), at(400), at(800), at(900)), (0.0, 0.5, 1.0, 1.0));
        assert!((0..80).all(|i| at(i * 10 + 10) > at(i * 10) && at(i * 10 + 10) - at(i * 10) < 0.02));
        assert_eq!(Change { runs: None, ..c }.cover(now + Duration::from_millis(500)), 0.0, "it has not begun");
    }

    /// The islands go and come with the new bar, and are away while the solid bar is out of the glass's picture.
    #[test]
    fn the_islands_change_with_the_bar() {
        let now = Instant::now();
        let at = |ms: u64| now + Duration::from_millis(ms);
        let (merged, blur, solid) =
            (sample_input(Style::MergeBar, true, false), sample_input(Style::Blur, true, false), MonInput { use_glass: false, ..sample_input(Style::Solid, true, false) });
        let change = |from, runs| Change { from, since: now, runs };
        let shows = |fx: GlassEffects| if fx.clip_rect == Some([0.0; 4]) { 0.0 } else { fx.opacity };

        // merged glass -> blur: nothing of the island at first, all of it at the end, half of it between
        let c = change(merged, Some(now));
        let (fx, _, tone) = island_on_the_way(&c, &blur, now);
        assert!(shows(fx) == 0.0 && tone.is_none());
        assert_eq!(shows(island_on_the_way(&c, &blur, at(400)).0), 0.5);
        let (fx, _, tone) = island_on_the_way(&c, &blur, at(800));
        assert!(shows(fx) == 1.0 && fx.blur_under == 1.0 && tone == Some(true));
        // and back: what comes with the one goes with the other
        let c = change(blur, Some(now));
        assert_eq!([0, 400, 800].map(|ms| shows(island_on_the_way(&c, &merged, at(ms)).0)), [1.0, 0.5, 0.0]);

        // from the solid bar the islands fade before the new bar is made, and to it they come back after the old one is gone
        let c = change(solid, None);
        assert!(c.islands_going(at(150)) && !c.islands_going(at(160)));
        assert_eq!(island_on_the_way(&c, &blur, now).0.opacity, 1.0);
        assert_eq!(island_on_the_way(&c, &blur, at(120)).0.opacity, 0.0);
        let c = change(merged, Some(now));
        assert_eq!(shows(island_on_the_way(&c, &solid, at(790)).0), 0.0);
        assert_eq!(island_on_the_way(&c, &solid, at(920)).0.opacity, 0.0);
        assert_eq!(island_on_the_way(&c, &solid, at(1040)).0.opacity, 1.0);
        assert!(!c.over(&solid, at(800)) && c.over(&solid, at(1041)) && c.over(&blur, at(800)));
    }

    /// "No islands on the one bar": the middle island fades out exactly as the bar fades in, a side island goes as the bar's edge passes
    /// it, and under the whole bar none is left.
    #[test]
    fn the_islands_give_their_ground_to_the_bar() {
        let mut inp = sample_input(Style::Blur, true, false);
        inp.left_glass = Some(Rect::new(13, 1388, 340, 1436));
        inp.left_win = inp.left_glass;
        inp.right_glass = Some(Rect::new(2200, 1388, 2547, 1436));
        inp.right_win = inp.right_glass;
        // the bar has only begun: the side islands are whole, the middle one is as faint as the bar is solid
        let (l, m, r) = islands_give_way([880.0, 1380.0, 1680.0, 1440.0], 0.25, &inp);
        assert!(l.clip_rect.is_none() && r.clip_rect.is_none() && m.clip_rect.is_none());
        assert!((m.opacity - 0.75).abs() < 1e-6);
        assert!(!is_away(&l) && !is_away(&m) && !is_away(&r));
        // half way over the side islands
        let (l, m, r) = islands_give_way([176.0, 1380.0, 2374.0, 1440.0], 1.0, &inp);
        assert!(is_away(&m) && !is_away(&l) && !is_away(&r));
        assert!(l.clip_rect.is_some() && r.clip_rect.is_some(), "cut at the bar's edge");
        // the whole bar
        let (l, m, r) = islands_give_way([0.0, 1380.0, 2560.0, 1440.0], 1.0, &inp);
        assert!(is_away(&l) && is_away(&m) && is_away(&r));
    }

    #[test]
    fn backdrop_tasks_run_only_while_the_setting_is_on() {
        assert_eq!(lifecycle_action(false, false), LifecycleAction::Nothing);
        assert_eq!(lifecycle_action(true, false), LifecycleAction::Start);
        assert_eq!(lifecycle_action(true, true), LifecycleAction::Refresh);
        assert_eq!(lifecycle_action(false, true), LifecycleAction::Stop);
    }

    #[test]
    fn reconcile_stop_state_retracts_on_off_and_cancels_if_reenabled() {
        // Off while active with animations: retract smoothly instead of wiping monitors
        assert_eq!(reconcile_stop_state(false, false, true, true), StopAction::AnimateOut);
        // Already stopping while Off: continue animating out
        assert_eq!(reconcile_stop_state(false, true, true, true), StopAction::AnimateOut);
        assert_eq!(reconcile_stop_state(false, true, false, false), StopAction::AnimateOut);
        // Off while idle or with animations disabled: tear down immediately
        assert_eq!(reconcile_stop_state(false, false, false, true), StopAction::StopNow);
        assert_eq!(reconcile_stop_state(false, false, true, false), StopAction::StopNow);
        assert_eq!(reconcile_stop_state(false, false, false, false), StopAction::StopNow);
        // Re-enabled while stopping or active: resume active mode
        assert_eq!(reconcile_stop_state(true, true, true, true), StopAction::RunActive);
        assert_eq!(reconcile_stop_state(true, false, false, false), StopAction::RunActive);
    }

    #[test]
    fn switching_styles_retracts_active_backdrop_before_swapping() {
        // Active with animations: keep current style and queue incoming so outgoing retracts smoothly first
        assert_eq!(resolve_style_change(Style::MergeBar, Style::Solid, true, true), (Style::MergeBar, Some(Style::Solid)));
        // Changing back mid-retract clears the queue
        assert_eq!(resolve_style_change(Style::MergeBar, Style::MergeBar, true, true), (Style::MergeBar, None));
        // Idle or animations off: swap immediately
        assert_eq!(resolve_style_change(Style::MergeBar, Style::Solid, false, true), (Style::Solid, None));
        assert_eq!(resolve_style_change(Style::MergeBar, Style::Blur, true, false), (Style::Blur, None));
    }

    #[test]
    fn smooth_alpha_fades_cleanly_at_endpoints() {
        assert_eq!(smooth_alpha(0.0, 0.35), 0.0);
        assert_eq!(smooth_alpha(0.35, 0.35), 1.0);
        assert_eq!(smooth_alpha(1.0, 0.35), 1.0);
        let mid = smooth_alpha(0.175, 0.35);
        assert!((mid - 0.5).abs() < 0.01, "smoothstep midpoint: {mid}");
    }

    #[test]
    fn blur_island_tone_lock_gates_on_glass_and_coverage_threshold() {
        assert_eq!(blur_island_tone_lock(false, 0.0, true), None);
        assert_eq!(blur_island_tone_lock(false, 1.0, true), None);
        assert_eq!(blur_island_tone_lock(false, 1.0, false), None);

        assert_eq!(blur_island_tone_lock(true, 0.0, true), None);
        assert_eq!(blur_island_tone_lock(true, 0.15, true), None);
        assert_eq!(blur_island_tone_lock(true, 0.15, false), None);

        assert_eq!(blur_island_tone_lock(true, 0.16, true), Some(true));
        assert_eq!(blur_island_tone_lock(true, 0.16, false), Some(false));
        assert_eq!(blur_island_tone_lock(true, 1.0, true), Some(true));
        assert_eq!(blur_island_tone_lock(true, 1.0, false), Some(false));
    }

    #[test]
    fn fullscreen_hides_immediately_and_probes_only_on_retract_start() {
        let probes = std::cell::Cell::new(0u32);
        let count_probe = |ans: bool| {
            probes.set(probes.get() + 1);
            ans
        };

        // Known fullscreen always hides immediately without probing.
        assert!(should_hide_immediately(true, 0.0, true, 1.0, false, || count_probe(false)));
        assert!(should_hide_immediately(true, 1.0, true, 0.0, false, || count_probe(false)));
        assert_eq!(probes.get(), 0);

        // Steady/expanding, idle, or already mid-retract never probes on VSync frames.
        assert!(!should_hide_immediately(false, 1.0, true, 1.0, false, || count_probe(true)));
        assert!(!should_hide_immediately(false, 0.0, false, 0.0, false, || count_probe(true)));
        assert!(!should_hide_immediately(false, 0.0, true, 0.0, false, || count_probe(true)));
        assert_eq!(probes.get(), 0);

        // Transitioning into a retract probes once: hides immediately if a full-screen window is already there,
        // otherwise lets the normal retract animation run.
        assert!(should_hide_immediately(false, 0.0, true, 1.0, false, || count_probe(true)));
        assert!(!should_hide_immediately(false, 0.0, true, 1.0, false, || count_probe(false)));
        assert!(should_hide_immediately(false, 0.0, true, 0.0, true, || count_probe(true)));
        assert_eq!(probes.get(), 3);
    }

    #[test]
    fn hide_immediately_clears_active_animation_disarm_and_pending_style() {
        let now = Instant::now();
        let mut entry = MonAnim::new(sample_input(Style::MergeBar, true, false), now);
        entry.progress = 0.85;
        entry.from = 0.0;
        entry.target = 1.0;
        entry.dur_ms = 520;
        entry.arming_since = Some(now);
        entry.disarming = Some(DisarmState { since: now, mid_seq: 7, post_ticks: 1, use_glass: true });
        entry.pending_style = Some(Style::Blur);

        hide_immediately(&mut entry, sample_input(Style::MergeBar, false, true));

        assert!(!entry.is_active());
        assert!(!entry.is_animating());
        assert_eq!(entry.progress, 0.0);
        assert_eq!(entry.from, 0.0);
        assert_eq!(entry.target, 0.0);
        assert_eq!(entry.dur_ms, 0);
        assert!(entry.arming_since.is_none());
        assert!(entry.disarming.is_none());
        assert_eq!(entry.style, Style::Blur, "queued style settles cleanly while hidden");
        assert!(entry.pending_style.is_none());
        assert!(entry.last.fullscreen);
        assert!(entry.fullscreen_hidden);
    }

    #[test]
    fn a_wanted_bar_stands_whole_when_a_fullscreen_program_leaves() {
        let now = Instant::now();
        let mut entry = MonAnim::new(sample_input(Style::MergeBar, true, false), now);
        entry.progress = 1.0;
        entry.target = 1.0;
        hide_immediately(&mut entry, sample_input(Style::MergeBar, true, true));
        stand_whole_after_fullscreen(&mut entry, 1.0, false);
        assert_eq!(entry.progress, 1.0, "the bar is whole at once and the islands never stand alone");
        assert_eq!(entry.target, 1.0);
        assert!(!entry.is_animating());
        assert!(!entry.fullscreen_hidden);
    }

    #[test]
    fn an_unwanted_bar_forgets_the_fullscreen_stay() {
        let now = Instant::now();
        let mut entry = MonAnim::new(sample_input(Style::MergeBar, true, false), now);
        hide_immediately(&mut entry, sample_input(Style::MergeBar, false, true));
        stand_whole_after_fullscreen(&mut entry, 0.0, true);
        assert!(entry.fullscreen_hidden, "the maximised read is still out so the stay is remembered");
        assert_eq!(entry.progress, 0.0);
        stand_whole_after_fullscreen(&mut entry, 0.0, false);
        assert!(!entry.fullscreen_hidden, "not wanted on the way back so the next merge runs as a merge");
        assert_eq!(entry.progress, 0.0);
    }

    #[test]
    fn only_the_latest_backdrop_sync_runs_while_active() {
        use super::should_apply;
        assert!(should_apply(true, 4, 4), "the latest queued update runs while active");
        assert!(!should_apply(true, 3, 4), "an older update is skipped after a newer one is queued");
        assert!(!should_apply(false, 4, 4), "no queued update runs after stopping");
    }
}
