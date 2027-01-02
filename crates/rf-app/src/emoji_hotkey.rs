//! The emoji panel's own shortcut, beside Win+. and Win+; (none until one is recorded). Wired like `usb_hotkey.rs`.

use std::sync::Mutex;

use gpui::*;

use crate::settings::Settings;

/// The shortcut editor records into this shortcut under this name (keymap_editor).
pub const CAPTURE_ACTION: &str = "@emoji-panel";

static HELD: Mutex<Option<Option<String>>> = Mutex::new(None);

pub fn sync(s: &Settings) {
    if !crate::quick_search::hotkey_owner() {
        return;
    }
    let want = Some(s.emoji_hotkey_keys.clone()).filter(|k| !k.trim().is_empty());
    let mut held = HELD.lock().unwrap();
    if held.as_ref() == Some(&want) {
        return;
    }
    match rf_win::hotkey::set_fourth(want.as_deref()) {
        Ok(()) => *held = Some(want),
        Err(e) => log::warn!("emoji panel hotkey {want:?}: {e:?}"),
    }
}

pub fn resync(cx: &App) {
    *HELD.lock().unwrap() = None;
    sync(cx.global::<Settings>());
}

pub fn release_for_capture() {
    if !crate::quick_search::hotkey_owner() {
        return;
    }
    let _ = rf_win::hotkey::set_fourth(None);
    *HELD.lock().unwrap() = Some(None);
}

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
            cx.update(crate::shell::keylayer::open_emoji_panel);
        }
    })
    .detach();
    sync(cx.global::<Settings>());
}
