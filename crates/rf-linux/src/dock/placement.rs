//! The task-list workers already know which windows are on this workspace.
//! Share their geometry with auto-hide, the thin dock and fullscreen detection
//! instead of asking a window manager from a render callback (#4875).
use std::sync::Mutex;
use super::{covered::meets, layout::Rect, system::{self, SystemEvent}};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Window {
    pub id: isize,
    pub rect: Option<Rect>,
    // wlroots identifies the output even when it keeps the frame private.
    pub output: Option<Rect>,
    pub maximized: bool,
    pub fullscreen: bool,
    pub active: bool,
    pub attention: bool,
    pub visible: bool,
    pub elsewhere: bool,
}

#[derive(Default)]
struct Desktop {
    x11: Vec<Window>,
    wayland: Vec<Window>,
}

impl Desktop {
    fn all(&self) -> impl Iterator<Item=&Window> + Clone {
        self.x11.iter().chain(&self.wayland)
    }

    fn fullscreen(&self, monitor: Rect) -> bool {
        // A foreground app on another output does not bring a panel back
        // over a movie. A normal window on this output does.
        let on_screen = |w: &&Window| w.visible && w.rect.or(w.output).is_some_and(|r| meets(r, monitor));
        let mut here = self.all().filter(on_screen);
        if let Some(active) = here.clone().find(|w| w.active) {
            return active.fullscreen && active.rect.is_some_and(|r| r.covers(&monitor));
        }
        here.any(|w| w.fullscreen && w.rect.is_some_and(|r| r.covers(&monitor)))
    }
}

static DESKTOP: Mutex<Desktop> = Mutex::new(Desktop { x11: Vec::new(), wayland: Vec::new() });

pub(crate) fn publish(mut next: Vec<Window>, wayland: bool) {
    next.sort_unstable_by_key(|w| w.id);
    let monitors = system::cached_displays();
    let mut state = DESKTOP.lock().unwrap_or_else(|p| p.into_inner());
    let old = if wayland { &state.wayland } else { &state.x11 };
    if *old == next { return; }
    let attention = old.iter().filter(|w| w.attention).map(|w| w.id)
        .ne(next.iter().filter(|w| w.attention).map(|w| w.id));
    let before: Vec<_> = monitors.iter().map(|m| state.fullscreen(m.info.rect)).collect();
    // Moving a minimized window to another desktop changes the local list
    // even when the focused window and the global task list stay the same.
    let moved = next.iter().any(|w| {
        old.binary_search_by_key(&w.id, |p| p.id).is_ok_and(|i| {
            let p = &old[i];
            p.elsewhere != w.elsewhere || (monitors.len() > 1 && monitor(p.rect.or(p.output), &monitors) != monitor(w.rect.or(w.output), &monitors))
        })
    });
    if wayland { state.wayland = next; } else { state.x11 = next; }
    let mut events = Vec::new();
    for (m, was) in monitors.iter().zip(before) {
        let on = state.fullscreen(m.info.rect);
        if was != on {
            events.push(if m.primary { SystemEvent::Fullscreen(on) } else { SystemEvent::FullscreenHint });
        }
    }
    drop(state);
    for event in events { system::notify(event); }
    if moved { system::notify(SystemEvent::WindowChangedMonitor); }
    if attention { super::attention::changed(); }
    super::zoomwatch::changed();
}

pub(super) fn any(test: impl Fn(&Window) -> bool) -> bool {
    DESKTOP.lock().unwrap_or_else(|p| p.into_inner()).all().any(test)
}

pub(super) fn foreground() -> Option<Window> {
    DESKTOP.lock().unwrap_or_else(|p| p.into_inner()).all().find(|w| w.visible && w.active).copied()
}

pub(crate) fn window(id: isize) -> Option<Window> {
    DESKTOP.lock().unwrap_or_else(|p| p.into_inner()).all().find(|w| w.id == id).copied()
}

pub(super) fn fullscreen(monitor: Rect) -> bool {
    DESKTOP.lock().unwrap_or_else(|p| p.into_inner()).fullscreen(monitor)
}

fn monitor(rect: Option<Rect>, displays: &[super::monitors::Display]) -> Option<isize> {
    let rect = rect?;
    displays.iter().filter(|m| meets(m.info.rect, rect)).max_by_key(|m| {
        let r = m.info.rect;
        (i64::from(r.right.min(rect.right)) - i64::from(r.left.max(rect.left)))
            * (i64::from(r.bottom.min(rect.bottom)) - i64::from(r.top.max(rect.top)))
    }).map(|m| m.info.handle)
}

pub(super) fn monitor_of(id: isize) -> Option<isize> {
    let displays = system::cached_displays();
    let state = DESKTOP.lock().unwrap_or_else(|p| p.into_inner());
    let w = state.all().find(|w| w.id == id)?;
    monitor(w.rect.or(w.output), &displays)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_game_only_hides_its_output_and_yields_to_a_window_on_top() {
        let left = Rect::new(-1280, 0, 0, 720);
        let right = Rect::new(0, 0, 1920, 1080);
        let movie = Window { id: 1, rect: Some(left), output: None, maximized: false, fullscreen: true, active: false, attention: false, visible: true, elsewhere: false };
        let editor = Window { id: 2, rect: Some(right), active: true, fullscreen: false, maximized: true, ..movie };
        let mut desk = Desktop { x11: vec![movie], wayland: vec![editor] };
        assert!(desk.fullscreen(left));
        assert!(!desk.fullscreen(right));
        desk.wayland[0].rect = None;
        desk.wayland[0].output = Some(left);
        assert!(!desk.fullscreen(left));
        desk.wayland[0].rect = Some(Rect::new(-600, 10, -10, 700));
        assert!(!desk.fullscreen(left));
        desk.wayland[0].visible = false;
        assert!(desk.fullscreen(left));
        desk.x11[0].visible = false;
        assert!(!desk.fullscreen(left));
    }

    #[test]
    fn a_straddling_window_belongs_to_the_larger_part() {
        use super::super::{monitors::Display, system::MonitorInfo};
        let display = |x| {
            let rect = Rect::new(x, 0, x + 1000, 700);
            Display { name: x.to_string(), primary: x == 0, info: MonitorInfo { rect, work: rect, dpi: 96, handle: x as isize } }
        };
        let monitors = [display(-1000), display(0)];
        assert_eq!(monitor(Some(Rect::new(-900, 1, 25, 699)), &monitors), Some(-1000));
        assert_eq!(monitor(Some(Rect::new(-100, 1, 800, 699)), &monitors), Some(0));
        assert_eq!(monitor(None, &monitors), None);
    }
}
