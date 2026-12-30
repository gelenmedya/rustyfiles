//! A Wayland popup must stay attached to the layer which opened it. On
//! X11 the full growth can cover another island on a narrow screen. In
//! both cases grow inside the popup with the controls in place (#4875).

use std::time::Instant;

use gpui::{App, Window};
use rf_win::dock::{grow, layout::{self, DockEdge, Rect}, panel::PanelId};

use super::{Kind, host};
use crate::settings::Settings;

pub(super) struct Motion {
    pub id: PanelId,
    clock: grow::Motion,
    since: Instant,
    speed: u8,
    edge: DockEdge,
    kind: Kind,
    island: (i32, i32),
}

impl Motion {
    pub fn begin(id: PanelId, kind: Kind, glass: Rect, scale: f32, cx: &App) -> Option<Self> {
        let settings = cx.try_global::<Settings>()?;
        if !settings.dock_start_grow {
            return None;
        }
        let mut clock = grow::Motion::closed();
        clock.open(0, crate::settings::animations());
        let logical = |n: i32| (n as f32 / scale.max(0.1)).round() as i32;
        Some(Self {
            id, kind, clock, since: Instant::now(),
            speed: crate::dock::plan::animation_speed(Some(settings)),
            edge: host::dock_edge(cx),
            island: (logical(glass.width()), logical(glass.height())),
        })
    }

    fn now(&self) -> u64 {
        self.since.elapsed().as_millis() as u64 * u64::from(self.speed) / 100
    }

    pub fn close(&mut self, animate: bool) -> u32 {
        let now = self.now();
        self.clock.close(now, animate);
        crate::dock::plan::paced(self.clock.remaining_ms(now), self.speed)
    }

    // If a press reopens the same panel during its close, turn the clock
    // around at the visible size instead of showing the first frame again.
    pub fn resume(&mut self, previous: &Self) {
        if self.id == previous.id && self.edge == previous.edge && self.kind == previous.kind
            && !previous.clock.is_opening() && !previous.clock.settled(previous.now())
        {
            self.since = previous.since;
            self.speed = previous.speed;
            self.clock = previous.clock;
            self.clock.open(self.now(), crate::settings::animations());
        }
    }

    pub fn frame(&self, window: &Window) -> (grow::Frame, bool) {
        let size = window.viewport_size();
        let w = f32::from(size.width).round().max(1.) as i32;
        let h = f32::from(size.height).round().max(1.) as i32;
        let from = origin(self.edge, self.kind, self.island, (w, h));
        let corner = if self.kind == Kind::Right { grow::Corner::BottomRight } else { grow::Corner::BottomLeft };
        let spec = grow::Spec::new(from, Rect::from_xywh(0, 0, w, h), corner, layout::radius(), layout::panel_radius());
        let now = self.now();
        (spec.at(self.clock.s_at(now)), self.clock.settled(now))
    }
}

fn origin(edge: DockEdge, kind: Kind, island: (i32, i32), (w, h): (i32, i32)) -> Rect {
    let (iw, ih) = (island.0.clamp(1, w), island.1.clamp(1, h));
    let along = |room| match kind {
        Kind::Left => 0,
        Kind::Middle => room / 2,
        Kind::Right => room,
    };
    let (x, y) = match edge {
        DockEdge::Bottom => (along(w - iw), h - ih),
        DockEdge::Top => (along(w - iw), 0),
        DockEdge::Left => (0, along(h - ih)),
        DockEdge::Right => (w - iw, along(h - ih)),
    };
    Rect::from_xywh(x, y, iw, ih)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_popup_starts_on_the_side_of_its_parent_and_fits_small_surfaces() {
        let place = |edge, kind| origin(edge, kind, (82, 34), (370, 510));
        assert_eq!(place(DockEdge::Bottom, Kind::Left), Rect::from_xywh(0, 476, 82, 34));
        assert_eq!(place(DockEdge::Top, Kind::Right), Rect::from_xywh(288, 0, 82, 34));
        assert_eq!(place(DockEdge::Right, Kind::Middle), Rect::from_xywh(288, 238, 82, 34));
        assert_eq!(place(DockEdge::Left, Kind::Right), Rect::from_xywh(0, 476, 82, 34));
        assert_eq!(origin(DockEdge::Bottom, Kind::Right, (280, 68), (64, 50)), Rect::from_xywh(0, 0, 64, 50));
    }
}
