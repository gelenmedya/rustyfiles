//! The layer under a window's glass while the window is being moved.
//!
//! WHY. The glass is drawn for the place the window has, so however fast that is done it reaches the screen after the window did, and the
//! picture behind the pane trails. Inside the rim the pane does not bend the light: what it shows there depends on the place on the SCREEN
//! only. So while a window moves, that part is one picture of the whole monitor, already frosted and tinted, in a visual of its own under the
//! glass, and a step of the window is one new offset for it. The glass above it keeps the rim, the lenses and the light, and is see-through
//! inside (`uEar.z` in the shader).
//!
//! WHO MOVES IT. The window's own thread, while Windows asks it about the new place (`WM_WINDOWPOSCHANGING`): the offset is then composed
//! together with the window. The engine's thread hears of a move afterwards, which is the lag this is for.
//!
//! THE RIM bends the light, so it is drawn for every step, by the engine. The window's thread lets it do that first (`await_rim`, about a
//! millisecond) and then sends the rim, the offset and the step off together: the rim is in a surface, which reaches the screen with the
//! next commit, and not in a swap chain, whose picture came a frame before or after the window every now and then.
//!
//! A RIM THAT IS LATE (the graphics card is busy with something else) is not shown: the window's thread then takes the plain glass, which has
//! the light of the rim and the lenses but bends nothing. It was drawn beforehand and is right at every place, so nothing can trail.
//!
//! WHY THE WHOLE MONITOR. The picture is fixed to the screen, so a new one is presented without a new offset. A present and a commit do not
//! reach the screen together, and a picture that travelled with the window would jump each time it was drawn again.
//!
//! LOCKING. `RIMS` may be taken while `SHIFTS` is held, never the other way round. `SHIFTS` is held for every commit on a composition device, and from the first change to a layer in a tree up to that commit: a
//! commit also sends what another thread has changed so far. Nothing is created, drawn or dropped under it.
//!
//! WHEN. From the second step of a move until the window has rested for `REST`; the layer is kept a little longer for the next move
//! (`KEEP`) and then goes. Otherwise a window has none, and its glass is what it always was.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::DirectComposition::{IDCompositionDevice, IDCompositionSurface, IDCompositionVisual};
use windows::Win32::Graphics::Dxgi::IDXGISwapChain1;
use windows::Win32::Graphics::Gdi::{ClientToScreen, MONITOR_DEFAULTTONEAREST, MonitorFromWindow, RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetClientRect, GetWindow, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible, SWP_NOMOVE, SWP_NOSIZE,
    WINDOWPOS, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_MOVE, WM_NCDESTROY, WM_WINDOWPOSCHANGED, WM_WINDOWPOSCHANGING,
};
use windows::core::BOOL;

use super::engine::monitors_also;

/// How far the picture reaches past its monitor on every side, device px, and how much of that a window may use: the rest is what it
/// can move before the engine has drawn its glass whole again.
pub(super) const MARGIN: i32 = 256;
const SPARE: i32 = 128;
/// A window that has not moved for this long is at rest. Long enough for a hand that stops for a moment in the middle of a drag.
pub(super) const REST: Duration = Duration::from_millis(500);
/// The glass then takes over from the picture in this time: their frosts are sampled on different grids and differ a little at hard edges.
const FADE: Duration = Duration::from_millis(100);
/// The picture of a monitor is large, so it follows what changes behind the window at most this often.
pub(super) const REDRAW: Duration = Duration::from_millis(33);
/// A new layer is composed by now on any display of 60 Hz or more; for the others `Under::is_ready` waits.
const COMPOSED: Duration = Duration::from_millis(35);
/// A step of a window is made by now, with all the program does in it.
const STEP: Duration = Duration::from_millis(100);
/// A step waits this long for its rim at most: an engine that is busy with something else must not hold the window up.
pub(super) const RIM_WAIT: Duration = Duration::from_millis(4);
/// A layer nothing shows any more is kept this long for the next drag.
const KEEP: Duration = Duration::from_secs(3);

/// What the window's thread needs to move the layer.
struct Shift {
    dcomp: IDCompositionDevice,
    visual: IDCompositionVisual,
    /// The monitor of the picture, and where the picture's top left corner belongs on the screen.
    hmon: isize,
    anchor: (i32, i32),
    size: (i32, i32),
    /// The client area's top left corner as the window's thread last knew it. The engine's own measurement may be older.
    origin: Option<(i32, i32)>,
    /// `origin` is where the window is about to be, since then.
    ahead: Option<Instant>,
    /// The glass above the layer, and its plain picture. `None` until the engine has drawn that.
    glass: Option<(IDCompositionVisual, IDCompositionSurface)>,
    shows: Shows,
}

/// What the visual of the glass has in it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shows {
    /// The swap chain, as at rest.
    Chain,
    /// The surface that is drawn for every step.
    Bent,
    Plain,
}

// SAFETY: DirectComposition objects are not bound to a thread and every method may be called from any; `SHIFTS` orders the calls.
unsafe impl Send for Shift {}

/// Commits on the thread that made the tree, not in the middle of a step the window's thread is taking.
pub(super) unsafe fn commit(dcomp: &IDCompositionDevice) -> windows::core::Result<()> {
    let _order = shifts();
    dcomp.Commit()
}

static SHIFTS: Mutex<BTreeMap<isize, Shift>> = Mutex::new(BTreeMap::new());

fn shifts() -> MutexGuard<'static, BTreeMap<isize, Shift>> {
    SHIFTS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The rim of a window whose glass is open over the layer.
struct Rim {
    /// The client area it was drawn for last.
    drawn: (i32, i32),
    /// How many steps in a row waited for it in vain.
    vain: u32,
    /// A step waits now, and commits what was drawn.
    awaited: bool,
}

/// This many in a row: a graphics card that always needs longer would hold up every step and be late all the same.
const VAIN: u32 = 2;

static RIMS: Mutex<BTreeMap<isize, Rim>> = Mutex::new(BTreeMap::new());
static RIM_DRAWN: Condvar = Condvar::new();

fn rims() -> MutexGuard<'static, BTreeMap<isize, Rim>> {
    RIMS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The glass was drawn for a client area at `at`, open over the layer; `None`: it is whole again. Returns whether a step of the window waits
/// for a rim: that commits it, together with the step.
pub(super) fn rim_drawn(hwnd: isize, at: Option<(i32, i32)>) -> bool {
    let mut rims = rims();
    let Some(at) = at else {
        rims.remove(&hwnd);
        RIM_DRAWN.notify_all();
        return false;
    };
    let rim = rims.entry(hwnd).or_insert(Rim { drawn: at, vain: 0, awaited: false });
    rim.drawn = at;
    RIM_DRAWN.notify_all();
    rim.awaited
}

/// Puts the swap chain back into the visual of the glass, once it has the picture for the new size.
pub(super) unsafe fn show_chain(dcomp: &IDCompositionDevice, glass: &IDCompositionVisual, chain: &IDXGISwapChain1) -> windows::core::Result<()> {
    let _order = shifts();
    glass.SetContent(chain)?;
    dcomp.Commit()
}

/// Whether the rim of this window was too late too often: its glass is the plain one until it has closed.
pub(super) fn is_late(hwnd: isize) -> bool {
    rims().get(&hwnd).is_some_and(|r| r.vain >= VAIN)
}

/// Waits until the rim for `at` is drawn, when it follows the layer.
fn await_rim(hwnd: isize, at: (i32, i32)) {
    let mut rims = rims();
    if let Some(r) = rims.get_mut(&hwnd) {
        r.awaited = true;
    }
    let (mut rims, waited) = RIM_DRAWN
        .wait_timeout_while(rims, RIM_WAIT, |rims| rims.get(&hwnd).is_some_and(|r| r.drawn != at && r.vain < VAIN))
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(r) = rims.get_mut(&hwnd) {
        r.awaited = false;
        if waited.timed_out() {
            r.vain += 1;
        } else if r.drawn == at && r.vain < VAIN {
            r.vain = 0;
        }
    }
}

/// The engine made the plain picture of a glass that opens over its layer: from now on the window's thread can take it.
pub(super) fn lend_plain(hwnd: isize, glass: &IDCompositionVisual, plain: &IDCompositionSurface) {
    if let Some(s) = shifts().get_mut(&hwnd) {
        s.glass = Some((glass.clone(), plain.clone()));
    }
}

/// Puts what was drawn into the visual of the glass, if it is not there: `bent`, or the plain picture while the glass is `open` and its rim
/// late. Seen with the next commit. Asked under the lock, as a step may have given up on this very picture while it was drawn.
pub(super) unsafe fn show(hwnd: isize, bent: &IDCompositionSurface, open: bool) {
    let mut all = shifts();
    let Some(s) = all.get_mut(&hwnd) else { return };
    if open && is_late(hwnd) {
        s.take_plain();
    } else if s.shows != Shows::Bent
        && let Some((glass, _)) = &s.glass
        && glass.SetContent(bent).is_ok()
    {
        s.shows = Shows::Bent;
    }
}

/// The surfaces of the glass are gone (the window has another size). What they showed stays until `show_chain`.
pub(super) fn forget_surfaces(hwnd: isize) {
    if let Some(s) = shifts().get_mut(&hwnd) {
        (s.glass, s.shows) = (None, Shows::Chain);
    }
    let _ = rim_drawn(hwnd, None);
}

/// Where the picture goes in the window, on one axis. `whole`: the picture has to cover the client area whatever it shows there (the window
/// is on another monitor already and its glass not drawn for that yet: a picture out of place beats a hole).
fn offset(anchor: i32, origin: i32, picture: i32, client: i32, whole: bool) -> i32 {
    let exact = anchor - origin;
    if whole { exact.max(client - picture).min(0) } else { exact }
}

impl Shift {
    /// Shows the plain glass from the next commit on.
    unsafe fn take_plain(&mut self) {
        if self.shows != Shows::Plain
            && let Some((glass, plain)) = &self.glass
            && glass.SetContent(plain).is_ok()
        {
            self.shows = Shows::Plain;
        }
    }

    unsafe fn put(&self, h: HWND) {
        let mut rc = RECT::default();
        let Some(o) = self.origin.or_else(|| client_origin(h)) else { return };
        if GetClientRect(h, &mut rc).is_err() {
            return;
        }
        let (dx, dy) = (self.anchor.0 - o.0, self.anchor.1 - o.1);
        let covers = dx <= 0 && dy <= 0 && dx + self.size.0 >= rc.right && dy + self.size.1 >= rc.bottom;
        let client = RECT { left: o.0, top: o.1, right: o.0 + rc.right, bottom: o.1 + rc.bottom };
        // A window that is minimised is "moved" off the desktop, and then shown shrinking: it keeps what it has.
        if !covers && monitors_also(client, 0) == [0, 0] {
            return;
        }
        // (past the edge of the picture but on no other monitor is past the edge of the desktop, where nobody sees that nothing is there)
        let whole = !covers && monitors_also(client, self.hmon) != [0, 0];
        let _ = self.visual.SetOffsetX2(offset(self.anchor.0, o.0, self.size.0, rc.right, whole) as f32);
        let _ = self.visual.SetOffsetY2(offset(self.anchor.1, o.1, self.size.1, rc.bottom, whole) as f32);
        let _ = self.dcomp.Commit();
    }
}

unsafe fn client_origin(h: HWND) -> Option<(i32, i32)> {
    let mut p = POINT::default();
    ClientToScreen(h, &mut p).as_bool().then_some((p.x, p.y))
}

/// Where the client area of a window is about to be, while Windows is still moving it there: its glass can be drawn for that place now.
pub(super) fn ahead(hwnd: isize, now: Instant) -> Option<(i32, i32)> {
    // (a move that was announced and never made is forgotten)
    shifts().get(&hwnd).filter(|s| s.ahead.is_some_and(|t| now.saturating_duration_since(t) < STEP)).and_then(|s| s.origin)
}

const SUBCLASS_ID: usize = 0x5246_474c;

/// Lets the window's thread move the layer. False when this is not that thread: the window then never gets one.
pub(super) fn hook(hwnd: isize) -> bool {
    let h = HWND(hwnd as *mut _);
    // SAFETY: plain calls on a handle the caller checked; the procedure below takes itself off with the window.
    unsafe { GetWindowThreadProcessId(h, None) == GetCurrentThreadId() && SetWindowSubclass(h, Some(window_proc), SUBCLASS_ID, 0).as_bool() }
}

/// Where the client area will be when Windows has done what `p` says to a window now at `window`, its client area at `client`: the frame stays
/// as wide as it is. `None`: the window is not moved (the place in `p` then means nothing).
fn next_origin(p: &WINDOWPOS, window: RECT, client: (i32, i32)) -> Option<(i32, i32)> {
    (!p.flags.contains(SWP_NOMOVE)).then_some((p.x + client.0 - window.left, p.y + client.1 - window.top))
}

/// Whether `p` leaves a window now at `window` as large as it is. With another size its frame may change too: such a window is measured when
/// it is there, and not drawn at its new place in its old size before.
fn only_moves(p: &WINDOWPOS, window: RECT) -> bool {
    p.flags.contains(SWP_NOSIZE) || (p.cx, p.cy) == (window.right - window.left, window.bottom - window.top)
}

/// How often the interface hears where a dragged window is. (A dialog that opens meanwhile is placed by it.)
const TELL: Duration = Duration::from_millis(50);

/// A window of this thread that the user drags by its title or an edge.
#[derive(Clone, Copy)]
struct Drag {
    hwnd: isize,
    /// No window has to come along.
    alone: bool,
    /// The step under way changes nothing in the window, so the interface can hear of it later.
    quiet: bool,
    /// The monitor the interface knows the window on, and when it was told.
    hmon: isize,
    told: Instant,
    /// The place it has not been told.
    untold: Option<LPARAM>,
}

thread_local! {
    static DRAG: Cell<Option<Drag>> = const { Cell::new(None) };
}

fn dragged(h: HWND) -> Option<Drag> {
    DRAG.get().filter(|d| d.hwnd == h.0 as isize)
}

/// Whether a window that is seen belongs to this one and has to come along: the preview of a document or a video is a window of another
/// thread, which the interface puts in its place at every step. (Asked once a drag: all windows of a PC take about 3 ms.)
unsafe fn has_company(h: HWND) -> bool {
    unsafe extern "system" fn look(w: HWND, of: LPARAM) -> BOOL {
        let (owner, found) = &mut *(of.0 as *mut (HWND, bool));
        *found = IsWindowVisible(w).as_bool() && GetWindow(w, GW_OWNER).is_ok_and(|o| o == *owner);
        BOOL::from(!*found)
    }
    let mut of = (h, false);
    // (it says "failed" when the look ends early)
    let _ = EnumWindows(Some(look), LPARAM(&mut of as *mut _ as isize));
    of.1
}

/// Whether the interface is told of this step later. WHY: it draws itself again for every `WM_MOVE`, though nothing in it changed, and that
/// time is missing for the next step. It has to know at once when the window comes onto another monitor (its scale) and while an edge is
/// pulled.
unsafe fn keeps_step(h: HWND, lp: LPARAM) -> bool {
    let Some(d) = dragged(h) else { return false };
    let hmon = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST).0 as isize;
    let keeps = d.alone && d.quiet && d.hmon == hmon && d.told.elapsed() < TELL;
    DRAG.set(Some(if keeps { Drag { untold: Some(lp), ..d } } else { Drag { hmon, told: Instant::now(), untold: None, ..d } }));
    keeps
}

unsafe extern "system" fn window_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, id: usize, _data: usize) -> LRESULT {
    match msg {
        WM_MOVE if keeps_step(h, lp) => return LRESULT(0),
        WM_ENTERSIZEMOVE => {
            let hmon = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST).0 as isize;
            DRAG.set(Some(Drag { hwnd: h.0 as isize, alone: !has_company(h), quiet: false, hmon, told: Instant::now(), untold: None }));
        }
        WM_EXITSIZEMOVE => {
            if let Some(d) = dragged(h) {
                DRAG.set(None);
                if let Some(at) = d.untold {
                    DefSubclassProc(h, WM_MOVE, WPARAM(0), at);
                }
            }
        }
        WM_NCDESTROY => {
            if dragged(h).is_some() {
                DRAG.set(None);
            }
            let _ = RemoveWindowSubclass(h, Some(window_proc), id);
        }
        _ => {}
    }
    let answer = DefSubclassProc(h, msg, wp, lp);
    // While an edge is pulled the content is drawn with every new size, and not at its next turn. The glass is out of place in fewer pictures
    // then (2 to 4 % instead of 6 to 7 %), and what stands at the far side trails 8 px behind the edge and not 14 (measured 2026-12-29 at
    // 600 px a second). It costs a fifth to a third of the steps.
    if msg == WM_WINDOWPOSCHANGED && dragged(h).is_some() && !(*(lp.0 as *const WINDOWPOS)).flags.contains(SWP_NOSIZE) {
        let _ = RedrawWindow(Some(h), None, None, RDW_INVALIDATE | RDW_UPDATENOW);
    }
    if (msg == WM_WINDOWPOSCHANGING || msg == WM_WINDOWPOSCHANGED) && shifts().contains_key(&(h.0 as isize)) {
        let (mut origin, mut ahead) = (client_origin(h), None);
        if msg == WM_WINDOWPOSCHANGING {
            // (after the window itself had its say above)
            let (mut r, p) = (RECT::default(), &*(lp.0 as *const WINDOWPOS));
            origin = origin.filter(|_| GetWindowRect(h, &mut r).is_ok()).and_then(|o| next_origin(p, r, o));
            ahead = only_moves(p, r).then(Instant::now);
            if let Some(d) = dragged(h) {
                // (an edge that is pulled and a glass that does not follow yet: as ever)
                let quiet = ahead.is_some() && shifts().get(&d.hwnd).is_some_and(|s| s.shows != Shows::Chain);
                DRAG.set(Some(Drag { quiet, ..d }));
            }
        }
        let mut step = None;
        if let Some(o) = origin
            && let Some(s) = shifts().get_mut(&(h.0 as isize))
        {
            step = origin.filter(|_| s.origin != Some(o));
            // (before the engine can see the new place: it would commit the rim for it on its own, ahead of the step)
            if step.is_some() && ahead.is_some() && let Some(r) = rims().get_mut(&(h.0 as isize)) {
                r.awaited = true;
            }
            (s.origin, s.ahead) = (Some(o), ahead);
        }
        if let Some(o) = step {
            if ahead.is_some() {
                super::notify_moved();
                await_rim(h.0 as isize, o);
            }
            let late = is_late(h.0 as isize);
            if let Some(s) = shifts().get_mut(&(h.0 as isize)) {
                if late {
                    s.take_plain();
                }
                s.put(h);
            }
        }
    }
    answer
}

/// How much of the layer shows through the glass of a window that last moved `since` ago: all of it, less while the glass takes over, none.
pub(super) fn share(since: Option<Duration>) -> f32 {
    since.map_or(0.0, |t| 1.0 - (t.saturating_sub(REST).as_secs_f32() / FADE.as_secs_f32()).min(1.0))
}

/// The picture's rectangle for a monitor at `r`, screen px.
pub(super) fn picture_rect(r: RECT) -> RECT {
    RECT { left: r.left - MARGIN, top: r.top - MARGIN, right: r.right + MARGIN, bottom: r.bottom + MARGIN }
}

/// Whether the picture of the monitor at `r` has whatever is seen of a client area. `alone`: no other monitor shows a part of the window.
pub(super) fn within(r: RECT, x: i32, y: i32, w: u32, h: u32, alone: bool) -> bool {
    let room = MARGIN - SPARE;
    alone || (x >= r.left - room && y >= r.top - room && x + w as i32 <= r.right + room && y + h as i32 <= r.bottom + room)
}

/// The layer's place in the tree and its life. The picture in it is the engine's business.
pub(super) struct Under {
    hwnd: isize,
    hmon: isize,
    visual: IDCompositionVisual,
    /// Where the picture is, screen px.
    rect: RECT,
    committed: Instant,
    ready: bool,
    /// Since when the glass above hides the layer; `None` while it shows through.
    hidden: Option<Instant>,
}

impl Under {
    /// Puts `visual`, with its picture in it, under `glass`. The picture belongs at `rect` on the screen.
    pub(super) unsafe fn insert(
        hwnd: isize, hmon: isize, dcomp: &IDCompositionDevice, root: &IDCompositionVisual, glass: &IDCompositionVisual, visual: IDCompositionVisual, rect: RECT,
    ) -> windows::core::Result<Under> {
        let (anchor, size) = ((rect.left, rect.top), (rect.right - rect.left, rect.bottom - rect.top));
        let mut all = shifts();
        root.AddVisual(&visual, false, glass)?;
        let s = Shift { dcomp: dcomp.clone(), visual: visual.clone(), hmon, anchor, size, origin: None, ahead: None, glass: None, shows: Shows::Chain };
        s.put(HWND(hwnd as *mut _));
        let old = all.insert(hwnd, s);
        drop(all);
        drop(old);
        let now = Instant::now();
        Ok(Under { hwnd, hmon, visual, rect, committed: now, ready: false, hidden: Some(now) })
    }

    /// Takes the layer out of the tree, and puts `chain` back into the visual of the glass. Only when the glass above has hidden the layer
    /// for a while (`is_done`), and the swap chain has the same picture.
    pub(super) unsafe fn remove(self, dcomp: &IDCompositionDevice, root: &IDCompositionVisual, glass: &IDCompositionVisual, chain: &IDXGISwapChain1) {
        let all = shifts();
        let _ = glass.SetContent(chain);
        let _ = root.RemoveVisual(&self.visual);
        let _ = dcomp.Commit();
        drop(all);
    }

    /// Whether the picture is one of this monitor, as large and at the place it is now.
    pub(super) fn is_of(&self, hmon: isize, monitor: RECT) -> bool {
        self.hmon == hmon && self.rect == picture_rect(monitor)
    }

    /// Of no more use (the monitor is not what it was): goes as soon as the glass hides it.
    pub(super) fn give_up(&mut self) {
        self.hmon = 0;
    }

    /// Whether the layer is on the screen, so that the glass above may open: opened earlier there would be nothing behind it.
    pub(super) unsafe fn is_ready(&mut self, dcomp: &IDCompositionDevice, now: Instant) -> bool {
        if !self.ready && now.saturating_duration_since(self.committed) >= COMPOSED {
            self.ready = dcomp.WaitForCommitCompletion().is_ok();
        }
        self.ready
    }

    pub(super) fn is_hidden(&self) -> bool {
        self.hidden.is_some()
    }

    /// The glass above was presented, with this much of the layer showing through.
    pub(super) fn shown(&mut self, share: f32, now: Instant) {
        self.hidden = if share > 0.0 { None } else { self.hidden.or(Some(now)) };
    }

    /// Whether the layer can go: hidden long enough for its glass to be on the screen, and either of no more use or not used for a while.
    pub(super) fn is_done(&self, hmon: Option<isize>, now: Instant) -> bool {
        let after = if hmon == Some(self.hmon) { KEEP } else { FADE };
        self.hidden.is_some_and(|t| now.saturating_duration_since(t) >= after)
    }
}

impl Drop for Under {
    fn drop(&mut self) {
        // (however the glass goes: the window's thread must not keep the picture and its device alive)
        let gone = shifts().remove(&self.hwnd);
        drop(gone);
        let _ = rim_drawn(self.hwnd, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picture_stays_where_the_screen_has_it() {
        // a window at 300 on a monitor that starts at 0, its picture 256 further out
        assert_eq!(offset(-256, 300, 2432, 1200, false), -556);
        // every step of the window is taken back by the picture
        assert_eq!(offset(-256, 310, 2432, 1200, false) - offset(-256, 300, 2432, 1200, false), -10);
    }

    #[test]
    fn a_window_that_jumped_to_another_monitor_has_no_hole() {
        for origin in [-9000, -300, 0, 1500, 9000] {
            let at = offset(-256, origin, 2432, 1200, true);
            assert!(at <= 0 && at + 2432 >= 1200, "window at {origin}: picture at {at}");
        }
        // where it covers the window anyway it is exact
        assert_eq!(offset(-256, 300, 2432, 1200, true), offset(-256, 300, 2432, 1200, false));
        // a window larger than the picture: no panic, and nothing better to do
        let _ = offset(-256, 300, 100, 1200, true);
    }

    #[test]
    fn a_step_waits_for_its_rim_and_not_for_ever_for_one_that_is_always_late() {
        let win = -7;
        let vain = || rims().get(&win).map(|r| r.vain);
        await_rim(win, (1, 1));
        assert_eq!(vain(), None, "its rim does not follow the layer");
        rim_drawn(win, Some((1, 1)));
        await_rim(win, (1, 1));
        assert_eq!(vain(), Some(0), "drawn already");
        await_rim(win, (2, 1));
        assert_eq!(vain(), Some(1), "nobody drew it in time");
        rim_drawn(win, Some((3, 1)));
        await_rim(win, (3, 1));
        assert_eq!(vain(), Some(0), "one late rim is forgiven");
        for x in 4..9 {
            await_rim(win, (x, 1));
            rim_drawn(win, Some((x, 1)));
        }
        assert_eq!(vain(), Some(2), "always late: the third step did not wait any more");
        rim_drawn(win, Some((9, 1)));
        await_rim(win, (9, 1));
        assert!(is_late(win), "a window that comes back to the place of the last picture is not on time again");
        rim_drawn(win, None);
        assert_eq!(vain(), None, "the glass has closed");
        assert!(!is_late(win), "and the next drag starts anew");
    }

    #[test]
    fn a_rim_that_a_step_waits_for_is_committed_by_that_step() {
        let win = -8;
        assert!(!rim_drawn(win, Some((1, 1))), "nobody waits: the engine commits it");
        let step = std::thread::spawn(move || await_rim(win, (2, 1)));
        while !rims().get(&win).is_some_and(|r| r.awaited) && !step.is_finished() {
            std::thread::yield_now();
        }
        // (a machine that is so busy that the step gave up meanwhile proves nothing)
        if !step.is_finished() && rim_drawn(win, Some((2, 1))) {
            step.join().unwrap();
            assert!(!rim_drawn(win, Some((2, 1))), "the step is made: the next picture is the engine's again");
        }
        rim_drawn(win, None);
    }

    #[test]
    fn the_interface_hears_of_quiet_steps_now_and_then_and_of_the_last_one() {
        let h = HWND(-9 as _);
        let here = unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST).0 as isize };
        let quiet = Drag { hwnd: -9, alone: true, quiet: true, hmon: here, told: Instant::now() + Duration::from_secs(60), untold: None };
        let keeps = |lp| unsafe { keeps_step(h, LPARAM(lp)) };
        let untold = || DRAG.get().unwrap().untold.map(|p| p.0);
        assert!(!keeps(1), "nobody drags it");
        DRAG.set(Some(quiet));
        assert!(keeps(1) && keeps(2));
        assert_eq!(untold(), Some(2), "the last place is told at the end");
        for (told, why) in [
            (Drag { alone: false, ..quiet }, "a preview has to come along"),
            (Drag { quiet: false, ..quiet }, "an edge is pulled"),
            (Drag { hmon: here + 1, ..quiet }, "it came onto another monitor"),
            (Drag { told: Instant::now() - TELL, ..quiet }, "it has not heard for a while"),
        ] {
            DRAG.set(Some(Drag { untold: Some(LPARAM(2)), ..told }));
            assert!(!keeps(3), "{why}");
            assert_eq!(untold(), None, "{why}: nothing is left to tell");
        }
        assert!(dragged(HWND(-10 as _)).is_none(), "another window that goes does not end this drag");
        DRAG.set(None);
    }

    #[test]
    fn a_preview_of_another_thread_is_company() {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, MSG, PM_REMOVE, PeekMessageW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
        };
        use windows::core::w;
        let window = |style, owner: Option<isize>| unsafe {
            let owner = owner.map(|o| HWND(o as _));
            CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("STATIC"), None, style, 0, 0, 0, 0, owner, None, None, None).unwrap()
        };
        let main = window(WS_POPUP, None);
        let (h, company) = (main.0 as isize, || unsafe { has_company(main) });
        let hidden = window(WS_POPUP, Some(h));
        assert!(!company(), "nobody sees it");
        let (made, done) = (std::sync::mpsc::channel(), std::sync::mpsc::channel::<()>());
        let preview = std::thread::spawn(move || {
            let w = window(WS_POPUP | WS_VISIBLE, Some(h));
            made.0.send(()).unwrap();
            let _ = done.1.recv();
            unsafe { DestroyWindow(w).unwrap() };
        });
        // (Windows asks the owner while such a window is made and goes, and the owner answers when its thread takes its messages)
        let answer = || unsafe {
            let _ = PeekMessageW(&mut MSG::default(), None, 0, 0, PM_REMOVE);
            std::thread::yield_now();
        };
        while made.1.try_recv().is_err() {
            answer();
        }
        assert!(company());
        done.0.send(()).unwrap();
        while !preview.is_finished() {
            answer();
        }
        preview.join().unwrap();
        assert!(!company());
        for w in [hidden, main] {
            unsafe { DestroyWindow(w).unwrap() };
        }
    }

    #[test]
    fn a_step_is_known_before_the_window_took_it() {
        // a window with a frame of 8 px at the sides and 31 px at the top
        let (window, client) = (RECT { left: 100, top: 50, right: 900, bottom: 650 }, (108, 81));
        let p = WINDOWPOS { x: 130, y: 40, ..Default::default() };
        assert_eq!(next_origin(&p, window, client), Some((138, 71)));
        assert_eq!(next_origin(&WINDOWPOS { flags: SWP_NOMOVE, ..p }, window, client), None, "only its order or size changes");
        assert!(only_moves(&WINDOWPOS { cx: 800, cy: 600, ..p }, window), "a drag names the size it has");
        assert!(only_moves(&WINDOWPOS { flags: SWP_NOSIZE, ..p }, window), "the size in it means nothing");
        assert!(!only_moves(&WINDOWPOS { cx: 770, cy: 600, ..p }, window), "its left edge is pulled");
    }

    #[test]
    fn the_glass_opens_only_where_the_picture_is() {
        let r = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        assert!(within(r, 1000, 100, 1048, 600, false), "128 px onto the next monitor");
        assert!(!within(r, 1001, 100, 1048, 600, false), "further");
        assert!(!within(r, -129, 100, 800, 600, false) && !within(r, 100, -129, 800, 600, false) && !within(r, 100, 609, 800, 600, false));
        assert!(within(r, 1700, 100, 1048, 600, true), "past the edge of the desktop there is nothing to see");
    }

    #[test]
    fn the_glass_takes_over_a_while_after_the_last_step() {
        assert_eq!(share(None), 0.0, "never moved");
        assert_eq!(share(Some(Duration::ZERO)), 1.0);
        assert_eq!(share(Some(REST)), 1.0, "a hand that stops for a moment");
        assert!((share(Some(REST + FADE / 2)) - 0.5).abs() < 0.01);
        assert_eq!(share(Some(REST + FADE)), 0.0);
        assert_eq!(share(Some(REST * 100)), 0.0);
    }

    /// A rim that is late is replaced by a picture that was made at another place, so that picture must not depend on the place.
    #[test]
    fn the_plain_glass_is_the_same_at_every_place() {
        use crate::gpu::{self, Geometry, LensDraw, LensList, Look, Region, Source, glass_pass, region_pad};
        let _quiet = crate::TEST_QUIET.lock().unwrap_or_else(PoisonError::into_inner);
        let (sw, sh) = (1200u32, 900u32);
        let src: Vec<u8> = (0..sh).flat_map(|y| (0..sw).flat_map(move |x| [(x * 255 / sw) as u8, (y * 255 / sh) as u8, if (x / 90 + y / 70) % 2 == 0 { 230 } else { 20 }, 255])).collect();
        let look = Look::regular(true, &crate::LookParams::DEFAULT);
        let lenses = LensList::from_draws([LensDraw { rect: [200.0, 180.0, 160.0, 40.0], clip: [0.0, 0.0, 640.0, 420.0], radius: 12.0, opacity: 1.0 }]);
        let draw = |origin, plain: bool| unsafe {
            let g = Geometry { w: 640, h: 420, origin, scale: 1.0, radius_px: 0.0, cut_corners: false, shape: None, shadow: None, notch_ear: None };
            let r = gpu::offscreen_renderer(true).unwrap();
            let source = Source::new(&r.g, sw, sh, Some(&src)).unwrap();
            let region = Region::new(&r.g, g.w, g.h, region_pad(1.0)).unwrap();
            let mut p = gpu::prep(&r, &region, &source, &g, &look, true);
            p.set_lenses(&look, &lenses);
            p.set_see_through(1.0);
            p.set_plain(plain);
            gpu::picture_of(&r, &g, |rtv| glass_pass(&r, &region, &p, &g, rtv)).unwrap()
        };
        let (here, there) = (draw((40, 60), true), draw((451, 333), true));
        assert!(here == there, "the plain glass shows something of what is behind it");
        assert!(here.iter().any(|b| *b > 0), "its light is still there");
        assert!(draw((40, 60), false) != draw((451, 333), false), "the test would see a difference: the bent rim has one");
    }

    /// The glass, opened over the layer, is the glass: the same picture where the layer shows, nothing of the backdrop drawn twice, and the
    /// light and the lenses still there.
    #[test]
    fn the_open_glass_over_the_layer_looks_like_the_glass() {
        use crate::gpu::{self, Geometry, LensDraw, LensList, Look, Region, Source, glass_pass, region_pad};
        let _quiet = crate::TEST_QUIET.lock().unwrap_or_else(PoisonError::into_inner);
        // stripes with hard edges and a colour gradient: nothing in it is the same a few px further
        let (sw, sh) = (1200u32, 900u32);
        let src: Vec<u8> = (0..sh).flat_map(|y| (0..sw).flat_map(move |x| [(x * 255 / sw) as u8, (y * 255 / sh) as u8, if (x / 90 + y / 70) % 2 == 0 { 230 } else { 20 }, 255])).collect();
        let geo = |w, h, origin| Geometry { w, h, origin, scale: 1.0, radius_px: 0.0, cut_corners: false, shape: None, shadow: None, notch_ear: None };
        // (both start on a multiple of 256, so that their frosts are sampled on the same grid)
        let (window, monitor) = (geo(640, 420, (256, 256)), geo(sw, sh, (0, 0)));
        let look = Look::regular(true, &crate::LookParams::DEFAULT);
        let lenses = LensList::from_draws([LensDraw { rect: [200.0, 180.0, 160.0, 40.0], clip: [0.0, 0.0, 640.0, 420.0], radius: 12.0, opacity: 1.0 }]);
        // (`borrowed`: the glass of a window that moves, its rim read from the picture of the whole monitor)
        let paint = |g: &Geometry, see_through: f32, layer: bool, borrowed: bool| unsafe {
            let r = gpu::offscreen_renderer(true).unwrap();
            let source = Source::new(&r.g, sw, sh, Some(&src)).unwrap();
            let of = if borrowed { monitor } else { *g };
            let region = Region::new(&r.g, of.w, of.h, region_pad(1.0)).unwrap();
            let mut p = gpu::prep(&r, &region, &source, &of, &look, true);
            if borrowed {
                p = gpu::borrow(&region, &of, &source, g, &look);
            }
            if layer {
                p.set_effects(crate::GlassEffects { rim_edges: [0.0; 4], ..Default::default() }, 1.0);
            } else {
                p.set_lenses(&look, &lenses);
            }
            p.set_see_through(see_through);
            gpu::picture_of(&r, g, |rtv| glass_pass(&r, &region, &p, g, rtv)).unwrap()
        };
        let draw = |g: &Geometry, see_through: f32, layer: bool| paint(g, see_through, layer, false);
        let (whole, layer) = (draw(&window, 0.0, false), draw(&monitor, 0.0, true));
        let (own, borrowed) = (draw(&window, 1.0, false), paint(&window, 1.0, false, true));
        let off = own.iter().zip(&borrowed).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(off <= Some(2), "the rim read from the monitor's picture is the rim: at most {off:?} of 255 off");
        let at = |x: u32, y: u32| ((y * window.w + x) * 4) as usize;
        for (open, share) in [(draw(&window, 1.0, false), 1.0), (draw(&window, 0.5, false), 0.5)] {
            assert_eq!(whole[at(500, 300) + 3], 255, "the glass at rest is whole");
            let alpha = open[at(500, 300) + 3] as f32 / 255.0;
            assert!((alpha - (1.0 - share)).abs() < 0.03, "open by {share}: {alpha} of the glass is left inside");
            assert_eq!(open[at(2, 200) + 3], 255, "the rim is whole");
            assert!(open[at(280, 200) + 3] > 250, "the lens is whole");
            let (mut worst, mut sum, mut n) = (0.0f32, 0.0f32, 0.0f32);
            for y in 0..window.h {
                for x in 0..window.w {
                    let (o, l) = (at(x, y), (((y + 256) * monitor.w + x + 256) * 4) as usize);
                    let left = 1.0 - open[o + 3] as f32 / 255.0;
                    for c in 0..3 {
                        let off = (open[o + c] as f32 + layer[l + c] as f32 * left - whole[o + c] as f32).abs();
                        (worst, sum, n) = (worst.max(off), sum + off, n + 1.0);
                    }
                }
            }
            assert!(worst <= 6.0 && sum / n < 0.8, "open by {share}: at most {worst} of 255 off, {} on average", sum / n);
        }
    }
}
