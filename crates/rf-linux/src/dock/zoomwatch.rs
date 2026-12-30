//! Follow the task-list worker's placement changes without another window
//! enumeration or synchronous X11 calls from the thin dock (#4875).
use std::sync::{Arc, Mutex, Weak};
use super::{covered::meets, layout::{DockEdge, Rect}, placement, system};

type Callback = Mutex<Box<dyn Fn() + Send>>;
static WATCH: Mutex<Option<Weak<Callback>>> = Mutex::new(None);
static POINTER: Mutex<Option<(i32, i32, bool)>> = Mutex::new(None);

pub struct ZoomWatch {
    _watch: Arc<Callback>,
}

impl ZoomWatch {
    pub fn start(on_change: impl Fn() + Send + 'static) -> anyhow::Result<ZoomWatch> {
        let watch: Arc<Callback> = Arc::new(Mutex::new(Box::new(on_change)));
        *WATCH.lock().unwrap_or_else(|p| p.into_inner()) = Some(Arc::downgrade(&watch));
        Ok(ZoomWatch { _watch: watch })
    }
}

pub(super) fn changed() {
    let callback = WATCH.lock().unwrap_or_else(|p| p.into_inner()).as_ref().and_then(Weak::upgrade);
    if let Some(callback) = callback { callback.lock().unwrap_or_else(|p| p.into_inner())(); }
}

pub fn maximized_on(monitor: isize) -> bool {
    band_on_edge(monitor, None, DockEdge::Bottom).1
}

pub fn stands_on_band(monitor: isize, glass: Option<Rect>) -> bool {
    stands_on_edge(monitor, glass, DockEdge::Bottom)
}

pub fn stands_on_edge(monitor: isize, glass: Option<Rect>, position: DockEdge) -> bool {
    band_on_edge(monitor, glass, position).0
}

pub fn band_on_edge(monitor: isize, glass: Option<Rect>, position: DockEdge) -> (bool, bool) {
    let (on_band, zoomed, _) = band_on_edge_open(monitor, glass, position, false);
    (on_band, zoomed)
}

pub fn band_on_edge_open(monitor: isize, glass: Option<Rect>, _position: DockEdge, want_open: bool) -> (bool, bool, bool) {
    let Some(screen) = system::cached_displays().into_iter().find(|d| d.info.handle == monitor) else {
        return (false, false, false);
    };
    let on_monitor = |w: &placement::Window| w.visible && w.rect.or(w.output).is_some_and(|r| meets(r, screen.info.rect));
    let zoomed = placement::any(|w| on_monitor(w) && w.maximized && !w.fullscreen);
    let covered = glass.is_some_and(|g| placement::any(|w| on_monitor(w) && w.rect.is_some_and(|r| meets(r, g))));
    (zoomed || covered, zoomed, want_open && placement::any(on_monitor))
}

pub(crate) fn watches_pointer() -> bool {
    WATCH.lock().unwrap_or_else(|p| p.into_inner()).as_ref().is_some_and(|w| w.strong_count() > 0)
}

pub(crate) fn update_pointer(pos: Option<(i32, i32, bool)>) {
    *POINTER.lock().unwrap_or_else(|p| p.into_inner()) = pos;
}

pub fn pointer() -> Option<(i32, i32, bool)> {
    *POINTER.lock().unwrap_or_else(|p| p.into_inner())
}
