//! The global shortcut for the text of a part of the screen (Win+Shift+T): the snip's overlay opens with "Metin" on, and
//! the text in the area drawn goes to the clipboard. It is always the built-in snip, also with the HyperSnip add-on installed: the
//! add-on is started for pictures and has no argument for text. Wired as the USB stop shortcut is (`usb_hotkey.rs`).

use std::sync::Mutex;

use gpui::*;

use crate::settings::Settings;

/// The shortcut editor records into this shortcut under this name (keymap_editor).
pub const CAPTURE_ACTION: &str = "@snip-text";

/// The shortcut held now (None: none) and whether registering it failed.
static HELD: Mutex<Option<(Option<String>, Option<rf_win::hotkey::HotkeyError>)>> = Mutex::new(None);

/// Settings applied: holds the configured shortcut (or none).
pub fn sync(s: &Settings) {
    if !crate::quick_search::hotkey_owner() {
        return;
    }
    let want = s.snip_text_hotkey.then(|| s.snip_text_keys.clone()).filter(|k| !k.trim().is_empty());
    let mut held = HELD.lock().unwrap();
    // (a shortcut another app held is tried again: that app may have let it go)
    if held.as_ref().is_some_and(|(k, e)| *k == want && e.is_none()) {
        return;
    }
    let r = rf_win::hotkey::set_fourth(want.as_deref());
    if let Err(e) = &r {
        log::warn!("snip: the shortcut for text {want:?}: {e:?}");
    }
    *held = Some((want, r.err()));
}

/// The shortcut changed or its recording was given up: register it again whatever was held.
pub fn resync(cx: &App) {
    *HELD.lock().unwrap() = None;
    sync(cx.global::<Settings>());
}

/// The shortcut editor is recording: the old shortcut must not swallow the keys.
pub fn release_for_capture() {
    if !crate::quick_search::hotkey_owner() {
        return;
    }
    let _ = rf_win::hotkey::set_fourth(None);
    *HELD.lock().unwrap() = Some((None, None));
}

/// Why the configured shortcut does not work, if it doesn't.
pub fn problem() -> Option<rf_win::hotkey::HotkeyError> {
    HELD.lock().unwrap().as_ref().and_then(|(_, e)| e.clone())
}

/// Routes the presses to the app (call once at startup).
pub fn init(cx: &mut App) {
    if !crate::quick_search::hotkey_owner() {
        return;
    }
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
    rf_win::hotkey::set_fourth_handler(move || {
        let _ = tx.unbounded_send(());
    });
    cx.spawn(async move |cx| {
        use futures::StreamExt;
        while rx.next().await.is_some() {
            log::info!("snip: the shortcut for text was pressed");
            cx.update(super::start_text);
        }
    })
    .detach();
}
