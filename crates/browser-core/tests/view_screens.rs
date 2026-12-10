//! Screen tests: headless golden screenshots for the folder view.
//!
//! WHY a software canvas here and not a GPUI `TestAppContext` framebuffer:
//! this crate is deliberately GPUI-free (`columns.rs:28`, `source.rs:8-10`
//! state the same contract), and the crate manifest is owned by the
//! scaffold worker, so adding a `gpui` dev-dependency is not this change's
//! to make. What the screen tests pin does not depend on the renderer:
//! the frame the view model produces for fixed seed data at a fixed size,
//! rasterised deterministically by [`browser_core::view::render_canvas`]
//! (no font, no GPU, no clock). A GPUI front end draws the same
//! [`RenderedFrame`] and is golden-tested wherever the GPUI lives.
//!
//! Rules (from the ask):
//! - Fixed canvas size (800x200) and fixed seed data ([`seed_rows`]).
//! - Pixel diff over a threshold fails; the threshold is 0.1% of pixels.
//! - Baselines live in `tests/screens/` and are **only added, never
//!   modified**: a missing baseline fails the test; recording a new one
//!   requires the explicit `RECORD_SCREEN_BASELINES=1` opt-in (confirm by
//!   eye, then commit); an existing baseline is compared byte-for-byte
//!   through `diff_ratio`.

use std::path::PathBuf;

use browser_core::source::EntryId;
use browser_core::view::{self, Band, Canvas, RowDrag, ViewState};

/// Fixed canvas size for every screen test.
const SCREEN_W: u32 = 800;
/// Fixed canvas height for every screen test.
const SCREEN_H: u32 = 200;
/// Pixel-diff failure threshold: more than 0.1% of pixels differing fails.
const DIFF_THRESHOLD: f32 = 0.001;

/// The baseline path for `name`: `tests/screens/<name>.rgba` (raw RGBA,
/// `SCREEN_W * SCREEN_H * 4` bytes), next to this test file.
fn baseline_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("screens").join(format!("{name}.rgba"))
}

/// Compares `canvas` against the stored baseline for `name`.
///
/// A missing baseline fails the test (assertions, not a silent pass);
/// recording a new baseline is an explicit opt-in via the
/// `RECORD_SCREEN_BASELINES` environment variable, so deleting the whole
/// `screens/` directory cannot make the suite green again by accident.
/// An existing baseline must match within [`DIFF_THRESHOLD`] of its
/// pixels or the test fails and prints the ratio. Baselines are never
/// overwritten in check mode.
fn check_screen(name: &str, canvas: &Canvas) {
    assert_eq!(canvas.w, SCREEN_W);
    assert_eq!(canvas.h, SCREEN_H);
    let path = baseline_path(name);
    if !path.exists() {
        if std::env::var_os("RECORD_SCREEN_BASELINES").is_some() {
            std::fs::create_dir_all(path.parent().expect("screens dir")).expect("create screens dir");
            std::fs::write(&path, &canvas.px).expect("write baseline");
            println!("recorded baseline {path:?} (human: confirm it, then commit)");
            return;
        }
        panic!(
            "missing golden baseline {path:?} for screen {name}; \
             record it explicitly with RECORD_SCREEN_BASELINES=1, confirm it, then commit"
        );
    }
    let base = std::fs::read(&path).expect("read baseline");
    assert_eq!(base.len(), canvas.px.len(), "baseline {path:?} has the wrong size; delete is not allowed, ask the owner");
    let base_canvas = Canvas { w: SCREEN_W, h: SCREEN_H, px: base };
    let ratio = canvas.diff_ratio(&base_canvas);
    assert!(
        view::within_threshold(canvas, &base_canvas, DIFF_THRESHOLD),
        "screen {name} differs from its baseline by {ratio:.4} of its pixels (threshold {DIFF_THRESHOLD})"
    );
}

#[test]
fn screen_details_list_with_header_sort() {
    let state = ViewState::plain(view::seed_rows(), SCREEN_W as f32);
    let frame = view::render_frame(&state);
    check_screen("details_sorted", &view::render_canvas(&frame, SCREEN_W, SCREEN_H));
}

#[test]
fn screen_details_with_selection() {
    let mut state = ViewState::plain(view::seed_rows(), SCREEN_W as f32);
    state.selected = vec![EntryId(2)];
    let frame = view::render_frame(&state);
    check_screen("details_selected", &view::render_canvas(&frame, SCREEN_W, SCREEN_H));
}

#[test]
fn screen_rubber_band_over_rows() {
    let mut state = ViewState::plain(view::seed_rows(), SCREEN_W as f32);
    state.band = Some(Band::from_points((10., view::HEADER_H + 4.), (400., view::HEADER_H + view::ROW_H + 4.)));
    let frame = view::render_frame(&state);
    check_screen("details_rubber_band", &view::render_canvas(&frame, SCREEN_W, SCREEN_H));
}

#[test]
fn screen_drag_drop_placeholder() {
    let mut state = ViewState::plain(view::seed_rows(), SCREEN_W as f32);
    let y = view::HEADER_H + view::ROW_H + 5.;
    state.drag = Some(RowDrag { ids: vec![EntryId(1)], y, index: view::drop_index(y, 3) });
    let frame = view::render_frame(&state);
    check_screen("details_drop_placeholder", &view::render_canvas(&frame, SCREEN_W, SCREEN_H));
}
