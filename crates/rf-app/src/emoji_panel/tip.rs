//! The preview of a clipboard entry the list cuts short: a small window beside the pointer, or beside the panel when the keyboard
//! moved there. A window of its own, so that it can reach past the panel's edges; it never takes the keyboard or a click.

use gpui::*;
use rf_ui::tokens::{BORDER, radius, typography};
use rf_win::dock::panel;

use crate::clip_panel::Detail;
use crate::theme::Palette;

/// The most room a preview takes, and the padding around its content.
const MAX_W: f32 = 420.;
const MAX_H: f32 = 400.;
const PAD: f32 = 8.;
/// About the width of a latin letter; a wide character counts as two.
const LETTER: f32 = 7.5;

/// Where the preview may go, in screen pixels: right of `right` or else left of `left`; at `below`, or ending at `above` when
/// there is no room under it.
#[derive(Clone, Copy)]
pub(super) struct Spot {
    pub right: i32,
    pub left: i32,
    pub below: i32,
    pub above: i32,
}

/// The preview's top left corner. Pure.
fn place(spot: Spot, w: i32, h: i32, work: (i32, i32, i32, i32)) -> (i32, i32) {
    let x = if spot.right + w <= work.2 { spot.right } else { spot.left - w };
    let y = if spot.below + h <= work.3 { spot.below } else { spot.above - h };
    (x.min(work.2 - w).max(work.0), y.min(work.3 - h).max(work.1))
}

/// The room a text needs, in logical pixels. Pure.
fn text_size(text: &str, line_h: f32) -> (f32, f32) {
    let per_line = ((MAX_W - 2. * PAD) / LETTER) as usize;
    let widths: Vec<usize> = text.lines().map(|l| l.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()).collect();
    let lines: usize = widths.iter().map(|w| w.div_ceil(per_line).max(1)).sum();
    let widest = widths.iter().copied().max().unwrap_or(0).min(per_line);
    let w = (widest as f32 * LETTER + 2. * PAD + 8.).clamp(120., MAX_W);
    let h = (lines.max(1) as f32 * line_h + 2. * PAD + 2.).min(MAX_H);
    (w, h)
}

/// The height of `text` wrapped in a preview `width` wide, as [`View`] draws it.
fn text_height(text: &str, width: f32, window: &mut Window, cx: &App) -> f32 {
    let size = typography::BODY.size.to_pixels(window.rem_size());
    let mut style = window.text_style();
    style.font_family = cx.global::<rf_ui::Theme>().font_family.clone();
    style.font_size = size.into();
    let line_h = style.line_height_in_pixels(window.rem_size());
    let run = style.to_run(text.len());
    let wrap = px(width - 2. * PAD - 2.);
    let Ok(lines) = window.text_system().shape_text(text.to_owned().into(), size, &[run], Some(wrap), None) else { return MAX_H };
    let height: f32 = lines.iter().map(|l| f32::from(l.size(line_h).height)).sum();
    (height + 2. * PAD + 2.).min(MAX_H)
}

struct View {
    detail: Detail,
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let theme = cx.global::<rf_ui::Theme>();
        let root = div().size_full().overflow_hidden().p(px(PAD)).bg(theme.card).border(BORDER).border_color(theme.border)
            .rounded(radius::MEDIUM).font_family(theme.font_family.clone())
            .text_size(typography::BODY.size.to_pixels(window.rem_size())).text_color(p.text);
        match (&self.detail.picture, &self.detail.text) {
            (Some(picture), _) => root.child(img(picture.clone()).size_full().object_fit(ObjectFit::Contain)),
            (None, Some(text)) => root.child(div().w_full().child(text.clone())),
            (None, None) => root,
        }
    }
}

struct Tip {
    handle: WindowHandle<View>,
    hwnd: isize,
}
impl Global for Tip {}

fn window(cx: &mut App) -> Option<(WindowHandle<View>, isize)> {
    if let Some(t) = cx.try_global::<Tip>() {
        if panel::exists(t.hwnd) {
            return Some((t.handle, t.hwnd));
        }
        cx.remove_global::<Tip>();
    }
    let surface = crate::theme::popup(cx, false, false);
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(point(px(0.), px(0.)), size(px(MAX_W), px(MAX_H))))),
        titlebar: None,
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        inactive_frame_interval: None,
        window_background: surface.background(false),
        ..Default::default()
    };
    let handle = cx.open_window_sync(opts, |_, cx| cx.new(|_| View { detail: Detail::default() })).ok()?;
    let hwnd = handle.update(cx, |_, window, cx| {
        crate::theme::style_popup(window, cx, Palette::for_window(window).dark, false)
    }).ok()?;
    if hwnd == 0 || !rf_win::cliphist::make_no_activate(hwnd) || !rf_win::cliphist::make_click_through(hwnd) {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
        return None;
    }
    cx.set_global(Tip { handle, hwnd });
    Some((handle, hwnd))
}

pub(super) fn show(detail: Detail, spot: Spot, cx: &mut App) {
    let Some((scale, work)) = rf_win::cliphist::caret::monitor_at(spot.right, spot.below) else { return };
    let Some((handle, hwnd)) = window(cx) else { return };
    let rem = crate::settings::text_rem();
    let (w, h) = match (&detail.picture, &detail.text) {
        (Some(picture), _) => {
            let size = picture.size(0);
            let (pw, ph) = (size.width.0.max(1) as f32, size.height.0.max(1) as f32);
            let fit = ((MAX_W - 2. * PAD) / pw).min((MAX_H - 2. * PAD) / ph).min(1.);
            (pw * fit + 2. * PAD, ph * fit + 2. * PAD)
        }
        (None, Some(text)) => text_size(text, rem * 0.875 * 1.618),
        (None, None) => return,
    };
    // (a text's height is measured as it will wrap: the count of letters above is only good for the width)
    let h = match (&detail.picture, &detail.text) {
        (None, Some(text)) => handle.update(cx, |_, window, cx| text_height(text, w, window, cx)).unwrap_or(h),
        _ => h,
    };
    let (w, h) = ((w * scale).ceil() as i32, (h * scale).ceil() as i32);
    let (x, y) = place(spot, w, h, work);
    let _ = handle.update(cx, |v, _, cx| {
        v.detail = detail;
        cx.notify();
    });
    panel::show_at(hwnd, rf_win::dock::Rect { left: x, top: y, right: x + w, bottom: y + h });
}

pub(super) fn hide(cx: &mut App) {
    if let Some(t) = cx.try_global::<Tip>() {
        panel::hide(t.hwnd);
    }
}

#[cfg(test)]
mod tests {
    use super::{Spot, place, text_size};

    #[test]
    fn the_preview_flips_to_stay_on_the_screen() {
        let spot = Spot { right: 116, left: 84, below: 118, above: 88 };
        assert_eq!(place(spot, 200, 100, (0, 0, 1000, 800)), (116, 118));
        let corner = Spot { right: 990, left: 958, below: 790, above: 760 };
        assert_eq!(place(corner, 200, 100, (0, 0, 1000, 800)), (758, 660));
    }

    #[test]
    fn a_short_text_gets_a_small_window_and_a_long_one_is_capped() {
        let (w, h) = text_size("one\ntwo", 20.);
        assert!(w < 200. && h < 70.);
        let (w, h) = text_size(&"word ".repeat(2000), 20.);
        assert_eq!((w, h), (420., 400.));
    }
}
