//! QuickSearch: the search that typing in a folder opens (`Settings::type_to_hypersearch`). A small card in the lower right corner of that
//! window, the text at the bottom and the files above it. WHY not the ordinary window: it opens in the middle of the screen, over the
//! very names the arrows walk through in the folder, and it lists programs, settings and the web, which nobody types a file's
//! name for. The place and the order are Listary's, which its users know (discussion 1224).

use rf_ui::v_flex;
use gpui::*;

use super::bar_look;
use crate::theme::Palette;

/// The transparent band around the card, for its shadow.
pub const MARGIN: f32 = 24.;
pub const FIELD_H: f32 = 40.;
pub const ROW_H: f32 = 28.;
/// A row with its folder under the name.
pub const TALL_ROW_H: f32 = 40.;
pub const ICON: f32 = 18.;
const RADIUS: f32 = 8.;
const WIDTH: f32 = 420.;
const HEIGHT: f32 = 420.;
/// From the folder window's right edge, and from its lower one (over the status bar).
const RIGHT: f32 = 16.;
const BOTTOM: f32 = 44.;

/// The card at its tallest (x, y, w, h, logical px) in the window it was typed in. A small window gives it less room, down to a size
/// that still shows a few rows.
pub fn place([left, top, w, h]: [f32; 4]) -> [f32; 4] {
    let (cw, ch) = (WIDTH.min(w - 2. * RIGHT).max(260.), HEIGHT.min(h - 3. * BOTTOM).max(200.));
    [left + w - RIGHT - cw, top + h - BOTTOM - ch, cw, ch]
}

pub fn card(p: &Palette, content: AnyElement) -> Div {
    v_flex().w_full().overflow_hidden().bg(bar_look::fill(p)).border_1().border_color(p.border).rounded(px(RADIUS)).shadow(bar_look::shadow()).child(content)
}

#[cfg(test)]
mod tests {
    use super::place;

    #[test]
    fn the_card_stands_in_the_lower_right_corner_of_its_window() {
        assert_eq!(place([100., 50., 1200., 800.]), [864., 386., 420., 420.]);
        // a small window: less, and not over the edges
        let [x, y, w, h] = place([0., 0., 400., 400.]);
        assert!(x >= 0. && y >= 0. && x + w <= 400. && y + h <= 400.);
    }
}
