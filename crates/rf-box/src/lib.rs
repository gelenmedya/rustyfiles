//! Desktop collection box — data layer (ported from DCX's `dcx-organizer`).
//!
//! # Model
//!
//! Explorer's desktop stays native: the box neither hides its icons nor paints a desktop of its own. What it owns is a physical
//! **collection library** ([`Config::library_dir`], default `Documents\dcx收纳`):
//!
//! * the 「桌面」 tab lists items still on the real desktop;
//! * collecting an item **moves it into the library**, so Explorer stops showing it on the desktop; the file itself is not deleted;
//! * releasing an item **moves it back to the desktop root**;
//! * categories inside the library are virtual metadata: extension rules (`categories[].exts`) file everything unmatched and a manual
//!   choice (`overrides`: normalised path → category key) wins.
//!
//! `excluded` and `hidden` are legacy manifest keys from older DCX builds. They are still parsed and pruned so hand-edited documents
//! keep working, but the collection model clears them as files move. [`Organizer::snapshot`] also unhides files hidden by the old
//! per-file migration once.
//!
//! Every field added since v1 is `#[serde(default)]` so an existing document keeps working. The file path is the caller's
//! ([`Config::load_from`] / [`Config::save_to`]): the app keeps it in its own config folder, and it may import DCX's
//! `organizer.toml` once so an existing library and manual categories carry over.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Key of the catch-all category. Everything unmatched lands here.
pub const CATCH_ALL: &str = "other";
/// Built-in category for desktop folders. Folders are classified by type, not by extension, so this key has no `exts`.
pub const FOLDER: &str = "folder";
/// Name of the default library folder under Documents (kept the same as DCX so both programs see one library).
pub const LIBRARY_NAME: &str = "dcx收纳";
/// Consecutive unreachable refreshes before a manifest key is dropped.
pub const PRUNE_MISSES: u8 = 3;

/// Column the file list is sorted by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortKey {
    #[default]
    Name,
    Size,
    Modified,
    Type,
}

impl SortKey {
    /// The order the sort control cycles through.
    pub const ALL: [SortKey; 4] = [SortKey::Name, SortKey::Size, SortKey::Modified, SortKey::Type];

    pub fn next(self) -> SortKey {
        match self {
            SortKey::Name => SortKey::Size,
            SortKey::Size => SortKey::Modified,
            SortKey::Modified => SortKey::Type,
            SortKey::Type => SortKey::Name,
        }
    }
}

/// File list presentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewMode {
    #[default]
    List,
    Grid,
}

/// One category: a tab in the panel plus the extensions that feed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Category {
    /// Stable id — neither the manifest nor anything on disk depends on the label, so renaming a tab is free.
    pub key: String,
    /// What the tab and the settings row show.
    pub label: String,
    /// Lowercase extensions without the dot. Empty for the catch-all.
    #[serde(default)]
    pub exts: Vec<String>,
}

impl Category {
    pub fn new(key: &str, label: &str, exts: &[&str]) -> Self {
        Category { key: key.to_string(), label: label.to_string(), exts: exts.iter().map(|e| e.to_ascii_lowercase()).collect() }
    }
}

/// Parsed `box.toml` (DCX's `organizer.toml` fields this side uses; unknown DCX keys are ignored on import).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// Items without a manual choice are filed by the extension rules.
    #[serde(default = "yes")]
    pub auto_classify: bool,
    /// Category rules, in tab order. The catch-all is always kept last.
    #[serde(default = "default_categories")]
    pub categories: Vec<Category>,
    /// Manual category assignments: normalised path → category key.
    #[serde(default)]
    pub overrides: BTreeMap<String, String>,
    /// Legacy: items the old view pulled out of the box. Kept so old documents still parse; the library model ignores it.
    #[serde(default)]
    pub excluded: BTreeSet<String>,
    /// Legacy: desktop items old builds hid with `FILE_ATTRIBUTE_HIDDEN`, so they can be put back as they were.
    #[serde(default)]
    pub hidden: BTreeSet<String>,
    /// Root of the physical collection. Missing/empty = Documents\dcx收纳.
    #[serde(default)]
    pub library_root: Option<String>,
    #[serde(default)]
    pub sort_by: SortKey,
    #[serde(default)]
    pub sort_desc: bool,
    #[serde(default)]
    pub view_mode: ViewMode,
    /// Show files that were hidden by someone else (system/other tools).
    #[serde(default)]
    pub show_hidden: bool,
    /// Glob-ish basename/extension patterns never shown in the box.
    #[serde(default = "default_ignore")]
    pub ignore: Vec<String>,
    /// Open on a single click instead of a double click.
    #[serde(default)]
    pub single_click_open: bool,
    /// Ask before sending files to the Recycle Bin.
    #[serde(default = "yes")]
    pub confirm_delete: bool,
    /// Show the modification time in each row.
    #[serde(default = "yes")]
    pub show_time: bool,
    /// Show the size (or 「文件夹」 for directories) in each row.
    #[serde(default = "yes")]
    pub show_size: bool,
    /// List directories in the panel at all.
    #[serde(default = "yes")]
    pub show_folders: bool,
    /// Drop the extension from displayed file names, like Explorer's 「隐藏已知文件类型的扩展名」.
    #[serde(default)]
    pub hide_ext: bool,
}

fn yes() -> bool {
    true
}

impl Default for Config {
    fn default() -> Self {
        Config {
            auto_classify: true,
            categories: default_categories(),
            overrides: BTreeMap::new(),
            excluded: BTreeSet::new(),
            hidden: BTreeSet::new(),
            library_root: None,
            sort_by: SortKey::Name,
            sort_desc: false,
            view_mode: ViewMode::List,
            show_hidden: false,
            ignore: default_ignore(),
            single_click_open: false,
            confirm_delete: true,
            show_time: true,
            show_size: true,
            show_folders: true,
            hide_ext: false,
        }
    }
}

pub fn default_ignore() -> Vec<String> {
    vec!["desktop.ini".into(), "thumbs.db".into(), "~$*".into(), "*.tmp".into(), "*.crdownload".into(), "*.part".into()]
}

/// Fresh install: five real categories plus the catch-all.
pub fn default_categories() -> Vec<Category> {
    vec![
        Category::new(FOLDER, "文件夹", &[]),
        Category::new(
            "doc",
            "文档",
            &[
                "doc", "docx", "xls", "xlsx", "ppt", "pptx", "pdf", "txt", "md", "rtf", "csv", "wps", "et", "dps", "odt", "ods", "odp",
                "epub", "caj", "tex", "json", "xml", "yaml", "yml", "log", "ini",
            ],
        ),
        Category::new(
            "image",
            "图片",
            &["png", "jpg", "jpeg", "gif", "bmp", "webp", "svg", "ico", "tif", "tiff", "heic", "raw", "psd", "cr2", "nef", "ai", "eps", "avif"],
        ),
        Category::new("archive", "压缩", &["zip", "rar", "7z", "tar", "gz", "bz2", "xz", "zst", "iso", "cab", "001"]),
        Category::new(
            "media",
            "音视频",
            &[
                "mp3", "wav", "flac", "aac", "m4a", "ogg", "wma", "mp4", "mkv", "avi", "mov", "wmv", "flv", "webm", "m4v", "m2ts", "mts",
                "m4p", "mid", "aiff",
            ],
        ),
        Category::new(
            "app",
            "程序",
            &["exe", "msi", "msix", "appx", "bat", "cmd", "ps1", "lnk", "url", "reg", "apk", "deb", "jar"],
        ),
        Category::new(CATCH_ALL, "其它", &[]),
    ]
}

impl Config {
    /// The physical collection root. Files here are "in the box"; they are no longer on the desktop, so Explorer does not show
    /// them there.
    pub fn library_dir(&self) -> PathBuf {
        if let Some(root) = self.library_root.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return PathBuf::from(root);
        }
        let docs = rf_win::known::KnownFolder::Documents
            .path()
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Documents")))
            .unwrap_or_else(|| PathBuf::from("."));
        docs.join(LIBRARY_NAME)
    }

    /// Load, repairing anything a hand edit could have broken.
    ///
    /// An unparseable document falls back to defaults **in memory only**: `false` is returned so the caller marks the file
    /// read-only and the next save cannot replace the user's categories, overrides and custom library path with defaults.
    pub fn load_from(path: &Path) -> (Config, bool) {
        let (mut cfg, ok) = match std::fs::read_to_string(path) {
            Ok(text) => match toml::from_str::<Config>(&text) {
                Ok(c) => (c, true),
                Err(e) => {
                    eprintln!("[rf-box] parse {path:?} failed ({e}); using defaults (read-only)");
                    (Config::default(), false)
                }
            },
            // (a file that is there but cannot be read is not replaced with defaults on the next save either)
            Err(e) if e.kind() == io::ErrorKind::NotFound => (Config::default(), true),
            Err(e) => {
                eprintln!("[rf-box] cannot read {path:?} ({e}); using defaults (read-only)");
                (Config::default(), false)
            }
        };
        cfg.repair();
        (cfg, ok)
    }

    /// Save atomically: a temp file next to the document, then a rename. A failed write leaves the old document intact.
    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self).map_err(io::Error::other)?;
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        std::fs::write(&tmp, text.as_bytes())?;
        std::fs::rename(&tmp, path)
    }

    /// Normalise a document after a hand edit or a programmatic change: unique keys, lowercase extensions, catch-all last,
    /// valid ranges.
    pub fn repair(&mut self) {
        if self.categories.is_empty() {
            self.categories = default_categories();
        }
        for c in &mut self.categories {
            if c.label.trim().is_empty() {
                c.label = c.key.clone();
            }
            if c.key.trim().is_empty() {
                c.key = "custom".to_string();
            }
            c.key.retain(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-');
            if c.key.is_empty() {
                c.key = "custom".to_string();
            }
            c.exts = c.exts.iter().map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase()).filter(|e| !e.is_empty()).collect();
        }
        let mut seen = std::collections::HashSet::new();
        for c in &mut self.categories {
            let mut k = c.key.clone();
            let mut n = 2;
            while !seen.insert(k.clone()) {
                k = format!("{}_{n}", c.key);
                n += 1;
            }
            c.key = k;
        }
        // The folder category is built in. Older documents predate it; insert it exactly once so existing installs get the tab
        // without a migration step.
        match self.categories.iter().position(|c| c.key == FOLDER) {
            Some(i) => self.categories[i].exts.clear(),
            None => self.categories.insert(0, Category::new(FOLDER, "文件夹", &[])),
        }
        match self.categories.iter().position(|c| c.key == CATCH_ALL) {
            Some(i) => {
                let mut c = self.categories.remove(i);
                c.exts.clear();
                self.categories.push(c);
            }
            None => self.categories.push(Category::new(CATCH_ALL, "其它", &[])),
        }
        self.overrides.retain(|_, key| self.categories.iter().any(|c| c.key == *key));
        self.ignore = self.ignore.iter().map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()).collect();
        self.library_root = self.library_root.take().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    }

    /// Category that owns `ext`, or `None` when no rule matches.
    pub fn category_of_ext(&self, ext: &str) -> Option<&Category> {
        let ext = ext.trim_start_matches('.').to_ascii_lowercase();
        self.categories.iter().find(|c| c.key != CATCH_ALL && c.exts.iter().any(|e| *e == ext))
    }

    pub fn category(&self, key: &str) -> Option<&Category> {
        self.categories.iter().find(|c| c.key == key)
    }

    /// Move `ext` to `key`'s rule list and strip it from every other category.
    pub fn assign_ext(&mut self, key: &str, ext: &str) {
        let ext = ext.trim().trim_start_matches('.').to_ascii_lowercase();
        if ext.is_empty() {
            return;
        }
        for c in &mut self.categories {
            if c.key != key {
                c.exts.retain(|e| *e != ext);
            }
        }
        if let Some(c) = self.categories.iter_mut().find(|c| c.key == key) {
            if c.key != CATCH_ALL && !c.exts.contains(&ext) {
                c.exts.push(ext);
            }
        }
    }
}

/// The user's desktop, by known folder, so a redirected or OneDrive-backed desktop works. This **is** the box root.
pub fn desktop_dir() -> PathBuf {
    rf_win::known::KnownFolder::Desktop
        .path()
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Desktop")))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// What a panel row needs to draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    /// Lowercase extension, empty for folders.
    pub ext: String,
    pub size: u64,
    /// Unix seconds; 0 when unavailable.
    pub modified: u64,
    /// Unix seconds; 0 when unavailable.
    pub created: u64,
    /// `FILE_ATTRIBUTE_HIDDEN` was set on this item.
    pub attrs_hidden: bool,
    /// `FILE_ATTRIBUTE_SYSTEM` was set on this item.
    pub attrs_system: bool,
    /// Category assigned right now (filled by [`Organizer::snapshot`]).
    pub category: String,
    /// True when the category came from a manual override.
    pub manual: bool,
}

impl Entry {
    fn from_path(path: PathBuf) -> Option<Entry> {
        let name = path.file_name()?.to_string_lossy().to_string();
        if name.starts_with('.') {
            return None;
        }
        let meta = std::fs::symlink_metadata(&path).ok()?;
        let is_dir = meta.is_dir();
        let ext = if is_dir {
            String::new()
        } else {
            path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
        };
        let unix = |t: io::Result<SystemTime>| t.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
        let attrs = file_attributes(&path);
        Some(Entry {
            path,
            name,
            is_dir,
            ext,
            size: if is_dir { 0 } else { meta.len() },
            modified: unix(meta.modified()),
            created: unix(meta.created()),
            attrs_hidden: attrs & FILE_ATTRIBUTE_HIDDEN != 0,
            attrs_system: attrs & FILE_ATTRIBUTE_SYSTEM != 0,
            category: String::new(),
            manual: false,
        })
    }

    /// Displayed name, with the extension dropped when `hide_ext` is on.
    pub fn display_name(&self, hide_ext: bool) -> String {
        if !hide_ext || self.is_dir || self.ext.is_empty() {
            return self.name.clone();
        }
        match self.name.rfind('.') {
            Some(i) if i > 0 => self.name[..i].to_string(),
            _ => self.name.clone(),
        }
    }
}

const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

#[cfg(windows)]
fn file_attributes(path: &Path) -> u32 {
    use std::os::windows::fs::MetadataExt;
    std::fs::symlink_metadata(path).map(|m| m.file_attributes()).unwrap_or(0)
}

#[cfg(not(windows))]
fn file_attributes(_path: &Path) -> u32 {
    0
}

/// Per-tab summary for the tab strip and the footer.
#[derive(Debug, Clone, Default)]
pub struct CategoryCount {
    pub key: String,
    pub label: String,
    pub count: usize,
    pub bytes: u64,
}

/// Everything one panel frame needs, from a **single** desktop scan.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    /// Every item the view is allowed to show, already classified.
    pub items: Vec<Entry>,
    /// One row per configured category (catch-all last).
    pub counts: Vec<CategoryCount>,
}

/// Box handle: the physical collection root plus the real desktop.
#[derive(Debug, Clone)]
pub struct Organizer {
    pub cfg: Config,
    root: PathBuf,
    desktop: PathBuf,
    /// Where the document is saved. `None` for a test copy: changes stay in memory.
    config_path: Option<PathBuf>,
    /// The document could not be parsed: nothing is written over it.
    blocked: bool,
    /// Consecutive refreshes in which a manifest key was unreachable. A single miss is not enough to drop it: a network drive, a
    /// OneDrive placeholder or a drag that has just landed can be briefly invisible to `exists()`.
    missing: BTreeMap<String, u8>,
}

impl Organizer {
    /// Production: load the document at `config_path` (None: defaults, nothing saved) and use the user's real desktop.
    pub fn load(config_path: Option<&Path>) -> Organizer {
        let (cfg, ok) = match config_path {
            Some(p) => Config::load_from(p),
            None => {
                let mut c = Config::default();
                c.repair();
                (c, true)
            }
        };
        Self::open(cfg, config_path.map(Path::to_path_buf), !ok)
    }

    /// Use an already loaded document (the app imports DCX's file or a scratch copy before this), with the user's real
    /// desktop. `blocked` refuses every save so a damaged document is never written over.
    pub fn open(cfg: Config, config_path: Option<PathBuf>, blocked: bool) -> Organizer {
        let desktop = desktop_dir();
        Self::resolve(cfg, desktop, config_path, blocked)
    }

    /// Explicit roots, for tests and for a scratch "desktop" (the box must be tried without touching the real one).
    pub fn with_roots(cfg: Config, root: PathBuf, desktop: PathBuf) -> Organizer {
        let _ = std::fs::create_dir_all(&root);
        Organizer { cfg, root, desktop, config_path: None, blocked: false, missing: BTreeMap::new() }
    }

    /// Explicit roots with the library root used as given (no "inside the desktop" fallback), desktop == root.
    pub fn at(cfg: Config, root: PathBuf) -> Organizer {
        let _ = std::fs::create_dir_all(&root);
        Organizer {
            cfg,
            root: root.clone(),
            desktop: root,
            config_path: None,
            blocked: false,
            missing: BTreeMap::new(),
        }
    }

    fn resolve(mut cfg: Config, desktop: PathBuf, config_path: Option<PathBuf>, blocked: bool) -> Organizer {
        let mut root = cfg.library_dir();
        // A collection inside the desktop would itself become a desktop icon and be scanned recursively; fall back to the app data
        // directory. Report the root that is actually in use so the settings page and the box never disagree.
        if is_same_or_under(&root, &desktop) {
            eprintln!("[rf-box] library {root:?} is inside the desktop; using LOCALAPPDATA");
            root = std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
                .join("rustyfiles")
                .join("box-library");
            cfg.library_root = Some(root.to_string_lossy().to_string());
        }
        if let Err(e) = std::fs::create_dir_all(&root) {
            eprintln!("[rf-box] cannot create library {root:?}: {e}");
        }
        Organizer { cfg, root, desktop, config_path, blocked, missing: BTreeMap::new() }
    }

    /// Keep the document at `path` (test copies drive the real save path).
    pub fn with_config_path(mut self, path: Option<PathBuf>) -> Self {
        self.config_path = path;
        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn desktop(&self) -> &Path {
        &self.desktop
    }

    /// The document this box saves to, when it has one.
    pub fn config_path(&self) -> Option<&Path> {
        self.config_path.as_deref()
    }

    /// True when the document could not be read and saves are refused.
    pub fn blocked(&self) -> bool {
        self.blocked
    }

    fn scan_top(&self, dir: &Path) -> Vec<Entry> {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut out: Vec<Entry> = rd.filter_map(|e| e.ok()).filter_map(|e| Entry::from_path(e.path())).collect();
        out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        out
    }

    /// Every item in the collection (no view filtering).
    pub fn items(&self) -> Vec<Entry> {
        self.scan_top(&self.root)
    }

    /// Top-level items still on the real desktop, i.e. not collected yet. These are what the 「桌面」 tab shows.
    pub fn desktop_items(&self) -> Vec<Entry> {
        let mut out: Vec<Entry> = self.scan_top(&self.desktop).into_iter().filter(|e| self.ui_visible(e)).collect();
        for e in &mut out {
            e.category = self.classify(e);
            e.manual = self.is_manual(e);
        }
        out
    }

    /// Direct children of `dir`, already filtered by the view policy, sorted like the panel and capped at `limit`. The second
    /// value is the total before the cap, so the UI can say when it is showing a subset.
    pub fn folder_children(&self, dir: &Path, limit: usize) -> (Vec<Entry>, usize) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return (Vec::new(), 0);
        };
        // Statting a directory goes through `symlink_metadata` and the attribute read per entry. Cap the scan so an expanded folder
        // with 100k files cannot turn the rescan into a CPU burner; the UI only paints the first `limit` anyway.
        const SCAN_CAP: usize = 4_000;
        let mut out = Vec::new();
        let mut capped = false;
        for e in rd.filter_map(|e| e.ok()) {
            if out.len() >= SCAN_CAP {
                capped = true;
                break;
            }
            if let Some(e) = Entry::from_path(e.path()) {
                if self.ui_visible(&e) {
                    out.push(e);
                }
            }
        }
        let total = if capped { out.len() + 1 } else { out.len() };
        sort_entries(&mut out, self.cfg.sort_by, self.cfg.sort_desc);
        out.truncate(limit.max(1));
        (out, total)
    }

    /// Should this item appear in the panel at all?
    ///
    /// Files hidden by *us* are the box's content and must stay visible here; files hidden by the system or another tool are
    /// normally not user files.
    pub fn ui_visible(&self, e: &Entry) -> bool {
        let key = path_key(&e.path);
        if self.matches_ignore(e) {
            return false;
        }
        if self.cfg.show_hidden {
            return true;
        }
        if self.cfg.hidden.contains(&key) {
            return true;
        }
        !e.attrs_hidden && !e.attrs_system
    }

    /// Glob-ish match against basename and extension. `*` and `?` are the only metacharacters; a leading dot means "match the
    /// extension".
    pub fn matches_ignore(&self, e: &Entry) -> bool {
        let name = e.name.to_ascii_lowercase();
        let with_ext = if e.ext.is_empty() { name.clone() } else { format!("{name}.{}", e.ext) };
        self.cfg.ignore.iter().any(|pat| {
            let p = pat.trim().to_ascii_lowercase();
            if p.is_empty() {
                return false;
            }
            if let Some(ext) = p.strip_prefix('.') {
                return !e.ext.is_empty() && e.ext == ext;
            }
            glob_match(&p, &name) || glob_match(&p, &with_ext)
        })
    }

    /// Which tab an item belongs to: manual choice, extension rule, catch-all.
    pub fn classify(&self, entry: &Entry) -> String {
        if let Some(key) = self.cfg.overrides.get(&path_key(&entry.path)) {
            if self.cfg.category(key).is_some() {
                return key.clone();
            }
        }
        if entry.is_dir {
            return if self.cfg.category(FOLDER).is_some() { FOLDER.to_string() } else { CATCH_ALL.to_string() };
        }
        if !self.cfg.auto_classify || entry.ext.is_empty() {
            return CATCH_ALL.to_string();
        }
        self.cfg.category_of_ext(&entry.ext).map(|c| c.key.clone()).unwrap_or_else(|| CATCH_ALL.to_string())
    }

    pub fn is_manual(&self, entry: &Entry) -> bool {
        self.cfg.overrides.contains_key(&path_key(&entry.path))
    }

    /// Items currently filed under one category (legacy helper).
    pub fn entries(&self, key: &str) -> Vec<Entry> {
        self.items().into_iter().filter(|e| self.ui_visible(e) && self.classify(e) == key).collect()
    }

    /// `(key, count, bytes)` per category — kept for the settings page.
    pub fn counts(&self) -> Vec<(String, usize, u64)> {
        let items: Vec<Entry> = self.items().into_iter().filter(|e| self.ui_visible(e)).collect();
        self.cfg
            .categories
            .iter()
            .map(|c| {
                let mine: Vec<&Entry> = items.iter().filter(|e| self.classify(e) == c.key).collect();
                let bytes = mine.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();
                (c.key.clone(), mine.len(), bytes)
            })
            .collect()
    }

    /// One scan of the collection: classification, rows and tab counts. Older builds hid individual files with
    /// `FILE_ATTRIBUTE_HIDDEN`; clear those once so Windows file dialogs see everything again.
    pub fn snapshot(&mut self) -> Snapshot {
        self.restore_hidden();
        let all = self.items();

        let mut items: Vec<Entry> = all.iter().filter(|e| self.ui_visible(e)).cloned().collect();
        for e in &mut items {
            e.category = self.classify(e);
            e.manual = self.is_manual(e);
        }

        let counts = self
            .cfg
            .categories
            .iter()
            .map(|c| {
                let mine: Vec<&Entry> = items.iter().filter(|e| e.category == c.key).collect();
                CategoryCount {
                    key: c.key.clone(),
                    label: c.label.clone(),
                    count: mine.len(),
                    bytes: mine.iter().filter(|e| !e.is_dir).map(|e| e.size).sum(),
                }
            })
            .collect();
        Snapshot { items, counts }
    }

    /// Legacy single-tab view, kept for callers outside the box UI.
    pub fn view(&mut self, key: &str) -> (Vec<Entry>, Vec<(String, usize, u64)>) {
        let snap = self.snapshot();
        let entries = snap.items.into_iter().filter(|e| e.category == key).collect();
        let counts = snap.counts.into_iter().map(|c| (c.key, c.count, c.bytes)).collect();
        (entries, counts)
    }

    /// Tag an item with a manual category. Pure metadata.
    pub fn set_override(&mut self, path: &Path, key: &str) {
        self.cfg.excluded.remove(&path_key(path));
        if self.cfg.category(key).is_none() {
            return;
        }
        self.cfg.overrides.insert(path_key(path), key.to_string());
    }

    /// Batch version of [`Self::set_override`].
    pub fn set_overrides(&mut self, paths: &[PathBuf], key: &str) -> usize {
        if self.cfg.category(key).is_none() {
            return 0;
        }
        for p in paths {
            self.cfg.excluded.remove(&path_key(p));
            self.cfg.overrides.insert(path_key(p), key.to_string());
        }
        paths.len()
    }

    /// Forget a manual choice; the item falls back to the extension rules.
    pub fn clear_override(&mut self, path: &Path) -> bool {
        self.cfg.overrides.remove(&path_key(path)).is_some()
    }

    pub fn clear_overrides_of(&mut self, paths: &[PathBuf]) -> usize {
        let mut n = 0;
        for p in paths {
            if self.clear_override(p) {
                n += 1;
            }
        }
        n
    }

    /// Drop every manual choice (the 「重新分类」 action).
    pub fn clear_overrides(&mut self) -> usize {
        let n = self.cfg.overrides.len();
        self.cfg.overrides.clear();
        n
    }

    pub fn override_count(&self) -> usize {
        self.cfg.overrides.len()
    }

    /// Handle a drop *into* the panel. Returns `(tagged, moved)`.
    ///
    /// Every path crosses [`drop_refusal`] first. Without it a dragged desktop folder reached `move_into_dir` unchecked and
    /// `rename(desktop, root\Desktop)` moved the whole desktop into the library.
    pub fn absorb(&mut self, paths: &[PathBuf], key: &str) -> (usize, usize) {
        let (mut tagged, mut moved) = (0, 0);
        for p in paths {
            let p = norm(p);
            if let Some(why) = drop_refusal(&p, &self.root, &self.desktop) {
                eprintln!("[rf-box] refused to collect {p:?}: {why}");
                continue;
            }
            if !is_same_or_under(&p, &self.root) {
                match move_into_dir(&p, &self.root) {
                    Ok(new_path) => {
                        moved += 1;
                        self.set_override(&new_path, key);
                        tagged += 1;
                        if is_same_or_under(&p, &self.desktop) {
                            notify_desktop(&self.desktop);
                        }
                        continue;
                    }
                    Err(e) => {
                        eprintln!("[rf-box] collecting {p:?} failed: {e}");
                        continue;
                    }
                }
            }
            self.set_override(&p, key);
            tagged += 1;
        }
        (tagged, moved)
    }

    /// Drop items into the panel without naming a category: adopt anything from outside the desktop, then let the extension
    /// rules classify it. Manual choices and legacy marks are cleared, otherwise a dragged-back item could stay invisible or land
    /// in a stale category. Returns `(adopted, moved)`.
    pub fn absorb_auto(&mut self, paths: &[PathBuf]) -> (usize, usize) {
        let (mut adopted, mut moved) = (0, 0);
        for p in paths {
            let p = norm(p);
            if let Some(why) = drop_refusal(&p, &self.root, &self.desktop) {
                eprintln!("[rf-box] refused to collect {p:?}: {why}");
                continue;
            }
            let target = if is_same_or_under(&p, &self.root) {
                p
            } else {
                match move_into_dir(&p, &self.root) {
                    Ok(new_path) => {
                        moved += 1;
                        if is_same_or_under(&p, &self.desktop) {
                            notify_desktop(&self.desktop);
                        }
                        new_path
                    }
                    Err(e) => {
                        eprintln!("[rf-box] collecting {p:?} failed: {e}");
                        continue;
                    }
                }
            };
            let key = path_key(&target);
            self.cfg.overrides.remove(&key);
            self.cfg.excluded.remove(&key);
            self.cfg.hidden.remove(&key);
            adopted += 1;
        }
        (adopted, moved)
    }

    /// Physically move items into a folder. The destination can be a folder in the collection or any folder on disk; moving a
    /// desktop item here collects it. Manifest keys for the old paths are cleaned up. Returns `(moved, failed)`.
    pub fn move_to_folder(&mut self, paths: &[PathBuf], dir: &Path) -> (usize, usize) {
        if !dir.is_dir() {
            return (0, paths.len());
        }
        let mut moved = 0;
        let mut failed = 0;
        let mut touched_desktop = false;
        for p in paths {
            let p = norm(p);
            if let Some(why) = drop_refusal(&p, &self.root, &self.desktop) {
                eprintln!("[rf-box] refused to move {p:?}: {why}");
                failed += 1;
                continue;
            }
            // Never move a folder into itself or into one of its descendants.
            if is_same_or_under(dir, &p) {
                continue;
            }
            if p.parent().map(|par| same_path(par, dir)).unwrap_or(false) {
                continue;
            }
            let key = path_key(&p);
            let hidden_by_us = self.cfg.hidden.contains(&key);
            let from_desktop = is_same_or_under(&p, &self.desktop);
            match move_into_dir(&p, dir) {
                Ok(dst) => {
                    moved += 1;
                    if hidden_by_us {
                        set_hidden(&dst, false);
                    }
                    if from_desktop {
                        touched_desktop = true;
                    }
                    self.cfg.hidden.remove(&key);
                    self.cfg.overrides.remove(&key);
                    self.cfg.excluded.remove(&key);
                }
                Err(e) => {
                    failed += 1;
                    eprintln!("[rf-box] moving {p:?} failed: {e}");
                }
            }
        }
        if touched_desktop {
            notify_desktop(&self.desktop);
        }
        (moved, failed)
    }

    /// Move items from the collection back to the desktop root, where Explorer shows them again. Returns the new desktop paths,
    /// in input order where successful. Top-level items already on the desktop are returned as-is.
    pub fn move_to_desktop(&mut self, paths: &[PathBuf]) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for p in paths {
            let p = norm(p);
            if let Some(why) = drop_refusal(&p, &self.root, &self.desktop) {
                eprintln!("[rf-box] refused to restore {p:?}: {why}");
                continue;
            }
            let already_top = p.parent().map(|par| same_path(par, &self.desktop)).unwrap_or(false);
            let dst = if already_top {
                p.clone()
            } else {
                match move_into_dir(&p, &self.desktop) {
                    Ok(d) => d,
                    Err(e) => {
                        eprintln!("[rf-box] restoring {p:?} failed: {e}");
                        continue;
                    }
                }
            };
            set_hidden(&dst, false);
            let old_key = path_key(&p);
            let key = path_key(&dst);
            self.cfg.overrides.remove(&old_key);
            self.cfg.overrides.remove(&key);
            self.cfg.hidden.remove(&old_key);
            self.cfg.hidden.remove(&key);
            self.cfg.excluded.remove(&old_key);
            self.cfg.excluded.remove(&key);
            out.push(dst);
        }
        if !out.is_empty() {
            notify_desktop(&self.desktop);
        }
        out
    }

    /// Create a folder under `parent` (a desktop folder, or the desktop itself). Names collide like Explorer's:
    /// `New folder (2)`.
    pub fn create_folder(&mut self, parent: &Path, name: &str) -> io::Result<PathBuf> {
        let name = name.trim();
        if name.is_empty() || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) || name == "." || name == ".." {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid folder name"));
        }
        if !parent.is_dir() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "target is not a folder"));
        }
        let dst = unique_path(parent, name)?;
        std::fs::create_dir(&dst)?;
        if is_same_or_under(parent, &self.desktop) {
            notify_desktop(&self.desktop);
        }
        Ok(dst)
    }

    /// Persist the document. A box with no document path (a test copy) saves nothing.
    pub fn save(&mut self) -> io::Result<()> {
        let Some(path) = self.config_path.clone() else {
            return Ok(());
        };
        if self.blocked {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "box.toml could not be read; not overwriting it"));
        }
        self.cfg.save_to(&path)
    }

    /// Prune manifest entries for paths that stayed unreachable.
    ///
    /// A single `exists() == false` used to be enough, and the result was written on the next save: a sleeping network drive, a
    /// OneDrive placeholder or a drag that had not landed yet permanently dropped the user's manual category. Three consecutive
    /// misses are required now.
    pub fn prune(&mut self) {
        let keys: Vec<String> =
            self.cfg.overrides.keys().chain(self.cfg.excluded.iter()).chain(self.cfg.hidden.iter()).cloned().collect();
        for k in keys {
            if Path::new(&k).exists() {
                self.missing.remove(&k);
                continue;
            }
            let misses = {
                let slot = self.missing.entry(k.clone()).or_insert(0);
                *slot = slot.saturating_add(1);
                *slot
            };
            if misses < PRUNE_MISSES {
                continue;
            }
            self.cfg.overrides.remove(&k);
            self.cfg.excluded.remove(&k);
            self.cfg.hidden.remove(&k);
            self.missing.remove(&k);
        }
        let keep: BTreeSet<String> =
            self.cfg.overrides.keys().cloned().chain(self.cfg.excluded.iter().cloned()).chain(self.cfg.hidden.iter().cloned()).collect();
        self.missing.retain(|k, _| keep.contains(k));
    }

    pub fn contains(&self, path: &Path) -> bool {
        is_same_or_under(path, &self.root)
    }

    /// Rename a desktop or library item, keeping every manifest key in sync. This is an explicit user action, not part of
    /// classification.
    pub fn rename(&mut self, path: &Path, new_name: &str) -> io::Result<PathBuf> {
        let new_name = new_name.trim();
        if new_name.is_empty() || new_name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) || new_name == "." || new_name == ".." {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid file name"));
        }
        let parent = path.parent().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no parent folder"))?;
        let dst = parent.join(new_name);
        if dst == path {
            return Ok(dst);
        }
        if dst.exists() {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "a file with that name already exists"));
        }
        let from = path_key(path);
        let to = path_key(&dst);
        std::fs::rename(path, &dst)?;
        if let Some(v) = self.cfg.overrides.remove(&from) {
            self.cfg.overrides.insert(to.clone(), v);
        }
        if self.cfg.excluded.remove(&from) {
            self.cfg.excluded.insert(to.clone());
        }
        if self.cfg.hidden.remove(&from) {
            self.cfg.hidden.insert(to);
        }
        let _ = self.save();
        notify_desktop(&self.desktop);
        Ok(dst)
    }

    /// Forget a path completely after it was deleted.
    pub fn forget(&mut self, path: &Path) {
        let k = path_key(path);
        self.cfg.overrides.remove(&k);
        self.cfg.excluded.remove(&k);
        self.cfg.hidden.remove(&k);
        let _ = self.save();
    }

    /// Bulk removal of manifest state for deleted items.
    pub fn forget_many(&mut self, paths: &[PathBuf]) {
        for p in paths {
            let k = path_key(p);
            self.cfg.overrides.remove(&k);
            self.cfg.excluded.remove(&k);
            self.cfg.hidden.remove(&k);
        }
        let _ = self.save();
    }

    /// Migration away from per-file hiding. Older builds wrote `FILE_ATTRIBUTE_HIDDEN` on desktop items; that made folders
    /// invisible in Windows file dialogs and painted a grey desktop when Explorer showed hidden items. Unhide every path this
    /// program ever marked, once. Returns how many entries were cleared (0 on every later scan, so this is effectively free).
    pub fn restore_hidden(&mut self) -> usize {
        if self.cfg.hidden.is_empty() {
            return 0;
        }
        let keys: Vec<String> = self.cfg.hidden.iter().cloned().collect();
        let mut touched = false;
        for key in &keys {
            if set_hidden(&PathBuf::from(key), false) {
                touched = true;
            }
        }
        self.cfg.hidden.clear();
        if touched {
            notify_desktop(&self.desktop);
        }
        let n = keys.len();
        let _ = self.save();
        n
    }
}

/// Force one desktop re-enumeration after a batch of moves.
fn notify_desktop(dir: &Path) {
    rf_win::shell::notify_updated(dir);
}

fn set_hidden(path: &Path, hidden: bool) -> bool {
    let attrs = file_attributes(path);
    if attrs == 0 {
        return false;
    }
    let has = attrs & FILE_ATTRIBUTE_HIDDEN != 0;
    if has == hidden {
        return false;
    }
    rf_win::fileinfo::set_flags(path, None, Some(hidden)).is_ok()
}

/// Manifest key for a path: normalised and lowercased.
fn path_key(p: &Path) -> String {
    norm(p).to_string_lossy().to_ascii_lowercase()
}

/// Case-insensitive path equality, the way Windows compares paths.
pub fn same_path(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

/// Component-wise, case-insensitive comparison of one path component pair.
fn component_eq(a: Component<'_>, b: Component<'_>) -> bool {
    a.as_os_str().to_string_lossy().eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
}

/// `path` is `ancestor` or lives below it, compared **component by component** after `..` folding — so `C:\Desktop2` is not
/// under `C:\Desktop`, and `C:\Desktop\..\Windows` is not either.
pub fn is_same_or_under(path: &Path, ancestor: &Path) -> bool {
    let p = norm(path);
    let a = norm(ancestor);
    let mut pc = p.components();
    for ac in a.components() {
        match pc.next() {
            Some(c) if component_eq(c, ac) => {}
            _ => return false,
        }
    }
    true
}

/// Move `src` into `dir`, never overwriting (`name`, `name (1)`, …).
///
/// A failed move removes whatever it had already copied: the caller counts a success, and a "copied but the source is still
/// there" outcome used to be reported as collected — a silent duplicate on the desktop.
pub fn move_into_dir(src: &Path, dir: &Path) -> io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let name = src.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "unnamed".to_string());
    let dst = unique_path(dir, &name)?;
    if same_path(src, &dst) {
        return Ok(dst);
    }
    move_no_replace(src, &dst)?;
    Ok(dst)
}

/// One move that must not overwrite and must not leave a duplicate behind.
fn move_no_replace(src: &Path, dst: &Path) -> io::Result<()> {
    let rename_err = match rf_win::fileops::rename_no_replace(src, dst) {
        Ok(()) => return Ok(()),
        Err(e) => e,
    };
    // Same-volume rename refused (an open handle, or a different volume): copy, verify, then delete the source, and roll the copy
    // back if that fails. `std::fs::rename` is not usable here — on Windows it replaces an existing target.
    copy_then_remove(src, dst).map_err(|e| io::Error::new(e.kind(), format!("{e} (rename error: {rename_err})")))
}

fn copy_then_remove(src: &Path, dst: &Path) -> io::Result<()> {
    if let Err(e) = copy_recursive(src, dst) {
        let _ = remove_recursive(dst);
        return Err(e);
    }
    match remove_recursive(src) {
        Ok(()) => Ok(()),
        Err(e) => {
            // Honest failure: the destination is removed again so the file exists exactly once, where it started.
            match remove_recursive(dst) {
                Ok(()) => Err(io::Error::new(e.kind(), format!("copied but could not delete the source ({e}); rolled back"))),
                Err(rollback) => Err(io::Error::new(
                    e.kind(),
                    format!("copied but could not delete the source ({e}); the rollback failed too ({rollback}); both copies exist"),
                )),
            }
        }
    }
}

pub fn unique_path(dir: &Path, name: &str) -> io::Result<PathBuf> {
    let candidate = dir.join(name);
    if !candidate.exists() {
        return Ok(candidate);
    }
    let p = Path::new(name);
    let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| name.to_string());
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    for n in 1..10_000 {
        let c = dir.join(format!("{stem} ({n}){ext}"));
        if !c.exists() {
            return Ok(c);
        }
    }
    // Never hand back a name that is already taken — the caller would then move onto an existing file. A PID-tagged suffix plus
    // the OS's own refusal is the last resort.
    let pid = std::process::id();
    for n in 0..1_000 {
        let c = dir.join(format!("{stem} ({pid}-{n}){ext}"));
        if !c.exists() {
            return Ok(c);
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("no free name could be made for {name}")))
}

/// Copy one file with its timestamps and attributes: `std::fs::copy` resets the modified time, which a cross-volume library move
/// would turn into "every file changed today".
fn copy_file(src: &Path, dst: &Path) -> io::Result<()> {
    rf_win::fileinfo::copy_file_keep_meta(src, dst)
}

fn copy_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(src)?;
    // `metadata()` follows junctions: dropping one copied the whole external tree into the library and then deleted only the link,
    // leaving the copy behind. A reparse point is refused instead.
    if is_reparse_point(src) {
        return Err(io::Error::other(format!("refusing to follow a link or reparse point: {}", src.display())));
    }
    if meta.is_dir() {
        // `create_dir`, not `create_dir_all`: an existing destination must fail instead of merging two same-named folders.
        std::fs::create_dir(dst)?;
        let rd = std::fs::read_dir(src)?;
        for e in rd {
            let e = e?; // enumeration errors are failures, not skips
            copy_recursive(&e.path(), &dst.join(e.file_name()))?;
        }
        Ok(())
    } else if meta.is_file() {
        copy_file(src, dst)
    } else {
        Err(io::Error::other("unsupported entry type"))
    }
}

fn remove_recursive(p: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(p)?;
    if meta.is_dir() {
        std::fs::remove_dir_all(p)
    } else {
        std::fs::remove_file(p)
    }
}

/// What a [`migrate_library`] run actually did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrateReport {
    /// Top-level items now living under the new root.
    pub moved: usize,
    /// Items that landed under a ` (n)` name because the destination already had an entry with the same name.
    pub renamed: usize,
    /// Items copied to the new root but still (at least partly) present under the old one. Always zero since moves became
    /// all-or-nothing: a delete failure rolls the copy back and aborts the migration.
    pub leftovers: usize,
    /// `(old, new)` for every top-level item that now exists in the new root. The caller rewrites manifest paths (`overrides`)
    /// with this, or manual categories would silently reset after a move.
    pub pairs: Vec<(PathBuf, PathBuf)>,
}

/// Move every top-level item of one collection root into another.
///
/// Used when the user changes the library folder. Nothing is overwritten: a name collision gets a ` (n)` suffix. If one item
/// cannot be moved, everything already moved is put back so the library never ends up split across two roots.
pub fn migrate_library(from: &Path, to: &Path) -> io::Result<MigrateReport> {
    let from = norm(from);
    let to = norm(to);
    if same_path(&from, &to) {
        return Ok(MigrateReport::default());
    }
    if is_same_or_under(&to, &from) || is_same_or_under(&from, &to) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the old and new library folders must not contain one another"));
    }
    std::fs::create_dir_all(&to)?;
    if !from.is_dir() {
        return Ok(MigrateReport::default());
    }
    let mut entries: Vec<PathBuf> = Vec::new();
    for e in std::fs::read_dir(&from)? {
        entries.push(e?.path());
    }
    let mut report = MigrateReport::default();
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    for src in entries {
        let collision = src.file_name().map(|n| to.join(n).exists()).unwrap_or(false);
        match move_into_dir(&src, &to) {
            Ok(dst) => {
                report.moved += 1;
                if collision {
                    report.renamed += 1;
                }
                moved.push((src.clone(), dst.clone()));
                report.pairs.push((src, dst));
            }
            Err(e) => {
                // Put the already moved items back under their old names, so a failed change leaves the library where it was.
                let mut rollback_failures = 0usize;
                for (orig, placed) in moved.iter().rev() {
                    if std::fs::rename(placed, orig).is_err() && move_into_dir(placed, &from).is_err() {
                        rollback_failures += 1;
                    }
                }
                let detail =
                    if rollback_failures == 0 { String::new() } else { format!("; {rollback_failures} item(s) could not be rolled back") };
                return Err(io::Error::new(e.kind(), format!("moving {} failed: {e}{detail}", src.display())));
            }
        }
    }
    Ok(report)
}

/// Rewrite one normalised manifest key after top-level items moved to a new root. Descendants of a moved folder follow its
/// prefix, so manual category choices and legacy manifests survive a library change.
pub fn remap_moved_key(key: &str, pairs: &[(PathBuf, PathBuf)]) -> String {
    for (old, new) in pairs {
        let old = path_key(old);
        let new = path_key(new);
        if key == old {
            return new;
        }
        if let Some(rest) = key.strip_prefix(&old) {
            if rest.starts_with('\\') || rest.starts_with('/') {
                return format!("{new}{rest}");
            }
        }
    }
    key.to_string()
}

/// Lexical normalisation: drop `.` and fold `..` against the preceding component.
///
/// Folding matters for security, not cosmetics: `is_same_or_under` and the "library must not contain the desktop" checks were
/// plain string prefix tests, so `C:\Users\x\Desktop\..\Windows` used to pass them and let a drop move a directory far outside
/// the box.
pub fn norm(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                // `..` above a root or a drive prefix resolves to the root itself, exactly like `GetFullPathNameW` does.
                Some(Component::RootDir) | Some(Component::Prefix(_)) => {}
                _ => out.push(".."),
            },
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// `FILE_ATTRIBUTE_REPARSE_POINT` — junctions, symlinks, cloud placeholders.
fn is_reparse_point(p: &Path) -> bool {
    file_attributes(p) & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// Directories a drop must never move: losing one is unrecoverable, and none of them is ever a legitimate box item.
fn is_protected_dir(p: &Path) -> bool {
    let p = norm(p);
    // The drive root itself (`C:\`) has no parent. `%SystemDrive%` must not be used as a prefix root: `C:` would mark every file
    // on the system drive as protected.
    if p.parent().is_none() {
        return true;
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    for var in ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramData"] {
        if let Some(v) = std::env::var_os(var) {
            let v = PathBuf::from(v);
            if !v.as_os_str().is_empty() {
                roots.push(v);
            }
        }
    }
    roots.iter().any(|r| is_same_or_under(&p, r))
}

/// `\\server\share` — a drop from a network location is refused: the move would silently turn into a long copy with no rollback
/// guarantee.
fn is_network_path(p: &Path) -> bool {
    let s = p.to_string_lossy();
    s.starts_with("\\\\") || s.starts_with("//")
}

/// Why a path may not enter (or leave through) the box.
///
/// Used by every entry point that accepts paths from outside: a UI drop, a clipboard paste, a folder move. The checks are
/// deliberately conservative; a refusal is reported to the user, never silently ignored.
pub fn drop_refusal(path: &Path, root: &Path, desktop: &Path) -> Option<&'static str> {
    let p = norm(path);
    if p.as_os_str().is_empty() {
        return Some("empty path");
    }
    if is_network_path(&p) {
        return Some("files cannot be moved from a network location");
    }
    if p.components().next().is_none() {
        return Some("invalid path");
    }
    if same_path(&p, root) || is_same_or_under(root, &p) {
        return Some("the library itself cannot be put into the library");
    }
    if same_path(&p, desktop) || is_same_or_under(desktop, &p) {
        return Some("the desktop folder itself cannot be moved");
    }
    if is_protected_dir(&p) {
        return Some("system folders cannot be moved");
    }
    if is_reparse_point(&p) {
        return Some("links and reparse points cannot be moved");
    }
    None
}

/// Minimal `*` / `?` glob match (case-insensitive input expected).
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            pi += 1;
            mark = ti;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Filter by a free-text query. Whitespace separates AND terms; every term must appear in the name, the extension, or (when
/// present) the path.
pub fn filter_entries(entries: &[Entry], query: &str) -> Vec<Entry> {
    let terms: Vec<String> = query.split_whitespace().map(|s| s.to_ascii_lowercase()).collect();
    if terms.is_empty() {
        return entries.to_vec();
    }
    entries
        .iter()
        .filter(|e| {
            let hay = format!("{} {} {}", e.name.to_ascii_lowercase(), e.ext, e.path.to_string_lossy().to_ascii_lowercase());
            terms.iter().all(|t| hay.contains(t))
        })
        .cloned()
        .collect()
}

/// Sort in place; folders always come first, then the chosen key.
pub fn sort_entries(entries: &mut [Entry], by: SortKey, desc: bool) {
    entries.sort_by(|a, b| {
        let folder = b.is_dir.cmp(&a.is_dir);
        if folder != std::cmp::Ordering::Equal {
            return folder;
        }
        let ord = match by {
            SortKey::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SortKey::Size => a.size.cmp(&b.size),
            SortKey::Modified => a.modified.cmp(&b.modified),
            SortKey::Type => a.ext.cmp(&b.ext).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
        };
        let ord = ord.then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        if desc {
            ord.reverse()
        } else {
            ord
        }
    });
}

/// `12.3 MB` / `840 KB` / `512 B`.
pub fn fmt_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    if b < KB {
        format!("{bytes} B")
    } else if b < KB * KB {
        format!("{:.0} KB", b / KB)
    } else if b < KB * KB * KB {
        format!("{:.1} MB", b / (KB * KB))
    } else {
        format!("{:.2} GB", b / (KB * KB * KB))
    }
}

/// `MM-DD HH:MM` local time from unix seconds; empty when unknown.
pub fn fmt_time(secs: u64) -> String {
    if secs == 0 {
        return String::new();
    }
    i64::try_from(secs)
        .ok()
        .and_then(|s| chrono::DateTime::from_timestamp(s, 0))
        .map(|dt| dt.with_timezone(&chrono::Local).format("%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

/// Milliseconds since the epoch, for cache invalidation in the UI.
pub fn now_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A box for pure classification tests: explicit roots, nothing touched on disk.
    fn org(cfg: Config) -> Organizer {
        Organizer {
            cfg,
            root: PathBuf::from(r"C:\__rf_box_test_lib"),
            desktop: PathBuf::from(r"C:\__rf_box_test_desktop"),
            config_path: None,
            blocked: false,
            missing: BTreeMap::new(),
        }
    }

    fn entry(path: &str, ext: &str, is_dir: bool) -> Entry {
        Entry {
            path: PathBuf::from(path),
            name: Path::new(path).file_name().unwrap().to_string_lossy().to_string(),
            is_dir,
            ext: ext.into(),
            size: 1,
            modified: 0,
            created: 0,
            attrs_hidden: false,
            attrs_system: false,
            category: String::new(),
            manual: false,
        }
    }

    #[test]
    fn classification_follows_rules() {
        let o = org(Config::default());
        assert_eq!(o.classify(&entry(r"C:\d\a.docx", "docx", false)), "doc");
        assert_eq!(o.classify(&entry(r"C:\d\b.ZIP", "zip", false)), "archive");
        assert_eq!(o.classify(&entry(r"C:\d\c", "", false)), CATCH_ALL);
        assert_eq!(o.classify(&entry(r"C:\d\Doc", "", true)), FOLDER);
    }

    #[test]
    fn folder_category_is_built_in_for_old_documents() {
        let mut cfg = Config::default();
        cfg.categories.retain(|c| c.key != FOLDER);
        cfg.repair();
        assert!(cfg.category(FOLDER).is_some());
        assert_eq!(cfg.categories.last().unwrap().key, CATCH_ALL);
        let o = org(cfg);
        let docs = entry(r"C:\d\Docs", "", true);
        assert_eq!(o.classify(&docs), FOLDER);
        // A manual choice still wins over the built-in rule.
        let mut cfg = Config::default();
        cfg.overrides.insert(r"c:\d\docs".to_string(), "doc".to_string());
        let o = org(cfg);
        assert_eq!(o.classify(&docs), "doc");
    }

    #[test]
    fn path_containment_is_component_wise() {
        assert!(is_same_or_under(Path::new(r"C:\Users\A\Desktop\Docs"), Path::new(r"C:\Users\A\Desktop")));
        assert!(is_same_or_under(Path::new(r"c:\users\a\desktop"), Path::new(r"C:\Users\A\Desktop")));
        assert!(!is_same_or_under(Path::new(r"C:\Users\A\Desktop2"), Path::new(r"C:\Users\A\Desktop")));
        assert!(!is_same_or_under(Path::new(r"C:\Users\A\Desktop"), Path::new(r"C:\Users\A\Desktop\Docs")));
    }

    #[test]
    fn path_normalisation_folds_parent_segments() {
        assert_eq!(norm(Path::new(r"C:\a\b\..\c")), PathBuf::from(r"C:\a\c"));
        // `..` above a drive root resolves to the root, like GetFullPathNameW.
        assert_eq!(norm(Path::new(r"C:\..\..\a")), PathBuf::from(r"C:\a"));
        assert_eq!(norm(Path::new(r"a\..\b")), PathBuf::from("b"));
        assert_eq!(norm(Path::new(r".\a\.\b")), PathBuf::from(r"a\b"));
    }

    #[test]
    fn containment_cannot_be_escaped_with_dotdot() {
        let desktop = Path::new(r"C:\Users\A\Desktop");
        // This used to pass a plain string-prefix test.
        assert!(!is_same_or_under(Path::new(r"C:\Users\A\Desktop\..\..\Windows"), desktop));
        assert!(!is_same_or_under(Path::new(r"C:\Users\A\Desktop\..\B"), desktop));
        // …while a genuine child still matches.
        assert!(is_same_or_under(Path::new(r"C:\Users\A\Desktop\x"), desktop));
    }

    #[test]
    fn absorb_refuses_the_desktop_directory_itself() {
        let base = std::env::temp_dir().join(format!("rf-box-guard-{}", now_ms()));
        let library = base.join("library");
        let desktop = base.join("desktop");
        std::fs::create_dir_all(&library).unwrap();
        std::fs::create_dir_all(&desktop).unwrap();
        std::fs::write(desktop.join("a.txt"), b"x").unwrap();
        let mut o = Organizer::with_roots(Config::default(), library.clone(), desktop.clone());

        // Dragging the desktop folder onto a category tab used to take the whole desktop away.
        assert_eq!(o.absorb(&[desktop.clone()], "doc"), (0, 0));
        assert!(desktop.is_dir());
        assert!(desktop.join("a.txt").exists());
        // A path that reaches the desktop through `..` is refused too.
        assert_eq!(o.absorb(&[desktop.join("..").join("desktop")], "doc"), (0, 0));
        assert!(desktop.join("a.txt").exists());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn move_into_dir_never_overwrites() {
        let base = std::env::temp_dir().join(format!("rf-box-move-{}", now_ms()));
        let src = base.join("src");
        let dst = base.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("a.txt"), b"new").unwrap();
        std::fs::write(dst.join("a.txt"), b"old").unwrap();

        let moved = move_into_dir(&src.join("a.txt"), &dst).unwrap();
        assert_eq!(moved, dst.join("a (1).txt"));
        assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"old");
        assert_eq!(std::fs::read(&moved).unwrap(), b"new");
        assert!(!src.join("a.txt").exists());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn prune_waits_for_consecutive_misses() {
        let base = std::env::temp_dir().join(format!("rf-box-prune-{}", now_ms()));
        let library = base.join("library");
        let desktop = base.join("desktop");
        std::fs::create_dir_all(&library).unwrap();
        std::fs::create_dir_all(&desktop).unwrap();
        let mut cfg = Config::default();
        cfg.overrides.insert(format!(r"{}\gone.txt", desktop.display()).to_ascii_lowercase(), "doc".to_string());
        let mut o = Organizer::with_roots(cfg, library, desktop);
        for _ in 0..PRUNE_MISSES - 1 {
            o.prune();
            assert_eq!(o.cfg.overrides.len(), 1, "pruned too early");
        }
        o.prune();
        assert!(o.cfg.overrides.is_empty());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn folder_move_is_physical_and_children_are_listed() {
        let root = std::env::temp_dir().join(format!("rf-box-org-{}", now_ms()));
        let dest = root.join("收件");
        std::fs::create_dir_all(&dest).unwrap();
        let file = root.join("a.txt");
        std::fs::write(&file, b"x").unwrap();
        let mut o = Organizer::at(Config::default(), root.clone());
        assert_eq!(o.move_to_folder(&[file.clone()], &dest), (1, 0));
        assert!(!file.exists());
        assert!(dest.join("a.txt").exists());
        let (kids, total) = o.folder_children(&dest, 10);
        assert_eq!(total, 1);
        assert_eq!(kids.len(), 1);
        assert_eq!(kids[0].name, "a.txt");
        // A folder cannot be moved into itself.
        assert_eq!(o.move_to_folder(&[dest.clone()], &dest), (0, 0));
        let created = o.create_folder(&root, "新建文件夹").unwrap();
        assert!(created.is_dir());
        let second = o.create_folder(&root, "新建文件夹").unwrap();
        assert_ne!(created, second);
        // A nested row dragged out lands at the collection root.
        let back = o.move_to_desktop(&[dest.join("a.txt")]);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0], root.join("a.txt"));
        assert!(root.join("a.txt").exists());
        assert!(o.contains(&root.join("a.txt")));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn collection_is_separate_from_the_real_desktop() {
        let base = std::env::temp_dir().join(format!("rf-box-lib-{}", now_ms()));
        let library = base.join("library");
        let desktop = base.join("desktop");
        std::fs::create_dir_all(&library).unwrap();
        std::fs::create_dir_all(&desktop).unwrap();
        let file = desktop.join("a.txt");
        std::fs::write(&file, b"x").unwrap();
        let mut o = Organizer::with_roots(Config::default(), library.clone(), desktop.clone());
        assert_eq!(o.desktop_items().len(), 1);
        assert_eq!(o.items().len(), 0);

        // Collecting moves it out of the desktop, so Explorer no longer shows it.
        assert_eq!(o.absorb_auto(&[file.clone()]), (1, 1));
        assert!(!file.exists());
        assert!(library.join("a.txt").exists());
        assert_eq!(o.desktop_items().len(), 0);
        assert_eq!(o.items().len(), 1);

        // Releasing puts it back on the desktop.
        let back = o.move_to_desktop(&[library.join("a.txt")]);
        assert_eq!(back, vec![desktop.join("a.txt")]);
        assert!(file.exists());
        assert!(o.items().is_empty());
        assert!(!o.cfg.excluded.contains(&path_key(&file)));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn quick_absorb_reclassifies_and_readmits_pulled_items() {
        let root = std::env::temp_dir().join(format!("rf-box-auto-{}", now_ms()));
        let desktop = root.join("desktop");
        std::fs::create_dir_all(&desktop).unwrap();
        let mut o = Organizer::at(Config::default(), desktop.clone());

        // From outside the desktop: physically adopted, rule-classified, and no manual override is written.
        let photo = root.join("photo.JPG");
        std::fs::write(&photo, b"x").unwrap();
        assert_eq!(o.absorb_auto(&[photo.clone()]), (1, 1));
        assert!(!photo.exists());
        assert!(desktop.join("photo.JPG").exists());

        // A pulled-out desktop item comes back into the view, and a stale manual choice no longer wins over the extension rule.
        let note = desktop.join("note.txt");
        std::fs::write(&note, b"x").unwrap();
        o.cfg.excluded.insert(path_key(&note));
        o.cfg.overrides.insert(path_key(&note), "image".to_string());
        assert_eq!(o.absorb_auto(&[note.clone()]), (1, 0));
        let snap = o.snapshot();
        let photo = snap.items.iter().find(|e| e.name == "photo.JPG").expect("photo adopted");
        assert_eq!(photo.category, "image");
        assert!(!photo.manual);
        let note = snap.items.iter().find(|e| e.name == "note.txt").unwrap();
        assert_eq!(note.category, "doc");
        assert!(!note.manual);
        // The desktop itself can never be filed into itself.
        assert_eq!(o.absorb_auto(&[desktop.clone()]), (0, 0));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn manual_choice_wins_and_survives_case_changes() {
        let mut o = org(Config::default());
        let pdf = entry(r"C:\d\报告.PDF", "pdf", false);
        o.set_override(&pdf.path, "image");
        assert_eq!(o.classify(&pdf), "image");
        assert_eq!(o.classify(&entry(r"c:\d\报告.pdf", "pdf", false)), "image");
        assert!(o.clear_override(&pdf.path));
        assert_eq!(o.classify(&pdf), "doc");
    }

    #[test]
    fn unknown_override_keys_are_ignored() {
        let mut cfg = Config::default();
        cfg.overrides.insert(r"c:\d\a.png".to_string(), "gone".to_string());
        let o = org(cfg);
        assert_eq!(o.classify(&entry(r"C:\D\A.png", "png", false)), "image");
    }

    #[test]
    fn extension_is_unique_across_categories() {
        let mut cfg = Config::default();
        cfg.assign_ext("image", "pdf");
        assert_eq!(cfg.category_of_ext("pdf").unwrap().key, "image");
        assert!(!cfg.category("doc").unwrap().exts.contains(&"pdf".to_string()));
    }

    #[test]
    fn repair_keeps_a_catch_all_last() {
        let mut cfg = Config::default();
        cfg.categories.retain(|c| c.key != CATCH_ALL);
        cfg.repair();
        assert_eq!(cfg.categories.last().unwrap().key, CATCH_ALL);
    }

    #[test]
    fn glob_and_query() {
        assert!(glob_match("*.tmp", "cache.tmp"));
        assert!(glob_match("~$*", "~$report.docx"));
        assert!(!glob_match("*.tmp", "cache.tmpx"));
        let items = vec![entry(r"C:\d\季度报告.pdf", "pdf", false), entry(r"C:\d\照片.png", "png", false)];
        assert_eq!(filter_entries(&items, "报告").len(), 1);
        assert_eq!(filter_entries(&items, "pdf").len(), 1);
        assert_eq!(filter_entries(&items, "").len(), 2);
    }

    #[test]
    fn sorting_keeps_folders_first() {
        let mut items = vec![entry(r"C:\d\a.txt", "txt", false), entry(r"C:\d\Z", "", true), entry(r"C:\d\b.txt", "txt", false)];
        sort_entries(&mut items, SortKey::Name, false);
        assert!(items[0].is_dir);
    }

    #[test]
    fn config_round_trips_through_a_document() {
        let base = std::env::temp_dir().join(format!("rf-box-cfg-{}", now_ms()));
        let path = base.join("box.toml");
        let mut cfg = Config::default();
        cfg.categories.push(Category::new("design", "设计稿", &["psd", "sketch"]));
        cfg.repair();
        cfg.save_to(&path).unwrap();
        let (back, ok) = Config::load_from(&path);
        assert!(ok);
        assert!(back.category("design").is_some());
        assert_eq!(back, cfg);
        // A damaged document is reported, not replaced with defaults on disk.
        std::fs::write(&path, b"categories = 42").unwrap();
        let (fallback, ok) = Config::load_from(&path);
        assert!(!ok);
        assert_eq!(fallback.categories.last().unwrap().key, CATCH_ALL);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "categories = 42");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn library_migration_moves_everything_without_overwriting() {
        let base = std::env::temp_dir().join(format!("rf-box-migrate-{}-{}", now_ms(), std::process::id()));
        let old = base.join("old");
        let new = base.join("new");
        std::fs::create_dir_all(old.join("sub")).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(old.join("a.txt"), b"old").unwrap();
        std::fs::write(old.join("sub").join("b.txt"), b"b").unwrap();
        std::fs::write(new.join("a.txt"), b"keep").unwrap();

        let report = migrate_library(&old, &new).unwrap();
        assert_eq!(report.moved, 2);
        assert_eq!(report.renamed, 1);
        assert_eq!(report.leftovers, 0);
        assert_eq!(std::fs::read_dir(&old).unwrap().count(), 0);
        assert_eq!(std::fs::read(new.join("a.txt")).unwrap(), b"keep");
        assert_eq!(std::fs::read(new.join("a (1).txt")).unwrap(), b"old");
        assert_eq!(std::fs::read(new.join("sub/b.txt")).unwrap(), b"b");
        assert_eq!(report.pairs.len(), 2);
        let nested = path_key(&old.join("sub/b.txt"));
        assert_eq!(remap_moved_key(&nested, &report.pairs), path_key(&new.join("sub/b.txt")));
        assert_eq!(remap_moved_key("c:\\elsewhere\\x.txt", &report.pairs), "c:\\elsewhere\\x.txt");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn library_migration_rejects_nested_roots() {
        let base = std::env::temp_dir().join(format!("rf-box-migrate-nested-{}-{}", now_ms(), std::process::id()));
        let old = base.join("old");
        std::fs::create_dir_all(&old).unwrap();
        assert!(migrate_library(&old, &old.join("inner")).is_err());
        assert!(migrate_library(&old, &base).is_err());
        let empty = base.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(migrate_library(&empty, &base.join("fresh")).unwrap(), MigrateReport::default());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
