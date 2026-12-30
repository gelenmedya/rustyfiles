//! LauncherEntry counts follow the app's desktop ID across monitors and pins.
use futures::StreamExt;
use gpui::*;
use rf_win::dock::launcher_counts::{self, Counts};

struct Feed {
    counts: Counts,
    _pump: Task<()>,
}

impl Global for Feed {}

fn repaint(cx: &mut App) {
    for (_, middle) in super::host::middle_islands(cx) {
        middle.update(cx, |_, cx| cx.notify());
    }
    for left in super::host::left_islands(cx) {
        left.update(cx, |_, cx| cx.notify());
    }
}

pub(super) fn set_enabled(enabled: bool, cx: &mut App) {
    if enabled == cx.has_global::<Feed>() { return; }
    if !enabled {
        let feed = cx.remove_global::<Feed>();
        if !feed.counts.is_empty() { repaint(cx); }
        return;
    }
    // One wake-up is enough for any number of changes before the frame.
    // Dropping the task also closes the bus subscription (#4875).
    let (mut tx, mut rx) = futures::channel::mpsc::channel(1);
    let start = cx.background_executor().spawn(async move {
        launcher_counts::subscribe(move || { let _ = tx.try_send(()); })
    });
    let pump = cx.spawn(async move |cx| {
        let Ok(watch) = start.await else { return };
        while rx.next().await.is_some() {
            while rx.try_recv().is_ok() {}
            let counts = watch.counts();
            cx.update(|cx| {
                if let Some(feed) = cx.try_global::<Feed>() && feed.counts != counts {
                    cx.global_mut::<Feed>().counts = counts;
                    repaint(cx);
                }
            });
        }
        cx.update(|cx| {
            if cx.has_global::<Feed>() {
                cx.global_mut::<Feed>().counts.clear();
                repaint(cx);
            }
        });
    });
    cx.set_global(Feed { counts: Counts::new(), _pump: pump });
}

pub(super) fn badge(key: &str, icon: f32, cx: &App) -> Option<Div> {
    let count = *cx.try_global::<Feed>()?.counts.get(key)?;
    let label = if count >= 100 { "99+".to_string() } else { count.to_string() };
    let height = (icon * 0.43).max(11.);
    let width = height * match label.len() { 1 => 1., 2 => 1.35, _ => 1.74 };
    Some(div().absolute().top(px(-1.)).right(px(-1.)).w(px(width)).h(px(height))
        .flex().items_center().justify_center().rounded_full().bg(rgb(0xc42239))
        .border_1().border_color(gpui::hsla(0., 0., 1., 0.9))
        .text_size(px(height * 0.65)).line_height(px(height)).font_weight(FontWeight::BOLD)
        .text_color(rgb(0xffffff)).child(label))
}
