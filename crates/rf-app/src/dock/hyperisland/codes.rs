//! Login codes (`dock_login_codes`): a new notification with a verification code in it puts the code into HyperIsland, and a click
//! copies it. What counts as a code is `rf_win::toasts::codes`.
//!
//! The reader is the bell panel's (`toasts::listener::watch`): it waits on Windows' notification folder and reads the list after a
//! change. It looks through the texts on its own thread; only a code and the program's name leave it, and neither is ever logged.

use std::collections::HashSet;
use std::time::Duration;

use futures::StreamExt as _;
use gpui::*;
use rf_win::dock::hyperisland::Activity;
use rf_win::toasts::{Toast, codes, listener};

use super::Event;

/// How often the reader looks whether Windows' permission has been given meanwhile (and the list, where the folder cannot be watched).
const LOOK_AGAIN: Duration = Duration::from_secs(60);
/// An older notification is no news (seconds): its code has most likely been used.
const FRESH_S: i64 = 180;

struct Codes {
    _watch: listener::Watch,
    _pump: Task<()>,
}

impl Global for Codes {}

/// Starts or stops the reader to match the setting (HyperIsland off: stopped).
pub(super) fn sync(cx: &mut App) {
    let on = cx.has_global::<super::Hyper>() && cx.try_global::<crate::settings::Settings>().is_some_and(|s| s.dock_login_codes);
    if on == cx.has_global::<Codes>() {
        return;
    }
    if !on {
        cx.remove_global::<Codes>();
        return;
    }
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<Activity>();
    let seen = std::sync::Mutex::new(None::<HashSet<u32>>);
    let watch = listener::watch(LOOK_AGAIN, move |snap| {
        if !snap.access.may_read() {
            return;
        }
        let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
        let news = news(&mut seen, &snap.toasts, rf_win::toasts::now_unix());
        if let Some((code, app)) = news {
            let _ = tx.unbounded_send(Activity::Code { code, app, copied: false });
        }
    });
    let pump = cx.spawn(async move |cx| {
        while let Some(a) = rx.next().await {
            cx.update(|cx| super::apply(Event::Push(a), cx));
        }
    });
    cx.set_global(Codes { _watch: watch, _pump: pump });
}

/// The code of the newest notification that is new since the last reading, with its program's name. The first reading only says what
/// is there already. Pure.
fn news(seen: &mut Option<HashSet<u32>>, toasts: &[Toast], now: i64) -> Option<(String, String)> {
    let ids = toasts.iter().map(|t| t.id).collect();
    let before = seen.replace(ids)?;
    // (0: Windows did not say when it came)
    let mut new: Vec<&Toast> = toasts.iter().filter(|t| !before.contains(&t.id) && (t.created == 0 || now - t.created <= FRESH_S)).collect();
    new.sort_by_key(|t| std::cmp::Reverse((t.created, t.id)));
    new.iter().find_map(|t| Some((codes::find(&t.title, &t.body)?, t.app.clone())))
}

/// The click on a code. The copy is marked so that Windows' clipboard history (Win+V) and ours leave it out: it would stay there long
/// after the island has put the code away. Written on the clipboard's thread; the island says "copied" once it is.
pub(super) fn copy(code: String, app: String, cx: &mut App) {
    let (tx, rx) = futures::channel::oneshot::channel();
    let text = code.clone();
    rf_win::sta::run_clipboard(move |owner| {
        let _ = tx.send(rf_win::cliphist::paste::copy_private(owner, &text));
    });
    cx.spawn(async move |cx| match rx.await {
        Ok(Ok(())) => cx.update(|cx| super::apply(Event::Push(Activity::Code { code, app, copied: true }), cx)),
        Ok(Err(e)) => log::warn!("login codes: not copied: {e}"),
        Err(_) => {}
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::{Toast, news};

    fn toast(id: u32, body: &str, created: i64) -> Toast {
        Toast { id, app_id: String::new(), app: format!("app{id}"), title: String::new(), body: body.into(), created }
    }

    #[test]
    fn only_a_notification_that_just_came_gives_its_code() {
        let mut seen = None;
        let old = toast(1, "Your code is 111111", 1000);
        assert_eq!(news(&mut seen, std::slice::from_ref(&old), 1000), None, "there before the reader");
        let new = toast(2, "Your code is 222222", 1010);
        assert_eq!(news(&mut seen, &[old.clone(), new.clone()], 1011), Some(("222222".into(), "app2".into())));
        assert_eq!(news(&mut seen, &[old.clone(), new.clone()], 1012), None, "told once");
        assert_eq!(news(&mut seen, &[old.clone(), toast(3, "Your code is 333333", 1000)], 2000), None, "it came long ago");
        assert_eq!(news(&mut seen, &[toast(4, "Your code is 444444", 2000), toast(5, "Your code is 555555", 2001), toast(6, "Hello", 2002)], 2002).unwrap().0, "555555", "the newest that has one");
    }
}
