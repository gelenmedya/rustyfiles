//! What the dock keeps of the notification list while the bell's panel is CLOSED: a count, nothing else (for the bell's badge).
//!
//! The Dock checks the count at startup and after a burst of banners or changes to the Windows notification folder.
//! When the panel closes it reports the count. The Dock keeps no notification text after counting.
//!
//! While the panel is open the folder's changes are not read at all ([`panel_open`]): the panel polls the list itself.
//!
//! Everything starts only with the setting "rustyfiles bildirim panelini kullan" (`dock_own_notifications`, on by default); switched
//! off, the worker and the folder watch end and the bell shows no badge (it opens Windows' own centre as before).

use futures::StreamExt;
use gpui::*;
use rf_win::toasts::hint::{Dot, DotCount};
use rf_win::toasts::{self, Access};

use super::right::RightIsland;

pub struct NotifState {
    pub access: Access,
    pub count: usize,
    /// Unique `(app_id, display_name)` pairs (lowercased, trimmed) with active visible notifications.
    pub apps: Vec<(String, String)>,
    dot: Option<Dot>,
    /// The bell's panel is open (it reads the list itself, so the worker's hint reads are paused).
    panel_open: bool,
    right: Entity<RightIsland>,
    /// The channel the worker's thread tells through (kept so that a worker started later uses the same task).
    tx: futures::channel::mpsc::UnboundedSender<DotCount>,
}

impl Global for NotifState {}

/// Sets the state up (nothing runs yet): called once, when the right island exists.
pub fn init(right: Entity<RightIsland>, cx: &mut App) {
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<DotCount>();
    cx.set_global(NotifState { access: Access::NotAsked, count: 0, apps: Vec::new(), dot: None, panel_open: false, right, tx });
    cx.spawn(async move |cx| {
        while let Some(c) = rx.next().await {
            cx.update(|cx| apply(c, cx));
        }
    })
    .detach();
    sync(cx);
}

fn apply(c: DotCount, cx: &mut App) {
    if !cx.has_global::<NotifState>() {
        return;
    }
    let right = {
        let s = cx.global_mut::<NotifState>();
        // (a count that arrives after the setting went off is not shown)
        if s.dot.is_none() || (s.access == c.access && s.count == c.count && s.apps == c.apps) {
            return;
        }
        s.access = c.access;
        s.count = c.count;
        s.apps = c.apps;
        s.right.clone()
    };
    redraw_bells(right, cx);
    redraw_middles(cx);
}

/// Every dock's bell draws again (the badge is read from here by the right island of each monitor's dock, not only by the home one's).
fn redraw_bells(home: Entity<RightIsland>, cx: &mut App) {
    let id = home.entity_id();
    home.update(cx, |_, cx| cx.notify());
    for other in super::host::right_islands(cx) {
        if other.entity_id() != id {
            other.update(cx, |_, cx| cx.notify());
        }
    }
}

/// Every dock's middle island draws again so toast notification dots update promptly.
fn redraw_middles(cx: &mut App) {
    for (_, middle) in super::host::middle_islands(cx) {
        middle.update(cx, |_, cx| cx.notify());
    }
}

/// Starts or stops the worker to match the setting.
pub fn sync(cx: &mut App) {
    if !cx.has_global::<NotifState>() {
        return;
    }
    let on = cx.try_global::<crate::settings::Settings>().is_none_or(|s| s.dock_own_notifications);
    let running = cx.global::<NotifState>().dot.is_some();
    if on == running {
        return;
    }
    if on {
        let tx = cx.global::<NotifState>().tx.clone();
        let dot = toasts::hint::start(move |c| {
            let _ = tx.unbounded_send(c);
        });
        log::debug!("notifications: the badge's count is followed (the folder is watched: {})", dot.hinted());
        let s = cx.global_mut::<NotifState>();
        // (switched on while the panel is open: the worker starts paused)
        dot.pause(s.panel_open);
        s.dot = Some(dot);
    } else {
        let right = {
            let s = cx.global_mut::<NotifState>();
            s.dot = None;
            s.count = 0;
            s.apps.clear();
            s.right.clone()
        };
        redraw_bells(right, cx);
        redraw_middles(cx);
    }
}

/// The bell's panel opened or went away. While it is open the worker reads nothing for the folder's changes (the panel polls the list
/// every 2 s); when it goes away the worker makes one read for what changed meanwhile.
pub fn panel_open(open: bool, cx: &mut App) {
    if !cx.has_global::<NotifState>() {
        return;
    }
    let s = cx.global_mut::<NotifState>();
    s.panel_open = open;
    if let Some(dot) = s.dot.as_ref() {
        dot.pause(open);
    }
}

/// The number on the bell's badge (issue 1953): the count of notifications, while the badge is worn.
pub fn badge(cx: &App) -> Option<usize> {
    cx.try_global::<NotifState>().filter(|s| s.dot.is_some() && toasts::dot_visible(s.access, s.count)).map(|s| s.count)
}

fn is_generic_stem(stem: &str) -> bool {
    matches!(
        stem,
        "app" | "win" | "pro" | "dev" | "run" | "bin" | "main" | "client" | "launcher" | "updater" | "helper" | "host" | "gui" | "service" | "setup" | "start"
    )
}

fn has_token(haystack: &str, needle: &str) -> bool {
    haystack
        .split(|c: char| !c.is_alphanumeric())
        .any(|tok| !tok.is_empty() && tok == needle)
}

/// Pure match between a dock app's `(key, name)` and active toast `(aumid, display_name)` pairs.
pub fn matches_app_toast(app_key: &str, app_name: &str, apps: &[(String, String)]) -> bool {
    let key = app_key.trim().to_ascii_lowercase();
    let name = app_name.trim().to_ascii_lowercase();
    let exe_stem = if key.contains('\\') || key.contains('/') || key.ends_with(".exe") {
        key.rsplit(['\\', '/']).next().unwrap_or(key.as_str()).trim_end_matches(".exe")
    } else {
        ""
    };
    let stem_ok = exe_stem.chars().count() >= 3 && !is_generic_stem(exe_stem);
    let name_len = name.chars().count();
    apps.iter().any(|(aumid, display)| {
        let aumid_hit = !aumid.is_empty()
            && (aumid == &key
                || (stem_ok && (aumid == exe_stem || has_token(aumid, exe_stem))));
        let display_len = display.chars().count();
        let name_hit = !display.is_empty()
            && !name.is_empty()
            && (display == &name
                || (name_len >= 3 && display.contains(&name))
                || (display_len >= 3 && name.contains(display.as_str())));
        aumid_hit || name_hit
    })
}

/// Whether the given dock app currently has an active visible Windows toast notification.
pub fn app_has_toast(app_key: &str, app_name: &str, cx: &App) -> bool {
    if cx.try_global::<crate::settings::Settings>().is_some_and(|s| s.dock_ignore_attention) {
        return false;
    }
    let Some(s) = cx.try_global::<NotifState>() else { return false };
    if s.dot.is_none() || s.count == 0 {
        return false;
    }
    matches_app_toast(app_key, app_name, &s.apps)
}

/// The open panel found this: the badge follows at once, and the worker takes it as the count.
pub fn told_by_panel(access: Access, count: usize, apps: Vec<(String, String)>, cx: &mut App) {
    if !cx.has_global::<NotifState>() {
        return;
    }
    let c = DotCount { access, count, apps };
    if let Some(dot) = cx.global::<NotifState>().dot.as_ref() {
        dot.set(c.clone());
    }
    apply(c, cx);
}

/// The last count (for the panel's first guess at its height before the list has been read).
pub fn last_count(cx: &App) -> usize {
    cx.try_global::<NotifState>().map_or(0, |s| s.count)
}

#[cfg(test)]
mod tests {
    use super::matches_app_toast;

    #[test]
    fn matches_toast_by_exe_stem_aumid_and_display_name() {
        let apps = vec![
            ("com.vng.zalo".to_string(), "zalo".to_string()),
            ("telegram.telegramdesktop".to_string(), "telegram desktop".to_string()),
        ];
        assert!(matches_app_toast(r"C:\Users\ZU\AppData\Local\Programs\Zalo\Zalo.exe", "Zalo", &apps));
        assert!(matches_app_toast("com.vng.zalo", "", &apps));
        assert!(matches_app_toast("unknown.app", "Telegram", &apps));
        assert!(!matches_app_toast(r"C:\Windows\notepad.exe", "Notepad", &apps));
        // Short strings (< 3 chars) must not trigger loose substring matches.
        let short = vec![("ab".to_string(), "ai".to_string()), ("từ".to_string(), "từ".to_string())];
        assert!(!matches_app_toast(r"C:\Apps\tablet.exe", "Mail", &short));
        assert!(!matches_app_toast(r"C:\Apps\foo.exe", "từ điển", &short));
        // Short or generic AUMIDs/stems must not match unrelated apps via path substrings.
        let generic = vec![
            ("app".to_string(), "other".to_string()),
            ("win".to_string(), "other".to_string()),
            ("pro".to_string(), "other".to_string()),
            ("vendor.suite!app".to_string(), "other".to_string()),
        ];
        assert!(!matches_app_toast(r"C:\Users\ZU\AppData\Local\Programs\Foo\Foo.exe", "Foo", &generic));
        assert!(!matches_app_toast(r"C:\Windows\System32\app.exe", "MyApp", &generic));
        // Word-boundary token match works for real packaged/exe apps.
        let electron = vec![("com.squirrel.discord.discord".to_string(), "".to_string())];
        assert!(matches_app_toast(r"C:\Users\ZU\AppData\Local\Discord\Discord.exe", "Discord", &electron));
    }
}
