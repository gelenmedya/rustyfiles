//! A Home drive action can opt into an installed add-on. The add-on owns its
//! UI and preferences. Only its installed id and exact version are registered,
//! never a command or a path. A stale registration falls back to our own page.
use gpui::{AnyElement, App, AppContext, Context, IntoElement, Styled, Window, canvas};
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};

#[derive(serde::Deserialize)]
struct Provider {
    id: String,
    version: String,
}

fn program() -> Option<PathBuf> {
    let path = crate::addons::root()?.join("disk-usage-v1.json");
    resolve(&std::fs::read(path).ok()?, crate::addons::program)
}

fn resolve(bytes: &[u8], installed: impl FnOnce(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    let provider: Provider = serde_json::from_slice(bytes).ok()?;
    let program = installed(&provider.id)?;
    (program.parent()?.file_name()? == std::ffi::OsStr::new(&provider.version)).then_some(program)
}

#[derive(Default)]
struct Available(bool);

impl Available {
    fn refresh(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let on = cx.background_spawn(async { program().is_some() }).await;
            let _ = this.update(cx, |state, cx| {
                if state.0 != on {
                    state.0 = on;
                    cx.notify();
                }
            });
        }).detach();
    }
}

/// Check off the UI thread on entering Home or returning from add-on settings.
pub(crate) fn available(window: &mut Window, cx: &mut App) -> bool {
    window.use_keyed_state("disk-usage-provider", cx, |window, cx| {
        Available::refresh(cx);
        cx.observe_window_activation(window, |_, window, cx| {
            if window.is_window_active() {
                Available::refresh(cx);
            }
        }).detach();
        Available::default()
    }).read(cx).0
}

type Rect = [i32; 4];

/// The tab owns the process. A frame without the tab hides it, preserving the scan.
pub(crate) struct Page {
    pub root: PathBuf,
    tx: Sender<Rect>,
    pub covered: bool,
}

struct Visible {
    tx: Sender<Rect>,
    last: std::cell::Cell<Option<Rect>>,
}

impl Drop for Visible {
    fn drop(&mut self) {
        let _ = self.tx.send([0; 4]);
    }
}

impl Page {
    pub fn open(root: PathBuf, window: &Window) -> (Self, futures::channel::oneshot::Receiver<()>) {
        let parent = crate::look::window::hwnd_of(window);
        let (tx, rx) = mpsc::channel();
        let (done, ended) = futures::channel::oneshot::channel();
        let path = root.clone();
        std::thread::spawn(move || {
            // Recheck at click time, including uninstallation while Home was visible.
            if let Some(exe) = program().filter(|_| parent != 0) {
                let _ = run(exe, path, parent, rx);
            }
            let _ = done.send(());
        });
        (Self { root, tx, covered: false }, ended)
    }

    pub fn render<V: 'static>(&self, window: &mut Window, cx: &mut Context<V>) -> AnyElement {
        if self.covered {
            return gpui::div().size_full().into_any_element();
        }
        let visible = window.use_keyed_state(("add-on-page", cx.entity_id()), cx, |window, cx| {
            cx.observe_window_bounds(window, |_, _, cx| cx.notify()).detach();
            Visible { tx: self.tx.clone(), last: Default::default() }
        });
        canvas(|_, _, _| (), move |bounds, _, window, cx| {
            let rect = crate::preview::Preview::visible_screen_rect(bounds, window)
                .map(|[x, y, right, bottom]| [x, y, right - x, bottom - y]).unwrap_or_default();
            let state = visible.read(cx);
            if state.last.replace(Some(rect)) != Some(rect) {
                let _ = state.tx.send(rect);
            }
        }).size_full().into_any_element()
    }
}

// One-way viewport stream in physical screen pixels. EOF closes the page.
// Keep process creation, pipe writes and waiting off the window thread.
fn run(exe: PathBuf, path: PathBuf, parent: isize, rx: mpsc::Receiver<Rect>) -> std::io::Result<()> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new(exe)
        .arg(path)
        .arg("--rustyfiles-page-v1").arg(format!("{} {parent}", std::process::id()))
        .stdin(Stdio::piped())
        .spawn()?;
    while child.try_wait()?.is_none() {
        match rx.recv_timeout(std::time::Duration::from_secs(1)) {
            Ok(rect) => {
                let [x, y, w, h] = rx.try_iter().last().unwrap_or(rect);
                if writeln!(child.stdin.as_mut().unwrap(), "{x} {y} {w} {h}").is_err() {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    drop(child.stdin.take());
    child.wait().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_registered_installed_version_can_supply_a_page() {
        let installed = |id: &str| (id == "example").then(|| PathBuf::from("example/1/example.exe"));
        let valid = br#"{"id":"example","version":"1"}"#;
        assert_eq!(resolve(valid, installed), installed("example"));
        assert!(resolve(valid, |_| None).is_none());
        assert!(resolve(br#"{"id":"example","version":"2"}"#, installed).is_none());
        assert!(resolve(br#"{"id":"other","version":"1"}"#, installed).is_none());
        assert!(resolve(br#"{"path":"other.exe"}"#, installed).is_none());
        assert!(resolve(b"invalid", installed).is_none());
    }
}
