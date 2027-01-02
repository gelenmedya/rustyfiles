//! KDL, SDL and CentrMark shown as a nested list or as a page, instead of the raw text
//! the text viewer would show. A file the parser cannot follow is shown as its source.

use gpui::*;
use super::document::DocView;

use crate::look::structured;
use crate::look::viewer::{Prepared, Probe, Viewer};

#[derive(Default)]
pub struct StructuredViewer {
    view: Option<Entity<DocView>>,
}

impl Viewer for StructuredViewer {
    fn name(&self) -> &'static str {
        "structured"
    }
    fn priority(&self) -> i32 {
        // ahead of the plain text viewer, with Markdown
        -4
    }
    fn can_handle(&self, f: &Probe) -> bool {
        f.is_file() && structured::is_ext(&f.ext)
    }
    fn prepare(&mut self, f: &Probe, cx: &mut App) -> Prepared {
        let path = f.path.clone();
        let ext = f.ext.clone();
        self.view = Some(DocView::load(cx, move || {
            let source = super::markdown::read(&path).map_err(|e| e.to_string())?;
            let md = structured::to_markdown(&ext, &source);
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
