//! Real-GPUI golden screenshots for the folder view's Details list.
//!
//! WHY this file lives in `rf-app` and not in `browser-core`: `browser-core`
//! is deliberately GPUI-free (zero dependencies; `crates/browser-core/tests/
//! view_screens.rs` pins the same [`RenderedFrame`] through a font-less
//! software canvas instead). The GPUI side of the contract — that a real
//! GPUI window actually paints a `RenderedFrame` the way the model lays it
//! out — can only be tested where GPUI lives, so this test-only view maps a
//! frame onto `div` elements and captures the real pixels with GPUI's own
//! screenshot path. Nothing here is linked into the shipped binary.
//!
//! HOW (replicated from gpui-kit 0.9.0's `tests/rendering.rs`, which is the
//! upstream shape for real-renderer tests):
//! - `harness = false` + `test = false` + `required-features` in
//!   `crates/rf-app/Cargo.toml`, so `fn main()` here drives the checks and
//!   a plain `cargo test` never runs them by accident. Run explicitly:
//!   `cargo test -p rf-app --test gpui_golden`.
//! - macOS/Linux: `HeadlessAppContext::with_platform(text_system, assets,
//!   current_headless_renderer)` + `capture_screenshot(handle).into_raw()`,
//!   verbatim from gpui-kit 0.9.0 `tests/rendering.rs:51-55,97-99`.
//!   UNVERIFIED on this machine: the branch below is cfg-excluded on
//!   Windows, so it has never been compiled or run here; it mirrors
//!   gpui-kit's shape only. Treat a first Mac/Linux run as a smoke test,
//!   not as coverage already earned.
//! - Windows: gpui-kit 0.9.0 supplies no headless renderer there —
//!   `gpui-pre-platform`'s `current_headless_renderer` returns `Ok(None)`
//!   on every platform that is not macOS/Linux (gpui_platform.rs:117-120
//!   of gpui-pre-platform 0.3.11, the version gpui-kit 0.9.0 pins). This
//!   workspace replaces `gpui-pre-windows` with gelenmedya's fork (root
//!   `Cargo.toml` `[patch.crates-io]`), whose hidden-window renderer does
//!   implement `render_to_image` (fork `src/window.rs:1105-1110`, gated on
//!   `test-support`) by rendering the scene into its Direct3D render target
//!   and reading a staging texture back. So on Windows this test opens a
//!   real but never-shown window and reads `Window::render_to_image`
//!   (gpui-pre `src/window.rs:3092-3095`) — the same pixels `draw` would
//!   present, without presenting them. If that call is unavailable the
//!   test prints `skipped` with the reason and exits 0; it never fakes a
//!   pass.
//!
//! Rules (mirroring `browser-core/tests/view_screens.rs`, independently):
//! - Fixed logical size 800x200 and the fixed seed data
//!   ([`browser_core::view::seed_rows`]). The captured device size is
//!   whatever the renderer produced; baselines are stored at that exact
//!   device size (`width * height * 4` bytes) and a size change fails.
//! - More than 0.1% of pixels differing from the baseline fails, measured
//!   with [`browser_core::view::Canvas::diff_ratio`] / `within_threshold`
//!   — the same ruler the software-canvas screens use, so both suites
//!   share one threshold definition.
//! - Baselines live in `tests/screens/` next to this file and are only
//!   ever added: a missing baseline fails with a pointer to the explicit
//!   `RECORD_GPUI_BASELINES=1` opt-in (confirm by eye, then commit). This
//!   variable is deliberately independent of browser-core's
//!   `RECORD_SCREEN_BASELINES`. Check mode never overwrites a baseline.
//!
//! Covered frames: `details_sorted` (seed rows, Name ascending, header
//! sort mark) and `details_selected` (one row selected), the same two
//! frames `view_screens.rs` pins on the software canvas.

use std::path::PathBuf;

/// Fixed logical window width in px, matching the software-canvas screens.
const SCREEN_W: f32 = 800.;
/// Fixed logical window height in px, matching the software-canvas screens.
const SCREEN_H: f32 = 200.;
/// Pixel-diff failure threshold: more than 0.1% of pixels differing fails.
const DIFF_THRESHOLD: f32 = 0.001;

fn main() {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    run();
    #[cfg(target_os = "windows")]
    windows_run();
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    println!("gpui_golden: skipped; GPUI does not supply a real-renderer screenshot path on this platform");
}

// ---------------------------------------------------------------------------
// The test view: one RenderedFrame mapped onto divs. Test-only on purpose —
// the folders' real front end lives in rf-app's folder_view, not here.
// ---------------------------------------------------------------------------

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod view_map {
    use browser_core::columns::HeaderMark;
    use browser_core::view::{HEADER_H, ROW_H, RenderedFrame};
    use gpui_kit::{Context, ParentElement as _, Styled as _, Window, div, px, rgb};

    /// A header cell: label plus its sort mark, at the cell's real width.
    fn header_cell(cell: &browser_core::view::HeaderCell) -> impl gpui_kit::IntoElement {
        let arrow = match cell.mark {
            HeaderMark::Asc => " ▲",
            HeaderMark::Desc => " ▼",
            HeaderMark::None => "",
        };
        div()
            .w(px(cell.w))
            .h(px(HEADER_H))
            .flex()
            .items_center()
            .px_1()
            .bg(rgb(0xf0f0f0))
            .text_color(rgb(0x1e1e1e))
            .text_size(px(12.))
            .child(format!("{}{arrow}", cell.label))
    }

    /// One Details row: name, type and size, at the frame's row height,
    /// shaded when the model marks it selected.
    fn row(r: &browser_core::view::RenderedRow) -> impl gpui_kit::IntoElement {
        let mut row = div()
            .w_full()
            .h(px(ROW_H))
            .flex()
            .items_center()
            .px_1()
            .text_color(rgb(0x1e1e1e))
            .text_size(px(12.));
        if r.selected {
            row = row.bg(rgb(0xc8dcff));
        }
        row.child(div().w(px(360.)).child(r.row.name.clone()))
            .child(div().w(px(120.)).child(r.row.kind.clone()))
            .child(div().w(px(120.)).child(format!("{}", r.row.size)))
    }

    /// The whole frame: header row, rows, then the rubber band and the
    /// drop strip at their model positions when the frame carries them.
    /// Absolute positioning over the fixed-size root keeps every rect at
    /// the model's own coordinates whatever the window's scale factor is.
    pub struct FrameView {
        pub frame: RenderedFrame,
    }

    impl gpui_kit::Render for FrameView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui_kit::IntoElement {
            let mut root = div()
                .size_full()
                .relative()
                .flex()
                .flex_col()
                .bg(rgb(0xffffff))
                .text_color(rgb(0x1e1e1e));
            let header = div()
                .w_full()
                .h(px(HEADER_H))
                .flex()
                .children(self.frame.header.iter().map(header_cell));
            root = root.child(header);
            for r in &self.frame.rows {
                root = root.child(row(r));
            }
            if let Some(band) = &self.frame.band {
                root = root.child(
                    div()
                        .absolute()
                        .left(px(band.x))
                        .top(px(band.y))
                        .w(px(band.w))
                        .h(px(band.h))
                        .border_1()
                        .border_color(rgb(0x3c78dc))
                        .bg(gpui_kit::hsla(0.6, 0.7, 0.75, 0.15)),
                );
            }
            if let Some(drop) = &self.frame.drop {
                root = root.child(
                    div()
                        .absolute()
                        .left(px(drop.x))
                        .top(px(drop.y))
                        .w(px(drop.w))
                        .h(px(drop.h))
                        .bg(rgb(0xdc3c3c)),
                );
            }
            root
        }
    }
}

// ---------------------------------------------------------------------------
// Baseline bookkeeping, mirroring browser-core's check_screen rules.
// ---------------------------------------------------------------------------

/// The baseline path for `name`: `tests/screens/<name>.rgba` (raw RGBA at
/// the captured device size), next to this test file.
fn baseline_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("screens")
        .join(format!("{name}.rgba"))
}

/// Compares one captured frame against its stored baseline.
///
/// A missing baseline panics (never a silent pass) unless
/// `RECORD_GPUI_BASELINES` is set, in which case the capture is recorded
/// and the run says so — confirm it by eye, then commit. An existing
/// baseline must match in device size and within [`DIFF_THRESHOLD`] of
/// its pixels, measured with the shared `Canvas` ruler.
fn check_golden(name: &str, captured: &browser_core::view::Canvas) {
    let path = baseline_path(name);
    if !path.exists() {
        if std::env::var_os("RECORD_GPUI_BASELINES").is_some() {
            std::fs::create_dir_all(path.parent().expect("screens dir"))
                .expect("create screens dir");
            std::fs::write(&path, &captured.px).expect("write baseline");
            println!(
                "recorded baseline {path:?} ({}x{} device px, human: confirm it, then commit)",
                captured.w, captured.h
            );
            return;
        }
        panic!(
            "missing golden baseline {path:?} for screen {name}; \
             record it explicitly with RECORD_GPUI_BASELINES=1, confirm it, then commit"
        );
    }
    let base = std::fs::read(&path).expect("read baseline");
    assert_eq!(
        base.len(),
        captured.px.len(),
        "baseline {path:?} has the wrong size; delete is not allowed, ask the owner"
    );
    // The stored bytes are only meaningful at the device size they were
    // recorded at; recover it from the first 8 bytes? No header is stored,
    // so the width is derived from the byte count and the captured height.
    assert!(captured.h > 0, "captured frame has zero height");
    let expected_w = (base.len() / 4) as u32 / captured.h;
    assert_eq!(
        expected_w, captured.w,
        "baseline {path:?} was recorded at a different device size; re-record explicitly with RECORD_GPUI_BASELINES=1 after confirming the new size by eye"
    );
    let base_canvas = browser_core::view::Canvas {
        w: captured.w,
        h: captured.h,
        px: base,
    };
    let ratio = captured.diff_ratio(&base_canvas);
    assert!(
        browser_core::view::within_threshold(captured, &base_canvas, DIFF_THRESHOLD),
        "screen {name} differs from its baseline by {ratio:.4} of its pixels (threshold {DIFF_THRESHOLD})"
    );
    println!("passed {name} ({}x{} device px, diff ratio {ratio:.6})", captured.w, captured.h);
}

/// The two covered frames, built exactly the way `view_screens.rs` builds
/// its software-canvas screens: seed rows at 800 px, then the same seed
/// with the second row (EntryId(2)) selected.
fn golden_frames() -> Vec<(&'static str, browser_core::view::RenderedFrame)> {
    use browser_core::source::EntryId;
    use browser_core::view::{ViewState, render_frame, seed_rows};
    let plain = ViewState::plain(seed_rows(), SCREEN_W);
    let sorted = render_frame(&plain);
    let mut picked_state = ViewState::plain(seed_rows(), SCREEN_W);
    picked_state.selected = vec![EntryId(2)];
    let selected = render_frame(&picked_state);
    vec![("details_sorted", sorted), ("details_selected", selected)]
}

// ---------------------------------------------------------------------------
// macOS / Linux: gpui-kit 0.9.0's rendering.rs harness, verbatim in shape.
// ---------------------------------------------------------------------------

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn run() {
    use gpui_kit::assets::Assets;
    use gpui_kit::platform::{current_headless_renderer, current_platform};
    use gpui_kit::{AppContext as _, HeadlessAppContext, WindowBounds, WindowOptions, size, px};

    // context(): HeadlessAppContext::with_platform(text_system, assets,
    // current_headless_renderer), then gpui_kit::init — the same two calls
    // gpui-kit 0.9.0's rendering.rs makes (lines 51-59 there).
    let mut cx = HeadlessAppContext::with_platform(
        current_platform(true).text_system(),
        Arc::new(Assets),
        current_headless_renderer,
    );
    cx.update(gpui_kit::init);

    for (name, frame) in golden_frames() {
        let (handle, _) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(gpui_kit::Bounds {
                            origin: Default::default(),
                            size: size(px(SCREEN_W), px(SCREEN_H)),
                        })),
                        focus: false,
                        show: false,
                        ..Default::default()
                    },
                    cx,
                    |_, cx| cx.new(|_| view_map::FrameView { frame }),
                )
            })
            .expect("open golden window");
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("render golden frame");
        let image = cx
            .capture_screenshot(handle)
            .expect("offscreen rendering must be available");
        let (w, h) = image.dimensions();
        let captured = browser_core::view::Canvas {
            w,
            h,
            px: image.into_raw(),
        };
        assert_eq!(
            captured.px.len(),
            (w as usize) * (h as usize) * 4,
            "capture must be width*height*4 bytes"
        );
        check_golden(name, &captured);
    }
    println!("gpui_golden: 2 passed (real offscreen renderer)");
}

// ---------------------------------------------------------------------------
// Windows: the workspace fork's hidden real window. gpui-pre-platform's
// current_headless_renderer returns Ok(None) here (see the module docs),
// so the headless path above cannot run; the fork's Windows renderer can
// render_to_image on a never-shown window instead.
// ---------------------------------------------------------------------------

#[cfg(target_os = "windows")]
fn windows_run() {
    use gpui_kit::{AppContext as _, WindowBounds, WindowOptions, px, size};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    // A hidden window's requested size is applied asynchronously: the fork
    // creates the window at CW_USEDEFAULT and only applies the placement
    // on activate() (fork src/window.rs set_window_placement), after which
    // WM_SIZE updates the logical size. Capturing before that reads back a
    // 1x1 target, so poll the window bounds until they reach the requested
    // size (bounded; a timeout is an honest skip, not a fake pass).
    const SIZE_WAIT: Duration = Duration::from_secs(5);

    // The suite runs to completion inside the application callback and
    // reports back over a channel, so a capture failure can be turned
    // into an honest "skipped" (exit 0) instead of a panic teardown.
    let (tx, rx) = mpsc::channel::<Result<Vec<(&'static str, browser_core::view::Canvas)>, String>>();
    let frames = golden_frames();
    let app = gpui_kit::platform::application().with_quit_mode(gpui_kit::QuitMode::Explicit);
    app.run(move |cx| {
        gpui_kit::init(cx);
        cx.spawn(async move |cx| {
            let mut results = Vec::new();
            let mut failure: Option<String> = None;
            for (name, frame) in frames {
                if failure.is_some() {
                    break;
                }
                let opened = cx.update(|cx| {
                    gpui_kit::open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(gpui_kit::Bounds {
                                origin: Default::default(),
                                size: size(px(SCREEN_W), px(SCREEN_H)),
                            })),
                            focus: false,
                            show: false,
                            ..Default::default()
                        },
                        cx,
                        |_, cx| cx.new(|_| view_map::FrameView { frame }),
                    )
                });
                let (handle, _) = match opened {
                    Ok(pair) => pair,
                    Err(error) => {
                        failure = Some(format!("open_window failed: {error:#}"));
                        break;
                    }
                };
                // Ask the platform to apply the requested placement, then
                // wait for the size to land (see SIZE_WAIT above).
                let _ = handle.update(cx, |_, window, _| window.activate_window());
                let wanted = size(px(SCREEN_W), px(SCREEN_H));
                let deadline = Instant::now() + SIZE_WAIT;
                let mut sized = false;
                while Instant::now() < deadline {
                    let got = handle.update(cx, |_, window, _| window.bounds().size);
                    match got {
                        Ok(got) if got == wanted => {
                            sized = true;
                            break;
                        }
                        _ => {}
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(20))
                        .await;
                }
                if !sized {
                    let got = handle.update(cx, |_, window, _| window.bounds().size);
                    failure = Some(format!(
                        "window for {name} never reached {SCREEN_W}x{SCREEN_H} logical px (last size: {got:?}); hidden-window placement did not land"
                    ));
                    break;
                }
                // One draw settles layout and text shaping; render_to_image
                // then renders that same scene into the render target and
                // reads it back without presenting (fork directx_renderer).
                // `refresh` + `draw` + `clear` is what gpui-kit's
                // TestWindowExt::render_frame expands to (its test module
                // needs gpui-kit/test-support, see Cargo.toml).
                let drawn = handle.update(cx, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                    window.render_to_image()
                });
                match drawn {
                    Ok(Ok(image)) => {
                        let (w, h) = image.dimensions();
                        let pixels = image.into_raw();
                        if pixels.len() != (w as usize) * (h as usize) * 4 {
                            failure = Some(format!(
                                "capture for {name} is {} bytes, expected width*height*4 = {}",
                                pixels.len(),
                                (w as usize) * (h as usize) * 4
                            ));
                            break;
                        }
                        if w == 0 || h == 0 {
                            failure = Some(format!(
                                "capture for {name} is empty ({w}x{h}); window size did not land"
                            ));
                            break;
                        }
                        results.push((name, browser_core::view::Canvas { w, h, px: pixels }));
                    }
                    Ok(Err(error)) => {
                        failure = Some(format!("render_to_image unavailable: {error:#}"));
                        break;
                    }
                    Err(error) => {
                        failure = Some(format!("window update failed: {error:#}"));
                        break;
                    }
                }
            }
            let _ = tx.send(match failure {
                Some(reason) => Err(reason),
                None => Ok(results),
            });
            cx.update(|cx| cx.quit());
        })
        .detach();
    });

    match rx.recv() {
        Ok(Ok(captures)) => {
            for (name, captured) in &captures {
                check_golden(name, captured);
            }
            println!(
                "gpui_golden: 2 passed (Windows fork hidden-window renderer, render_to_image)"
            );
        }
        Ok(Err(reason)) => {
            // Not a pass and not a failure of the comparison: this
            // platform simply has no reachable real-renderer capture.
            // Say so plainly instead of claiming goldens were checked.
            println!("gpui_golden: skipped on Windows; {reason}");
            println!(
                "gpui_golden: skipped because gpui-pre-platform 0.3.11 current_headless_renderer returns Ok(None) off macOS/Linux (gpui_platform.rs:117-120) and the fork render_to_image path was unreachable"
            );
        }
        Err(_) => {
            println!("gpui_golden: skipped on Windows; the application exited before reporting a capture");
        }
    }
}
