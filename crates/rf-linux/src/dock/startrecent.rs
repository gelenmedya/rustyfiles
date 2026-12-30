//! "Recommended" on the Start home page: the pure choice is the Windows one; Linux has no recent `.lnk` list yet.

use std::path::{Path, PathBuf};

use crate::toasts::{self, Ago};

pub const LIMIT: usize = 6;
pub const SCAN: usize = 40;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    File(PathBuf),
    App(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub name: String,
    pub source: Source,
    pub at_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    Ago(Ago),
    Added,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pick {
    pub name: String,
    pub source: Source,
    pub at_ms: i64,
    pub when: When,
}

fn same(a: &Source, b: &Source) -> bool {
    match (a, b) {
        (Source::File(x), Source::File(y)) => x == y,
        (Source::App(x), Source::App(y)) => x == y,
        _ => false,
    }
}

pub fn choose(mut candidates: Vec<Candidate>, now_ms: i64, limit: usize, day_of: impl Fn(i64) -> i64, exists: impl Fn(&Candidate) -> bool) -> Vec<Pick> {
    candidates.sort_by(|a, b| b.at_ms.cmp(&a.at_ms).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    let today = day_of(now_ms);
    let mut out: Vec<Pick> = Vec::new();
    for c in candidates {
        if out.len() >= limit {
            break;
        }
        if c.name.trim().is_empty() || c.at_ms <= 0 || out.iter().any(|p| same(&p.source, &c.source)) || !exists(&c) {
            continue;
        }
        let when = match c.source {
            Source::App(_) => When::Added,
            Source::File(_) => When::Ago(toasts::ago((now_ms - c.at_ms) / 1000, today, day_of(c.at_ms))),
        };
        out.push(Pick { name: c.name, source: c.source, at_ms: c.at_ms, when });
    }
    out
}

pub fn list_links(_dir: &Path, _scan: usize) -> Vec<(i64, PathBuf)> {
    Vec::new()
}

pub fn candidates_from(links: &[(i64, PathBuf)], mut resolve: impl FnMut(&Path) -> Option<PathBuf>) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = Vec::new();
    for (at_ms, link) in links {
        let Some(target) = resolve(link).filter(|t| !t.as_os_str().is_empty()) else { continue };
        let Some(name) = target.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
        let source = Source::File(target);
        if out.iter().any(|c| same(&c.source, &source)) {
            continue;
        }
        out.push(Candidate { name, source, at_ms: *at_ms });
    }
    out
}

pub fn is_local(_path: &Path) -> bool {
    true
}

pub fn still_there(c: &Candidate) -> bool {
    match &c.source {
        Source::File(p) => std::fs::metadata(p).is_ok_and(|m| m.is_file()),
        Source::App(_) => true,
    }
}

pub fn recent_dir() -> Option<PathBuf> {
    crate::recent::dir()
}

pub fn recent_tracking_on() -> bool {
    true
}

pub const BATCH: usize = 6;

pub fn gather(links: &[(i64, PathBuf)], batch: usize, want: usize, mut resolve_batch: impl FnMut(&[(i64, PathBuf)]) -> Option<Vec<Candidate>>, exists: impl Fn(&Candidate) -> bool) -> Vec<Candidate> {
    let mut out = Vec::new();
    let batch = batch.max(1);
    for chunk in links.chunks(batch) {
        if out.len() >= want {
            break;
        }
        let Some(cands) = resolve_batch(chunk) else { break };
        for c in cands {
            if out.len() >= want {
                break;
            }
            if exists(&c) {
                out.push(c);
            }
        }
    }
    out
}

pub fn taken_off(c: &Candidate, removed: &[(PathBuf, i64)]) -> bool {
    removed.iter().any(|(p, at)| c.at_ms <= *at && same(&c.source, &Source::File(p.clone())))
}

pub fn recent_candidates(wanted: impl Fn(&Candidate) -> bool) -> Vec<Candidate> {
    candidates_from_items(crate::recent::items(SCAN)).into_iter().filter(wanted).collect()
}

fn candidates_from_items(items: Vec<(PathBuf, i64)>) -> Vec<Candidate> {
    items
        .into_iter()
        .filter_map(|(path, at_ms)| {
            if at_ms <= 0 {
                return None;
            }
            let name = path.file_name()?.to_string_lossy().into_owned();
            if name.trim().is_empty() {
                return None;
            }
            Some(Candidate { name, source: Source::File(path), at_ms })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_items_become_recommended_file_candidates() {
        let items = vec![
            (PathBuf::from("/home/u/Report.pdf"), 200),
            (PathBuf::from("/"), 300),
            (PathBuf::from("/home/u/zero.txt"), 0),
        ];
        assert_eq!(
            candidates_from_items(items),
            vec![Candidate {
                name: "Report.pdf".into(),
                source: Source::File(PathBuf::from("/home/u/Report.pdf")),
                at_ms: 200,
            }]
        );
    }

    #[test]
    fn recent_candidates_from_an_xbel_file_are_ready_for_choose() {
        let d = std::env::temp_dir().join(format!("rf-startrecent-xbel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let file = d.join("recently-used.xbel");
        std::fs::write(
            &file,
            r#"<?xml version="1.0"?><xbel version="1.0">
  <bookmark href="file:///tmp/report.pdf" modified="2025-01-02T00:00:00Z"/>
  <bookmark href="sftp://host/x.txt" modified="2025-01-03T00:00:00Z"/>
</xbel>"#,
        )
        .unwrap();
        let got = candidates_from_items(crate::recent::items_at(&file, SCAN));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].name, "report.pdf");
        assert_eq!(got[0].source, Source::File(PathBuf::from("/tmp/report.pdf")));
        assert!(crate::recent::items_at(&d.join("missing.xbel"), SCAN).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}
