//! Corner click targets on Linux: no window tracking or taskbar hiding in stage 1, so no corner windows exist.

use super::layout::{DockEdge, Rect, edge_axes, edge_axes_back, px};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Corner {
    /// Bottom left.
    Start,
    /// Bottom right.
    Desktop,
}

/// Whether the corners are ours. Off on Linux in stage 1.
pub fn wanted(_taskbar_hidden: bool, _fullscreen: bool) -> bool {
    false
}

/// Registers the handler of a corner click. No-op on Linux.
pub fn on_click(_handler: impl Fn(u32, Corner) + Send + 'static) {}

/// Whether the point is on the corner of that monitor. None on Linux.
pub fn hit(_mon: u32, _corner: Corner, _x: i32, _y: i32) -> bool {
    false
}

/// A side of the corner's square, logical px.
pub const ZONE: f32 = 6.0;

/// The corner's square on `monitor` (device px, screen coordinates). `scale` is the monitor's DPI scale, not the Dock's size.
/// The corners lie at the two ends of the Dock's edge. Pure.
pub fn zone(monitor: Rect, scale: f32, corner: Corner, edge: DockEdge) -> Rect {
    let s = px(ZONE, scale).max(2);
    let edge = if edge == DockEdge::Right { DockEdge::Bottom } else { edge };
    let m = edge_axes(monitor, edge);
    let x = match corner {
        Corner::Start => m.left,
        Corner::Desktop => m.right - s,
    };
    edge_axes_back(Rect::from_xywh(x, m.bottom - s, s, s), edge)
}

/// The room between the "Show desktop" strip and the screen's corner: from the end of the right island's glass to the monitor's edge,
/// and from the glass's top to the edge the dock stands at. None when the glass reaches the edge. Pure.
pub fn beside_strip(glass: Rect, monitor: Rect, edge: DockEdge) -> Option<Rect> {
    let (glass, monitor) = (edge_axes(glass, edge), edge_axes(monitor, edge));
    let room = Rect::new(glass.right, glass.top, monitor.right, monitor.bottom);
    (room.width() > 0 && room.height() > 0).then(|| edge_axes_back(room, edge))
}

/// The corners of one monitor that are wanted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Want {
    /// The dock's (its monitor's) id.
    pub mon: u32,
    pub monitor: Rect,
    /// The monitor's DPI scale.
    pub scale: f32,
    /// The edge the Dock stands at.
    pub edge: DockEdge,
    /// The room beside the "Show desktop" strip, in place of the small corner square.
    pub strip: Option<Rect>,
}

/// Makes the corner windows match `want`. No-op on Linux.
pub fn sync(_want: &[Want]) {}

/// Removes all corner windows. No-op on Linux.
pub fn clear() {}

/// Puts the corner windows above the backdrop bar. No-op on Linux.
pub fn stay_above(_band: isize) {}
