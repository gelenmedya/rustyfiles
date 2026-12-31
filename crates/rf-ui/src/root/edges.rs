//! The bands along a window's edges that resize it, for a window that has no resize border of its own.

use gpui::{
    Bounds, CursorStyle, Div, InteractiveElement, MouseButton, ParentElement, Pixels, Point,
    ResizeEdge, Styled, Tiling, Window, canvas, div, point,
};
use crate::tokens::RESIZE;

// A line for each free side and a point for each free corner. Expand them
// equally in both directions so the cursor and the click use the same band.
pub(super) fn handles(bounds: Bounds<Pixels>, tiled: Tiling) -> [Option<(ResizeEdge, Bounds<Pixels>)>; 8] {
    use ResizeEdge::*;
    let tl = bounds.origin;
    let tr = point(bounds.right(), bounds.top());
    let bl = point(bounds.left(), bounds.bottom());
    let br = point(bounds.right(), bounds.bottom());
    let band = |edge, start, end| (edge, Bounds::from_corners(start, end).dilate(RESIZE));
    [
        (!tiled.top).then(|| band(Top, tl, tr)),
        (!tiled.bottom).then(|| band(Bottom, bl, br)),
        (!tiled.left).then(|| band(Left, tl, bl)),
        (!tiled.right).then(|| band(Right, tr, br)),
        (!tiled.top && !tiled.left).then(|| band(TopLeft, tl, tl)),
        (!tiled.top && !tiled.right).then(|| band(TopRight, tr, tr)),
        (!tiled.bottom && !tiled.left).then(|| band(BottomLeft, bl, bl)),
        (!tiled.bottom && !tiled.right).then(|| band(BottomRight, br, br)),
    ]
}

fn cursor(edge: ResizeEdge) -> CursorStyle {
    use ResizeEdge::*;
    match edge {
        Left | Right => CursorStyle::ResizeLeftRight,
        Top | Bottom => CursorStyle::ResizeUpDown,
        TopLeft | BottomRight => CursorStyle::ResizeUpLeftDownRight,
        TopRight | BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}

/// Gives `root` the handles of `frame`: the cursor over them, and a press that resizes the window.
pub(super) fn resizable(root: Div, frame: Bounds<Pixels>, tiled: Tiling) -> Div {
    let cursors = canvas(move |_, window, _| {
        handles(frame, tiled).map(|zone| zone.map(|(edge, rect)| {
            (cursor(edge), window.insert_hitbox(rect, Default::default()))
        }))
    }, |_, hits, window, _| {
        for (style, hit) in hits.into_iter().flatten() {
            window.set_cursor_style(style, &hit);
        }
    }).absolute().inset_0();
    root.child(cursors).on_mouse_down(MouseButton::Left, move |event, window, cx| {
        // Corners take precedence over both of their sides.
        if let Some((edge, _)) = handles(frame, tiled).into_iter().rev().flatten().find(|(_, r)| r.contains(&event.position)) {
            cx.stop_active_drag(window);
            cx.stop_propagation();
            window.start_window_resize(edge);
        }
    })
}

/// The last child of the root of a resizable `WindowKind::PopUp`: GPUI makes that kind of window without a resize border, whatever
/// `is_resizable` says (issue 7765). The handles are all inside the window, because a press outside it goes to the window behind.
pub fn resize_edges(window: &Window) -> Div {
    let whole = Bounds::new(Point::default(), window.viewport_size());
    resizable(div().absolute().inset_0(), whole.inset(RESIZE), Tiling::default())
}
