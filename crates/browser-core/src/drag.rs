//! Transfer policy: pure rules for deciding a drop, no platform calls.
//! Same-volume drop moves files, cross-volume copies them. Modifiers override:
//! Ctrl copies, Shift moves, Alt links. Invalid drops are the source itself,
//! a descendant of the target, or moving a path onto itself.
//!
//! Naming: this module is the *policy* (decision only). Executing the move
//! is the `TransferService` trait in `source.rs`; the two never share a name.

use std::collections::HashSet;

pub type Destination = std::path::PathBuf;

/// Transfer kind decided by the policy ([`transfer_for`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transfer {
    Copy,
    Move,
    Link,
}

/// Drag payload: only file paths for now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DragPayload {
    Files(Vec<std::path::PathBuf>),
}

/// Policy inputs: paths are compared lexically (no FS access).
#[derive(Clone, Copy, Debug, Default)]
pub struct Keys {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

/// True when `path` equals or sits under `dir` (component-wise).
pub fn is_under(path: &std::path::Path, dir: &std::path::Path) -> bool {
    path.components().collect::<Vec<_>>().starts_with(&dir.components().collect::<Vec<_>>())
}

/// Invalid when no files, or when any source is the target itself or under it.
pub fn is_invalid_drop(payload: &DragPayload, target: &Destination) -> bool {
    match payload {
        DragPayload::Files(files) => {
            files.is_empty()
                || files.iter().any(|src| src == target || is_under(src, target))
        }
    }
}

/// Pure policy: the effective transfer for a drop under modifier keys.
/// No I/O; the caller hands the result to a `TransferService` to execute.
pub fn transfer_for(payload: &DragPayload, target: &Destination, keys: Keys) -> Transfer {
    if keys.alt {
        return Transfer::Link;
    }
    if keys.ctrl {
        return Transfer::Copy;
    }
    if keys.shift {
        return Transfer::Move;
    }
    match payload {
        DragPayload::Files(files) => {
            let first = files.first().map(|p| p.clone()).unwrap_or_default();
            if same_volume(&first, target) {
                Transfer::Move
            } else {
                Transfer::Copy
            }
        }
    }
}

fn same_volume(a: &std::path::Path, b: &std::path::Path) -> bool {
    // Compare first component (drive/prefix or root) lexically.
    let first = |p: &std::path::Path| p.components().next().map(|c| c.as_os_str().to_owned());
    first(a) == first(b)
}

/// Remove duplicated targets while keeping first-seen order.
pub fn dedupe_targets(targets: Vec<Destination>) -> Vec<Destination> {
    let mut seen: HashSet<Destination> = HashSet::new();
    let mut out = Vec::new();
    for t in targets {
        if seen.insert(t.clone()) {
            out.push(t);
        }
    }
    out
}

/// Drag-out threshold: press-to-drag distance in pixels. A press that
/// moves less than this is a click (selection/resize), not a drag-out.
pub const DRAG_OUT_THRESHOLD_PX: f32 = 8.0;

/// Whether a press at `start` counts as drag-out by `current` — the pure
/// half of "hold and drag a file out of the list". The platform half (the
/// OLE/NSDragging session) lives in an adapter behind `DragOut` below.
pub fn is_drag_out(start: (f32, f32), current: (f32, f32)) -> bool {
    let dx = current.0 - start.0;
    let dy = current.1 - start.1;
    (dx * dx + dy * dy).sqrt() >= DRAG_OUT_THRESHOLD_PX
}

/// Drag-out seam: the view asks to start dragging `paths` out of the list;
/// the adapter runs the OS session (Windows OLE, macOS NSDragging).
/// The core never calls platform drag APIs directly.
pub trait DragOut {
    /// Begin dragging `paths` (source file paths). `copy_only` forbids a
    /// move-out (e.g. archive/FTP previews that must not mutate in place).
    fn drag_out(&self, paths: &[String], copy_only: bool) -> Result<(), String>;
}

/// Recording fake for tests: notes the request, starts nothing.
#[derive(Debug, Default)]
pub struct FakeDragOut {
    pub calls: std::sync::Arc<std::sync::Mutex<Vec<(Vec<String>, bool)>>>,
}

impl FakeDragOut {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn calls(&self) -> Vec<(Vec<String>, bool)> {
        self.calls.lock().unwrap().clone()
    }
}

impl DragOut for FakeDragOut {
    fn drag_out(&self, paths: &[String], copy_only: bool) -> Result<(), String> {
        self.calls.lock().unwrap().push((paths.to_vec(), copy_only));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_volume_defaults_to_move() {
        let payload = DragPayload::Files(vec![std::path::PathBuf::from("C:/a.txt")]);
        let target: Destination = std::path::PathBuf::from("C:/dir");
        assert_eq!(transfer_for(&payload, &target, Keys::default()), Transfer::Move);
    }

    #[test]
    fn cross_volume_defaults_to_copy() {
        let payload = DragPayload::Files(vec![std::path::PathBuf::from("C:/a.txt")]);
        let target: Destination = std::path::PathBuf::from("D:/dir");
        assert_eq!(transfer_for(&payload, &target, Keys::default()), Transfer::Copy);
    }

    #[test]
    fn ctrl_forces_copy() {
        let payload = DragPayload::Files(vec![std::path::PathBuf::from("C:/a.txt")]);
        let target: Destination = std::path::PathBuf::from("C:/dir");
        assert_eq!(transfer_for(&payload, &target, Keys { ctrl: true, ..Default::default() }), Transfer::Copy);
    }

    #[test]
    fn alt_forces_link() {
        let payload = DragPayload::Files(vec![std::path::PathBuf::from("C:/a.txt")]);
        let target: Destination = std::path::PathBuf::from("C:/dir");
        assert_eq!(transfer_for(&payload, &target, Keys { alt: true, ..Default::default() }), Transfer::Link);
    }

    #[test]
    fn dropping_onto_own_subtree_is_invalid() {
        let payload = DragPayload::Files(vec![std::path::PathBuf::from("C:/dir/sub/a.txt")]);
        let target: Destination = std::path::PathBuf::from("C:/dir");
        assert!(is_invalid_drop(&payload, &target));
    }

    #[test]
    fn dedupe_keeps_first_seen_order() {
        let out = dedupe_targets(vec![
            std::path::PathBuf::from("a"),
            std::path::PathBuf::from("b"),
            std::path::PathBuf::from("a"),
        ]);
        assert_eq!(out, vec![std::path::PathBuf::from("a"), std::path::PathBuf::from("b")]);
    }

    #[test]
    fn drag_out_needs_the_threshold_distance() {
        assert!(!is_drag_out((100., 100.), (103., 103.)));
        assert!(is_drag_out((100., 100.), (110., 100.)));
    }

    #[test]
    fn fake_drag_out_records_the_request() {
        let fake = FakeDragOut::new();
        fake.drag_out(&["C:/a.txt".to_string()], false).expect("fake drag out");
        assert_eq!(fake.calls(), vec![(vec!["C:/a.txt".to_string()], false)]);
    }
}
