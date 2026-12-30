//! An urgent application can wake an auto-hidden dock (#4875).
use std::sync::{Mutex, atomic::{AtomicBool, Ordering}};

static WATCH: Mutex<Option<Box<dyn Fn() + Send + Sync>>> = Mutex::new(None);
static IGNORED: AtomicBool = AtomicBool::new(false);

pub fn start(changed: impl Fn() + Send + Sync + 'static) {
    *WATCH.lock().unwrap_or_else(|p| p.into_inner()) = Some(Box::new(changed));
}

pub(super) fn changed() {
    if let Some(f) = WATCH.lock().unwrap_or_else(|p| p.into_inner()).as_ref() { f(); }
}

pub fn wants(hwnd: isize) -> bool {
    !IGNORED.load(Ordering::Relaxed) && super::placement::any(|w| w.id == hwnd && w.attention && !w.active)
}

pub fn any_wanting() -> bool {
    !IGNORED.load(Ordering::Relaxed) && super::placement::any(|w| w.attention && !w.active)
}

pub fn set_ignored(on: bool) {
    if IGNORED.swap(on, Ordering::Relaxed) != on { changed(); }
}
