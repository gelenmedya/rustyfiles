//! The place the right island keeps free for other programs' taskbar widgets (issue 3863, `dock_taskbar_widgets`, off by default): at its
//! left end, before the tray icons, with the island's usual thin separator after it. The widgets themselves are other programs' windows;
//! `rf_win::dock::guests` finds them and shows them over this place. This file starts and stops it and works out how wide the place is.
//!
//! On the primary monitor's dock and while the dock stands at the bottom: a taskbar widget is a wide, low thing, and a dock at the side
//! is a narrow column. With the setting off nothing runs and the island is exactly what it was.

use futures::StreamExt;
use gpui::*;
use rf_win::dock::guests::{self, Guests, Seat};
use rf_win::dock::layout::{Rect, SEPARATOR_WIDTH, px as device_px, radius};
use rf_win::dock::tray_strip as ts;

use super::host::{self, Kind, MonId};
use super::plan;
use crate::settings::Settings;

/// The glass left free above and below the widgets, dock units: 40 of the island's 48 are theirs, the height Windows' taskbar has for
/// its buttons.
const LANE_PAD: f32 = 4.0;

struct Lane {
    guests: Guests,
    _watch: Task<()>,
}

impl Global for Lane {}

/// Whether the widgets are looked for: the setting is on and the tray host, whose window they are found in, runs.
fn wanted(setting: bool, tray_host: bool) -> bool {
    setting && tray_host
}

/// The settings were read, or the tray host started: starts or stops as they say. Cheap when nothing changed.
pub fn sync(cx: &mut App) {
    let want = wanted(cx.try_global::<Settings>().is_some_and(|s| s.dock_taskbar_widgets), crate::shell::trayhost::view(cx).is_some());
    if want == cx.has_global::<Lane>() {
        return;
    }
    if !want {
        // (the tray host's window stays: nobody has to wait for the widgets to be back in it)
        drop(cx.remove_global::<Lane>());
        return changed(cx);
    }
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
    let guests = match Guests::start(move || {
        let _ = tx.unbounded_send(());
    }) {
        Ok(g) => g,
        Err(e) => {
            log::warn!("dock: taskbar widgets are not shown: {e}");
            return;
        }
    };
    let watch = cx.spawn(async move |cx| {
        while rx.next().await.is_some() {
            while rx.try_recv().is_ok() {}
            cx.update(changed);
        }
    });
    cx.set_global(Lane { guests, _watch: watch });
}

/// The tray host is about to stop: the widgets go back into its window first.
pub fn stop(cx: &mut App) {
    if cx.has_global::<Lane>() {
        cx.remove_global::<Lane>().guests.finish();
        changed(cx);
    }
}

/// A widget came, went or changed its width: the island gets its new width, and the tray icons to the right of the lane new places.
fn changed(cx: &mut App) {
    if let Some(right) = host::right_island_on(MonId::HOME, cx) {
        right.update(cx, |v, cx| v.drives_changed(cx));
    }
    super::tray_strip::report_rects(cx);
}

/// How wide a lane the widgets (device px) get, dock units, without the separator: 0 when none fits. As much room as the tray strip may
/// take, and no more, so that no widget pushes the dock's apps off a narrow screen.
fn block(widths: &[i32], unit: f32, work_units: f32) -> f32 {
    let limit = device_px(ts::strip_limit(work_units), unit);
    guests::fitting(widths, device_px(plan::RIGHT_GAP, unit), limit).1 as f32 / unit
}

/// What the widgets need on this monitor's right island now, dock units, without the separator. 0: there is no lane.
pub fn block_on(mon: MonId, cx: &App) -> f32 {
    if !mon.is_home() || !cx.has_global::<Lane>() || host::vertical(cx) {
        return 0.0;
    }
    let (Some(unit), Some((_, work))) = (host::side_unit_on(mon, cx).filter(|u| *u > 0.0), host::home_work(cx)) else { return 0.0 };
    block(&guests::widths(), unit, work.width() as f32 / unit)
}

/// What a lane with this block adds to the island's width: the block and the separator between its gaps, as after the tray strip.
pub fn extra(block: f32) -> f32 {
    if block > 0.0 { block + 2.0 * plan::RIGHT_SEP_GAP + SEPARATOR_WIDTH } else { 0.0 }
}

/// The lane in the island's window, for a glass (device px, from the window's corner) as it is drawn now.
fn lane_rect(glass: Rect, block: f32, unit: f32) -> Rect {
    let pad = device_px(LANE_PAD, unit);
    // (rounded up: a lane a pixel short of its widgets would hide the last one)
    Rect::from_xywh(glass.left + device_px(plan::SIDE_PAD, unit), glass.top + pad, (block * unit).ceil() as i32, (glass.height() - 2 * pad).max(0))
}

/// The island is drawn with this lane now: the widgets are told where it is. Safe to call from a render (it only leaves a note for the
/// widgets' thread).
pub fn seat(block: f32, cx: &App) {
    if !cx.has_global::<Lane>() {
        return;
    }
    let mon = MonId::HOME;
    let seat = (block > 0.0)
        .then(|| {
            let unit = host::side_unit_on(mon, cx)?;
            let (_, island) = host::island_window_on(mon, Kind::Right, cx)?;
            let glass = host::current_glass_in_window_on(mon, Kind::Right, cx)?;
            Some(Seat { island, lane: lane_rect(glass, block, unit), gap: device_px(plan::RIGHT_GAP, unit), radius: device_px((radius() - LANE_PAD).max(0.0), unit) })
        })
        .flatten();
    guests::seat(seat);
}

#[cfg(test)]
mod tests {
    // (not `super::*`: GPUI's `test` would take the place of the usual one)
    use super::{Rect, Settings, block, device_px, extra, guests, lane_rect, plan, wanted};

    #[test]
    fn nothing_runs_without_the_setting_or_without_the_tray_host() {
        assert!(!Settings::default().dock_taskbar_widgets, "a new setting is off");
        assert!(wanted(true, true));
        assert!(!wanted(false, true) && !wanted(true, false) && !wanted(false, false));
    }

    #[test]
    fn no_widget_no_lane_and_the_island_keeps_its_width() {
        assert_eq!(extra(block(&[], 1.25, 1536.0)), 0.0);
        assert_eq!(extra(block(&[2000], 1.25, 1536.0)), 0.0, "one wider than the tray strip may be is not shown");
    }

    #[test]
    fn the_lane_holds_the_widgets_at_every_scale() {
        for unit in [0.75f32, 1.0, 1.25, 1.5, 1.75, 2.1] {
            // (Awqat Salaat's widget: 126 px at 100 %)
            let w = device_px(126.0, unit);
            for widths in [vec![w], vec![w, device_px(60.0, unit)]] {
                let b = block(&widths, unit, 1920.0);
                let glass = Rect::from_xywh(5, 6, 900, device_px(48.0, unit));
                let lane = lane_rect(glass, b, unit);
                let sizes: Vec<(i32, i32)> = widths.iter().map(|w| (*w, 0)).collect();
                let spots = guests::places(&sizes, lane, device_px(plan::RIGHT_GAP, unit));
                assert!(spots.iter().all(Option::is_some), "unit {unit}, {widths:?}: {lane:?}");
                let last = spots.last().unwrap().unwrap();
                let separator = glass.left + device_px(plan::SIDE_PAD + b + plan::RIGHT_SEP_GAP, unit);
                assert!(last.right < separator, "unit {unit}: the last widget ends before the separator");
                assert!(last.top > glass.top && last.bottom < glass.bottom, "unit {unit}: inside the glass");
            }
        }
    }

    #[test]
    fn a_narrow_screen_gives_the_widgets_no_more_than_the_tray_strip() {
        assert_eq!(block(&[126, 100], 1.0, 1920.0), 230.0);
        assert_eq!(block(&[126, 100], 1.0, 800.0), 126.0, "a quarter of 800: only the first");
        assert_eq!(block(&[126, 100], 1.0, 400.0), 0.0);
    }
}
