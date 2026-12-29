//! The colours of the organizer's highlight rules behind the files of the list (issue 4238). They are worked out when the entries or
//! the rules change, never while rows are drawn: a row only looks its name up.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::*;
use rf_core::Entry;
use rf_core::organize::{FileFact, Highlighter, highlight_color};

use super::{FolderView, entry_heat, now_ms};

/// Up to this many entries are looked at at once, so that a folder opens with its colours; more of them on a background thread.
const AT_ONCE: usize = 2_000;

/// The coloured files: by folder (search results come from several), then by name. Names and not places in the list, so that the
/// colours stay right while the next ones are being worked out.
type Found = HashMap<PathBuf, HashMap<Arc<str>, u32>>;

#[derive(Default)]
pub(super) struct Highlights {
    /// The entries (`entries_gen`) and the rules (`Organizer::generation`) `found` was made for.
    seen: Option<(u64, u64)>,
    found: Found,
    task: Option<Task<()>>,
}

/// `parents`: the folder of each entry, empty when all of them are in `dir`.
fn find(rules: &Highlighter, entries: &[Entry], parents: &[Arc<Path>], dir: Option<&Path>, now: i64) -> Found {
    let mut out = Found::new();
    // the folder of the entry before, its rules
    let mut at: Option<(&Path, Vec<_>)> = None;
    for (i, e) in entries.iter().enumerate() {
        let Some(folder) = parents.get(i).map(|p| &**p).or(dir) else { continue };
        if at.as_ref().is_none_or(|(f, _)| *f != folder) {
            at = Some((folder, rules.for_dir(folder)));
        }
        let Some((_, here)) = at.as_ref().filter(|(_, r)| !r.is_empty() && !e.is_dir()) else { continue };
        // (the conditions read the name, not the path)
        let mut fact = FileFact::new(PathBuf::new(), e.size, e.modified_ms, e.created_ms, crate::organizer::classify(&e.ext));
        fact.name = e.name.to_string();
        if let Some(color) = highlight_color(here, &fact, now) {
            if !out.contains_key(folder) {
                out.insert(folder.to_path_buf(), HashMap::new());
            }
            out.get_mut(folder).unwrap().insert(e.name.clone(), color);
        }
    }
    out
}

/// A rule's colour as the fill of an item's box: as light as the heatmap's, so that the name and the selection read as before.
fn fill(color: u32, dark: bool) -> Hsla {
    let mut c: Hsla = rgb(color).into();
    c.a = if dark { 0.26 } else { 0.24 };
    c
}

impl FolderView {
    /// Called once per frame: two numbers are compared, and only a change of the entries or the rules makes the colours again. Not in
    /// an Open/Save window, where a tinted tile was taken for a selected one (issue 7623).
    pub(super) fn ensure_highlights(&mut self, cx: &mut Context<Self>) {
        // (one at a time: when it is done the next frame sees whether something changed meanwhile)
        if self.picking || self.highlights.task.is_some() {
            return;
        }
        let organizer = crate::organizer::state(cx);
        let key = (self.entries_gen, organizer.generation);
        let many = self.entries.len() > AT_ONCE;
        // (a big folder still being read changes with every batch: its colours come when it is all there)
        if self.highlights.seen == Some(key) || (many && self.loading) {
            return;
        }
        let rules = Highlighter::new(&organizer.file.rules);
        self.highlights.seen = Some(key);
        let dir = self.location().path().map(Path::to_path_buf);
        if rules.is_empty() || (self.parents.is_empty() && dir.as_ref().is_none_or(|d| rules.for_dir(d).is_empty())) {
            self.highlights.found = Found::new();
            return;
        }
        if !many {
            self.highlights.found = find(&rules, &self.entries, &self.parents, dir.as_deref(), now_ms());
            return;
        }
        let (entries, parents) = (self.entries.clone(), self.parents.clone());
        self.highlights.task = Some(cx.spawn(async move |this, cx| {
            let found = cx.background_spawn(async move { find(&rules, &entries, &parents, dir.as_deref(), now_ms()) }).await;
            let _ = this.update(cx, |v, cx| {
                v.highlights.found = found;
                v.highlights.task = None;
                cx.notify();
            });
        }));
    }

    /// The fill of an item's box: a highlight rule's colour, else the "Recent changes heatmap" (`heat_now`: it is on).
    pub(super) fn tint_of(&self, ei: u32, heat_now: Option<i64>, dark: bool) -> Option<Hsla> {
        let e = &self.entries[ei as usize];
        let rule = || self.highlights.found.get(self.parent_of(ei)?)?.get(&e.name).copied();
        let color = if self.highlights.found.is_empty() || e.is_dir() { None } else { rule() };
        color.map(|c| fill(c, dark)).or_else(|| heat_now.and_then(|now| entry_heat(e, now, dark)))
    }
}

#[cfg(test)]
mod tests {
    // (not `use super::*`: gpui's own `test` attribute would come with it)
    use super::find;
    use rf_core::organize::{Action, Condition, Highlighter, Rule};
    use rf_core::{Entry, EntryKind};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    #[test]
    fn colours_go_to_files_by_folder_and_name() {
        let rule = Rule {
            name: "r".into(),
            folder: PathBuf::from(r"D:\In"),
            conditions: vec![Condition::Extension { list: vec!["pdf".into()] }],
            action: Action::Highlight { color: 0xFF9F0A },
            ..Rule::default()
        };
        let rules = Highlighter::new(&[rule]);
        let entry = |name: &str, kind| Entry::new(name, kind, 1, 0, 0, 0);
        let list = [entry("a.pdf", EntryKind::File), entry("b.txt", EntryKind::File), entry("c.pdf", EntryKind::Dir), entry("a.pdf", EntryKind::File)];
        let (here, other) = (Path::new(r"D:\In"), Path::new(r"D:\Other"));
        let found = find(&rules, &list[..3], &[], Some(here), 0);
        assert_eq!(found.len(), 1);
        assert_eq!(found[here].iter().map(|(n, c)| (&**n, *c)).collect::<Vec<_>>(), [("a.pdf", 0xFF9F0A)], "no folder, no other type");
        // search results: the same name in two folders
        let parents: Vec<Arc<Path>> = [here, here, here, other].map(Arc::from).to_vec();
        let found = find(&rules, &list, &parents, None, 0);
        assert!(found.contains_key(here) && !found.contains_key(other));
        assert!(find(&rules, &list[..3], &[], Some(other), 0).is_empty());
    }
}
