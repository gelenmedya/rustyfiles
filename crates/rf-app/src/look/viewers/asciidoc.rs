//! AsciiDoc shown as a page, instead of the raw text the text viewer would show.

use gpui::*;
use super::document::DocView;

use crate::look::asciidoc;
use crate::look::viewer::{Prepared, Probe, Viewer};

#[derive(Default)]
pub struct AsciiDocViewer {
    view: Option<Entity<DocView>>,
}

impl Viewer for AsciiDocViewer {
    fn name(&self) -> &'static str {
        "asciidoc"
    }
    fn priority(&self) -> i32 {
        // ahead of the plain text viewer, with Markdown
        -4
    }
    fn can_handle(&self, f: &Probe) -> bool {
        f.is_file() && asciidoc::is_ext(&f.ext)
    }
    fn prepare(&mut self, f: &Probe, cx: &mut App) -> Prepared {
        let path = f.path.clone();
        self.view = Some(DocView::load(cx, move || {
            let source = super::markdown::read(&path).map_err(|e| e.to_string())?;
            let md = asciidoc::to_markdown(&source);
            Ok(super::markdown::parse(&md))
        }));
        Prepared::new((900.0, 760.0), super::file_name(&f.path))
    }
    fn render(&mut self, _window: &mut Window, _cx: &mut App) -> AnyElement {
        match &self.view {
            Some(v) => v.clone().into_any_element(),
            None => div().into_any_element(),
        }
    }
    fn cleanup(&mut self) {
        self.view = None;
    }
}
