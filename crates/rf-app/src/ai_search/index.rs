//! One encrypted snapshot per selected folder. A search refreshes that folder,
//! so the name index cannot silently opt other drives into content indexing.
use super::{extract, providers::Encoder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::SystemTime,
};
use zeroize::Zeroizing;

const MAX_ENTRIES: usize = 20_000;
const MAX_PASSAGES: usize = 4096;
const MAX_FLOATS: usize = 2_000_000;
const MAX_CACHE: u64 = 64 << 20;
static WRITER: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

#[cfg(test)]
#[path = "index_tests.rs"]
mod tests;

#[derive(Default)]
pub(super) struct Control {
    pub paused: AtomicBool,
    pub stopped: AtomicBool,
}

impl Control {
    pub fn ready(&self) -> bool {
        while self.paused.load(Ordering::Relaxed) && !self.stopped.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(120));
        }
        !self.stopped.load(Ordering::Relaxed)
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Passage {
    text: String,
    page: Option<u32>,
    vector: Vec<f32>,
}

impl Passage {
    pub fn new(text: String, page: Option<u32>) -> Self {
        Self { text, page, vector: vec![] }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
struct Revision {
    len: u64,
    changed: SystemTime,
    created: SystemTime,
}

#[derive(Serialize, Deserialize)]
struct Document {
    revision: Revision,
    parts: Vec<Passage>,
}

#[derive(Default, Serialize, Deserialize)]
struct Index {
    encoder: String,
    files: BTreeMap<PathBuf, Document>,
}

#[derive(Clone)]
pub(super) struct Hit {
    pub path: PathBuf,
    pub excerpt: String,
    pub page: Option<u32>,
    score: f32,
    revision: Revision,
}

impl Hit {
    pub fn accessible(&self) -> bool {
        revision(&self.path) == Some(self.revision)
    }
}

#[derive(Default)]
pub(super) struct Results {
    pub hits: Vec<Hit>,
    pub skipped: usize,
    pub count: usize,
    pub limited: bool,
    pub offline: bool,
}

fn plain(m: &fs::Metadata) -> bool {
    // Reject junctions and cloud placeholders, including recall-on-open and recall-on-data-access.
    m.file_attributes() & (0x400 | 0x1000 | 0x40000 | 0x400000) == 0
}

fn local_folder(dir: &Path) -> bool {
    dir.is_absolute()
        && !rf_win::drives::is_network_path(dir)
        && dir.ancestors().all(|d| fs::symlink_metadata(d).is_ok_and(|m| m.is_dir() && plain(&m)))
}

fn revision(path: &Path) -> Option<Revision> {
    if !local_folder(path.parent()?) {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if !plain(&meta) || !meta.is_file() || meta.len() > 16 << 20 {
        return None;
    }
    // Opening for read also checks the current account's permissions on a cache hit.
    let file = fs::File::open(path).ok()?;
    let checked = file.metadata().ok()?;
    Some(Revision { len: checked.len(), changed: checked.modified().ok()?, created: checked.created().ok()? })
}

pub(super) fn cache(root: &Path) -> io::Result<PathBuf> {
    let dir = std::env::var_os("RUSTYFILES_CONFIG_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::data_local_dir().map(|d| d.join("rustyfiles")))
        .ok_or(io::ErrorKind::NotFound)?;
    let id = Sha256::digest(root.as_os_str().as_encoded_bytes());
    Ok(dir.join("document-search").join(format!("{id:x}.idx")))
}

pub(super) fn clear(path: &Path) -> io::Result<()> {
    let _guard = WRITER.lock();
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

pub(super) fn clear_all(path: &Path) -> io::Result<()> {
    let _guard = WRITER.lock();
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    if !dir.try_exists()? {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name
            .to_str()
            .and_then(|n| n.strip_suffix(".idx"))
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            && entry.file_type()?.is_file()
        {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

fn load(path: &Path) -> Option<Index> {
    let m = fs::symlink_metadata(path).ok()?;
    if !plain(&m) || m.len() > MAX_CACHE {
        return None;
    }
    let plain = Zeroizing::new(rf_win::user_data::crypt(&fs::read(path).ok()?, false).ok()?);
    serde_json::from_slice(&plain).ok()
}

fn save(path: &Path, index: &Index) -> io::Result<()> {
    let plain = Zeroizing::new(serde_json::to_vec(index)?);
    if plain.len() as u64 >= MAX_CACHE {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let encrypted = rf_win::user_data::crypt(&plain, true)?;
    fs::create_dir_all(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut f = fs::File::create_new(&temp)?;
    let result = f.write_all(&encrypted).and_then(|_| f.sync_all());
    drop(f);
    let result = result.and_then(|_| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

fn cosine(a: &[f32], b: &[f32]) -> Option<f32> {
    if a.len() != b.len() || a.is_empty() {
        return None;
    }
    let dot = |x: &[f32], y: &[f32]| x.iter().zip(y).map(|(i, j)| i * j).sum::<f32>();
    let score = dot(a, b) / (dot(a, a) * dot(b, b)).sqrt();
    score.is_finite().then_some(score.clamp(-1., 1.))
}

struct Query {
    original: String,
    words: Vec<String>,
    related: Vec<String>,
    vector: Vec<f32>,
}

impl Query {
    fn rank(&self, path: &Path, doc: &Document) -> Option<Hit> {
        let mut best: Option<Hit> = None;
        for part in &doc.parts {
            let text = part.text.to_lowercase();
            let exact = text.find(&self.original);
            let words = self.words.iter().filter(|w| text.contains(w.as_str())).count();
            let related = self.related.iter().filter(|w| text.contains(w.as_str())).count();
            let similarity = cosine(&self.vector, &part.vector).filter(|s| *s >= 0.25).unwrap_or_default();
            let score = if exact.is_some() { 10.0 } else { 0.0 }
                + words as f32 / self.words.len().max(1) as f32
                + related.min(6) as f32 * 0.35
                + similarity * 2.;
            if score <= 0.0 || best.as_ref().is_some_and(|b| b.score >= score) {
                continue;
            }
            let pos = exact
                .or_else(|| self.related.iter().chain(&self.words).find_map(|w| text.find(w)))
                .map(|i| text[..i].chars().count())
                .unwrap_or(0);
            let start = if pos < 145 { 0 } else { pos.saturating_sub(72) };
            let mut excerpt: String = part.text.chars().skip(start).take(210).collect();
            if start > 0 {
                excerpt.insert(0, '…');
            }
            if part.text.chars().count() > start + 210 {
                excerpt.push('…');
            }
            best = Some(Hit { path: path.to_owned(), excerpt, page: part.page, score, revision: doc.revision });
        }
        best
    }
}

pub(super) fn search(
    root: &Path,
    cache: &Path,
    query: &str,
    related: Vec<String>,
    encoder: Option<&dyn Encoder>,
    control: &Control,
) -> io::Result<Results> {
    let _lock = WRITER.try_lock().ok_or(io::ErrorKind::WouldBlock)?;
    if !local_folder(root) || query.trim().is_empty() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut index = load(cache).unwrap_or_default();
    let mut results = Results::default();
    let mut dirty = false;
    let mut pending = vec![root.to_path_buf()];
    let mut seen = std::collections::HashSet::new();
    let (mut entries, mut passages) = (0, 0);
    'scan: while let Some(dir) = pending.pop() {
        if !local_folder(&dir) {
            continue;
        }
        let Ok(children) = fs::read_dir(&dir) else {
            results.skipped += 1;
            continue;
        };
        for item in children {
            if !control.ready() {
                break 'scan;
            }
            entries += 1;
            if entries > MAX_ENTRIES || passages >= MAX_PASSAGES {
                results.limited = true;
                break 'scan;
            }
            let Ok(item) = item else {
                results.skipped += 1;
                continue;
            };
            let path = item.path();
            let Ok(m) = item.metadata() else {
                results.skipped += 1;
                continue;
            };
            if !plain(&m) || m.file_attributes() & 6 != 0 || path.to_str().is_none() {
                continue;
            }
            if m.is_dir() {
                pending.push(path);
                continue;
            }
            if !extract::supported(&path) {
                continue;
            }
            let Some(rev) = revision(&path) else {
                results.skipped += 1;
                continue;
            };
            if index.files.get(&path).is_none_or(|doc| doc.revision != rev) {
                let Some(parts) = extract::read(&path, control) else {
                    results.skipped += 1;
                    continue;
                };
                if revision(&path) != Some(rev) {
                    results.skipped += 1;
                    continue;
                }
                index.files.insert(path.clone(), Document { revision: rev, parts });
                dirty = true;
            }
            passages += index.files[&path].parts.len();
            seen.insert(path);
        }
    }
    if !control.ready() {
        if dirty {
            save(cache, &index)?;
        }
        return Err(io::ErrorKind::Interrupted.into());
    }
    dirty |= seen.len() != index.files.len();
    index.files.retain(|p, _| seen.contains(p));
    let mut vector = Vec::new();
    if let Some(model) = encoder {
        if let Some(q) = model.encode(&[query]).and_then(|v| v.into_iter().next()).filter(|q| cosine(q, q).is_some()) {
            if index.encoder != model.id() {
                for p in index.files.values_mut().flat_map(|doc| &mut doc.parts) {
                    p.vector.clear();
                }
                index.encoder = model.id().into();
                dirty = true;
            }
            let mut budget = MAX_FLOATS;
            'vectors: for (path, doc) in &mut index.files {
                if revision(path) != Some(doc.revision) {
                    continue;
                }
                for batch in doc.parts.chunks_mut(8) {
                    if !control.ready() {
                        break 'vectors;
                    }
                    if q.len() * batch.len() > budget {
                        results.limited = true;
                        break 'vectors;
                    }
                    budget -= q.len() * batch.len();
                    if batch.iter().all(|p| p.vector.len() == q.len()) {
                        continue;
                    }
                    let input: Vec<_> = batch.iter().map(|p| p.text.as_str()).collect();
                    let Some(vecs) =
                        model.encode(&input).filter(|v| v.len() == batch.len() && v.iter().all(|v| cosine(&q, v).is_some()))
                    else {
                        results.offline = true;
                        break 'vectors;
                    };
                    for (part, v) in batch.iter_mut().zip(vecs) {
                        part.vector = v;
                    }
                    dirty = true;
                }
            }
            vector = q;
        } else {
            results.offline = true;
        }
    }
    if dirty {
        save(cache, &index)?;
    }
    if !control.ready() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let original = query.trim().to_lowercase();
    let words = original.split(|ch: char| !ch.is_alphanumeric()).filter(|w| w.chars().count() > 2).map(str::to_string).collect();
    let q = Query { original, words, related, vector };
    results.count = index.files.len();
    results.hits = index.files.iter().filter_map(|(path, doc)| q.rank(path, doc)).filter(Hit::accessible).collect();
    results.hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    if results.hits.len() > 40 {
        results.limited = true;
        results.hits.truncate(40);
    }
    Ok(results)
}
