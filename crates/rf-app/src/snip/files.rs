//! "Metni kopyala" of picture files and PDFs: their text goes to the clipboard, and the snip's notice says how far it is and what came of
//! it. The notice's close button stops the reading.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::App;
use rf_win::filetext::{self, Unread};

use super::plan::{Outcome, TextRead};
use super::{finish, notice, plan, texts};

/// Ends the reading with the notice that shows it.
pub struct StopWithNotice(pub Arc<AtomicBool>);

impl Drop for StopWithNotice {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// The texts of several files one under the other; the files that could not be read are left out. An error only when none could be.
fn together(read: Vec<Result<String, Unread>>) -> Result<String, Unread> {
    let mut error = None;
    let mut texts = Vec::new();
    for r in read {
        match r {
            Ok(t) => texts.push(t),
            Err(e) => error = Some(e),
        }
    }
    match error {
        Some(e) if texts.is_empty() || e == Unread::Stopped => Err(e),
        _ => Ok(texts.into_iter().filter(|t| !t.trim().is_empty()).collect::<Vec<_>>().join("\r\n\r\n")),
    }
}

pub fn copy_text_of(paths: Vec<PathBuf>, cx: &mut App) {
    if paths.is_empty() || super::active(cx) {
        return;
    }
    super::work_begin();
    super::close_notice_window(cx);
    let stop = Arc::new(AtomicBool::new(false));
    let monitors = rf_win::snip::capture::monitors();
    let on = rf_win::snip::place::cursor().and_then(|p| monitors.iter().position(|m| m.rect.contains(p.0, p.1))).unwrap_or(0);
    let outcome = Outcome { size: None, copied: Err(String::new()), saved: None, has_png: false };
    super::open_notice(finish::Made { outcome, png: None, text: Some(TextRead::Reading) }, on, &monitors, cx);
    let view = cx.try_global::<super::NoticeHost>().map(|n| n.handle);
    if let Some(view) = view {
        let stop = StopWithNotice(stop.clone());
        let _ = view.update(cx, |v, _, _| v.stop = Some(stop));
    }
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<Result<String, Result<String, Unread>>>();
    let many = paths.len();
    let spawned = std::thread::Builder::new().name("rf-file-text".into()).spawn(move || {
        let mut read = Vec::new();
        for (i, path) in paths.iter().enumerate() {
            if many > 1 {
                let _ = tx.unbounded_send(Ok(format!("{} / {many}", i + 1)));
            }
            let mut said = |page: u32, pages: u32| {
                if pages > 1 {
                    let file = if many > 1 { format!("{} / {many}, ", i + 1) } else { String::new() };
                    let _ = tx.unbounded_send(Ok(format!("{file}{}", crate::t!("Sayfa {x} / {y}").replace("{x}", &page.to_string()).replace("{y}", &pages.to_string()))));
                }
            };
            read.push(filetext::read(path, None, &stop, &mut said));
            if stop.load(Ordering::Relaxed) {
                break;
            }
        }
        super::note_languages();
        let _ = tx.unbounded_send(Err(together(read)));
    });
    if let Err(e) = spawned {
        log::warn!("text of a file: {e}");
        return super::work_end(cx);
    }
    cx.spawn(async move |cx| {
        use futures::StreamExt;
        let mut answer = Err(Unread::Failed("the reading ended".into()));
        while let Some(m) = rx.next().await {
            match m {
                Ok(progress) => {
                    if let Some(view) = view {
                        let _ = view.update(cx, |v, _, cx| {
                            v.progress = Some(progress);
                            cx.notify();
                        });
                    }
                }
                Err(done) => answer = done,
            }
        }
        let said = match answer {
            // (the notice was closed: nothing is copied)
            Err(Unread::Stopped) => return cx.update(super::work_end),
            Ok(text) => {
                let said = notice::copy(text.clone()).await;
                if matches!(said, TextRead::Copied { .. }) {
                    texts::remember(text);
                }
                said
            }
            Err(Unread::NoLanguage) => TextRead::NoLanguage,
            Err(e) => {
                log::warn!("text of a file: {e:?}");
                if e == Unread::Password { TextRead::Password } else { plan::TextRead::Failed }
            }
        };
        if let Some(view) = view {
            let _ = view.update(cx, |v, _, cx| v.answer(said, cx));
        }
        cx.update(super::work_end);
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn several_files_make_one_text() {
        let ok = |t: &str| Ok(t.to_string());
        let bad = || Err(Unread::Failed("x".into()));
        assert_eq!(together(vec![ok("a"), ok(" "), ok("b")]).unwrap(), "a\r\n\r\nb");
        assert_eq!(together(vec![bad(), ok("b")]).unwrap(), "b", "one that could not be read is left out");
        assert_eq!(together(vec![ok("")]).unwrap(), "");
        assert_eq!(together(vec![bad(), Err(Unread::Password)]), Err(Unread::Password));
        assert_eq!(together(vec![ok("a"), Err(Unread::Stopped)]), Err(Unread::Stopped));
    }
}
