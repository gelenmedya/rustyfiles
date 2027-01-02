//! Cursor spotlight (flashlight) opacity math for desktop icons. Pure.
//!
//! All coordinates and radii are in logical GPUI pixels so the spotlight stays centred on the
//! pointer and keeps the same visual size across monitors and display scale factors.

/// Use the same falloff for drawing and for deciding when a mouse move needs a frame.
#[derive(Clone, Copy)]
struct Light {
    radius: f32,
    floor: f32,
}

#[derive(Clone, Copy)]
pub(super) struct Tile {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) w: f32,
    pub(super) h: f32,
}

impl Light {
    fn opacity(self, pointer: Option<(f32, f32)>, tile: Tile, fade: f32) -> f32 {
        let Some((x, y)) = pointer else { return self.floor };
        // The label and the picture belong to the same shortcut. Keep both bright anywhere inside it.
        let dx = (tile.x - x).max(x - (tile.x + tile.w)).max(0.0);
        let dy = (tile.y - y).max(y - (tile.y + tile.h)).max(0.0);
        let squared = dx * dx + dy * dy;
        if squared >= self.radius * self.radius {
            return self.floor;
        }
        self.floor + (1.0 - self.floor) * (1.0 - squared.sqrt() / self.radius) * fade
    }

    fn changed(self, pos: (f32, f32), (tile, painted): (Tile, f32)) -> bool {
        let next = self.opacity(Some(pos), tile, 1.0);
        // Compare against the last paint so small moves accumulate. Always finish hiding an icon.
        (next == self.floor) != (painted == self.floor) || (next * 255.0).trunc() != (painted * 255.0).trunc()
    }
}

/// Minimum rubber-band movement (in canvas pixels) before it counts as a marquee drag
/// and temporarily reveals all icons. Prevents a plain click or hold from flashing them.
pub(super) const BAND_REVEAL_THRESHOLD: i32 = 6;

/// Compare against the last painted frame so a move during the idle fade restores the icons.
#[derive(Default)]
pub(super) struct PaintedIcons {
    icons: Vec<(Tile, f32)>,
    probe: Option<usize>,
    light: Option<Light>,
}

impl PaintedIcons {
    pub(super) fn begin(&mut self, radius: u16, opacity: u16) {
        self.light = Some(Light { radius: f32::from(radius.clamp(60, 600)), floor: f32::from(opacity.min(100)) / 100.0 });
        self.icons.clear();
        self.probe = None;
    }

    pub(super) fn paint(&mut self, tile: Tile, pointer: Option<(f32, f32)>, fade: f32) -> f32 {
        let Some(light) = self.light else { return 1.0 };
        let opacity = light.opacity(pointer, tile, fade);
        self.icons.push((tile, opacity));
        if opacity > light.floor && (opacity < 1.0 || self.probe.is_none()) {
            self.probe = Some(self.icons.len() - 1);
        }
        opacity
    }

    pub(super) fn update_layer(&mut self, pos: (f32, f32), mut set: impl FnMut(usize, f32) -> bool) -> bool {
        let Some(light) = self.light else { return false };
        self.probe = None;
        for (i, (tile, painted)) in self.icons.iter_mut().enumerate() {
            let value = light.opacity(Some(pos), *tile, 1.0);
            if value != *painted && !set(i, value) {
                return false;
            }
            *painted = value;
            if value > light.floor {
                self.probe = Some(i);
            }
        }
        true
    }

    pub(super) fn visible(&self) -> bool {
        self.probe.is_some()
    }

    pub(super) fn changes_at(&self, pos: (f32, f32)) -> bool {
        let Some(light) = self.light else { return false };
        if light.floor == 1.0 {
            return false;
        }
        // Test a fading icon first. A tiny move usually changes it, so most frames
        // need no scan of the other icons. Still check them if its opacity stayed put.
        if let Some(i) = self.probe && light.changed(pos, self.icons[i]) {
            return true;
        }
        self.icons.iter().enumerate().any(|(i, &icon)| Some(i) != self.probe && light.changed(pos, icon))
    }
}

/// Returns the fade multiplier (`1.0` while active, linearly fading to `0.0` during fade-out).
pub(super) fn idle_fade(elapsed_ms: f32, delay_ms: f32, fade_ms: f32) -> f32 {
    if elapsed_ms <= delay_ms {
        return 1.0;
    }
    if fade_ms <= 0.0 {
        return 0.0;
    }
    let after = elapsed_ms - delay_ms;
    if after >= fade_ms {
        return 0.0;
    }
    1.0 - after / fade_ms
}

/// Whether a rubber-band gesture has moved far enough to count as a marquee selection.
pub(super) fn band_dragging(start: (i32, i32), cur: (i32, i32)) -> bool {
    (cur.0 - start.0).abs() + (cur.1 - start.1).abs() > BAND_REVEAL_THRESHOLD
}

/// A context menu leaves the spotlight alone. Only direct manipulation needs every icon visible.
pub(super) fn revealed(band: bool, drag: bool, renaming: bool) -> bool {
    band || drag || renaming
}

/// Multiplies a tile's existing opacity (cut/drag/auto-hide) with the spotlight multiplier.
pub(super) fn compose_opacity(base: f32, spotlight: f32) -> f32 {
    (base * spotlight).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_tracks_the_last_commit_and_skips_unchanged_icons() {
        let mut frame = PaintedIcons::default();
        frame.begin(100, 0);
        frame.paint(tile(100.0, 100.0), None, 0.0);
        frame.paint(tile(600.0, 100.0), None, 0.0);
        let mut changes = Vec::new();
        assert!(frame.update_layer((110.0, 110.0), |i, a| { changes.push((i, a)); true }));
        assert_eq!(changes, [(0, 1.0)]);
        assert!(frame.visible());
        assert!(!frame.changes_at((110.0, 110.0)));
        assert!(frame.update_layer((900.0, 110.0), |i, a| { changes.push((i, a)); true }));
        assert_eq!(changes.last(), Some(&(0, 0.0)));
        assert!(!frame.visible());
        assert!(!frame.update_layer((610.0, 110.0), |_, _| false));
        assert!(frame.changes_at((610.0, 110.0)));
    }

    #[test]
    fn only_repaint_when_pointer_motion_changes_an_icon() {
        let mut frame = PaintedIcons::default();
        frame.begin(220, 0);
        frame.paint(tile(100.0, 100.0), Some((100.0, 100.0)), 0.0);
        frame.paint(tile(100.0, 400.0), None, 0.0);
        assert!(!frame.visible());
        assert!((400..1400).all(|x| !frame.changes_at((x as f32, 100.0))));
        assert!(frame.changes_at((100.0, 400.0)));
        frame.begin(220, 0);
        frame.paint(tile(100.0, 100.0), Some((100.0, 100.0)), 1.0);
        assert!(frame.visible());
        assert!(!frame.changes_at((120.0, 100.0)));
        assert!(frame.changes_at((250.0, 100.0)));
        assert!(frame.changes_at((500.0, 100.0)));
        frame.begin(220, 0);
        frame.paint(tile(100.0, 100.0), Some((100.0, 100.0)), 0.5);
        assert!(frame.changes_at((120.0, 100.0)));
        frame.begin(220, 0);
        assert!(!frame.visible());
        assert!(!frame.changes_at((100.0, 100.0)));
    }

    #[test]
    fn an_unchanged_edge_icon_does_not_hide_changes_elsewhere() {
        let mut frame = PaintedIcons::default();
        frame.begin(220, 0);
        frame.paint(tile(0.0, 300.0), Some((0.0, -150.0)), 1.0);
        frame.paint(tile(0.0, 0.0), Some((0.0, -150.0)), 1.0);
        assert!(!frame.changes_at((0.0, -150.0)));
        assert!(frame.changes_at((0.0, 150.0)));
        frame.begin(220, 0);
        assert!(!frame.visible());
        assert!(!frame.changes_at((0.0, 150.0)));
    }

    #[test]
    fn custom_radius_and_idle_opacity_agree_with_repaint_decisions() {
        let mut frame = PaintedIcons::default();
        let center = tile(0.0, 0.0);
        frame.begin(400, 30);
        assert_eq!(frame.paint(center, None, 0.0), 0.3);
        assert!(!frame.visible());
        assert!(!frame.changes_at((421.0, 0.0)));
        assert!(frame.changes_at((300.0, 0.0)));
        assert!((frame.paint(center, Some((0.0, 0.0)), 0.5) - 0.65).abs() < 0.001);
        frame.begin(60, 100);
        assert_eq!(frame.paint(center, None, 0.0), 1.0);
        assert!(!frame.changes_at((0.0, 0.0)));
    }

    fn tile(x: f32, y: f32) -> Tile {
        Tile { x: x - 20.0, y: y - 20.0, w: 40.0, h: 40.0 }
    }

    #[test]
    fn the_whole_tile_is_bright_and_the_distance_fade_is_linear() {
        let light = Light { radius: 200.0, floor: 0.0 };
        let at = |x, y| light.opacity(Some((x, y)), tile(0.0, 0.0), 1.0);
        assert_eq!(at(-20.0, 19.0), 1.0);
        assert_eq!(at(70.0, 0.0), 0.75);
        assert_eq!(at(80.0, 100.0), 0.5);
        assert_eq!(at(220.0, 0.0), 0.0);
        assert_eq!(idle_fade(700.0, 500.0, 800.0), 0.75);
    }

    #[test]
    fn sub_byte_motion_accumulates_against_the_last_paint() {
        let mut frame = PaintedIcons::default();
        frame.begin(200, 0);
        frame.paint(tile(0.0, 0.0), Some((120.0, 0.0)), 1.0);
        assert!(!frame.changes_at((120.1, 0.0)));
        assert!(frame.changes_at((121.0, 0.0)));
    }

    #[test]
    fn idle_fade_holds_then_smoothly_reaches_zero() {
        assert_eq!(idle_fade(0.0, 1500.0, 450.0), 1.0);
        assert_eq!(idle_fade(1500.0, 1500.0, 450.0), 1.0);
        let mid = idle_fade(1725.0, 1500.0, 450.0);
        assert!((mid - 0.5).abs() < 1e-5, "expected ~0.5 at midpoint, got {mid}");
        assert_eq!(idle_fade(1950.0, 1500.0, 450.0), 0.0);
        assert_eq!(idle_fade(3000.0, 1500.0, 450.0), 0.0);
        assert_eq!(idle_fade(1501.0, 1500.0, 0.0), 0.0);
    }

    #[test]
    fn band_dragging_ignores_clicks_and_tiny_jitter() {
        assert!(!band_dragging((100, 100), (100, 100)));
        assert!(!band_dragging((100, 100), (103, 102)));
        assert!(band_dragging((100, 100), (104, 103)));
    }

    #[test]
    fn revealed_and_compose_opacity() {
        assert!(!revealed(false, false, false));
        assert!(revealed(true, false, false));
        assert!(revealed(false, true, false));
        assert!(revealed(false, false, true));

        assert!((compose_opacity(0.6, 0.5) - 0.3).abs() < 1e-6);
        assert_eq!(compose_opacity(0.5, 0.0), 0.0);
        assert_eq!(compose_opacity(1.5, 1.0), 1.0);
    }
}
