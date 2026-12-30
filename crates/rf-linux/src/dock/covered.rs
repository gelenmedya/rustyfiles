//! Auto-hide takes the visible part of each island into account (#4875).

use super::layout::Rect;

/// Whether two rectangles share any area.
pub fn meets(a: Rect, b: Rect) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

pub fn window_over(areas: &[Rect]) -> bool {
    super::placement::any(|w| w.visible && w.rect.is_some_and(|rect| areas.iter().any(|&a| meets(rect, a))))
}
