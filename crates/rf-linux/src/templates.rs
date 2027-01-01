//! XDG Templates (`XDG_TEMPLATES_DIR`) for the "New" menu on Linux.
//!
//! Reads the user's configured templates directory (from `user-dirs.dirs`, falling back to
//! `$HOME/Templates`) and exposes each template file as a child of a synthetic "New" submenu
//! matching the shape `rf-app`'s `split_shell_items` expects from the Windows shell.

use crate::ctxmenu::{MenuOutcome, ShellItem};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Cap on template files returned so a misconfigured directory with thousands of files
/// cannot stall or bloat the context menu.
const MAX_TEMPLATES: usize = 200;
/// Cap on subdirectory depth inside the templates folder.
const MAX_DEPTH: usize = 3;
/// First menu command id handed out for template items, clear of `MENU_NEW_FOLDER`/`MENU_NEW_TEXT`.
const FIRST_TEMPLATE_ID: u32 = 100;
/// Live template menu sessions kept until invoked or released; newest last.
const MAX_SESSIONS: usize = 8;

struct Session {
    id: u64,
    dir: PathBuf,
    entries: HashMap<u32, PathBuf>,
}

static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);
static SESSIONS: Mutex<Vec<Session>> = Mutex::new(Vec::new());

fn keep_session(session: Session) {
    let mut sessions = SESSIONS.lock();
    sessions.push(session);
    while sessions.len() > MAX_SESSIONS {
        sessions.remove(0);
    }
}

fn take_session(id: u64) -> Option<Session> {
    let mut sessions = SESSIONS.lock();
    let idx = sessions.iter().position(|s| s.id == id)?;
    Some(sessions.remove(idx))
}

/// Parses `XDG_TEMPLATES_DIR` from the contents of `user-dirs.dirs`.
///
/// Per the xdg-user-dirs specification, setting `XDG_TEMPLATES_DIR` to `$HOME` or `$HOME/`
/// explicitly disables templates, so this returns `None` instead of scanning the home folder.
/// When `user-dirs.dirs` is missing or omits `XDG_TEMPLATES_DIR`, falls back to `$HOME/Templates`.
pub(crate) fn templates_dir_from_config(config_text: Option<&str>, home: &Path) -> Option<PathBuf> {
    if let Some(text) = config_text {
        let mut found: Option<String> = None;
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("XDG_TEMPLATES_DIR=") {
                found = Some(rest.trim().to_string());
            }
        }
        if let Some(raw) = found {
            let unquoted = unquote_user_dir_value(&raw);
            let expanded = expand_home(&unquoted, home)?;
            if paths_equal_normalized(&expanded, home) {
                return None;
            }
            return Some(expanded);
        }
    }
    Some(home.join("Templates"))
}

fn unquote_user_dir_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = &trimmed[1..trimmed.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else {
                out.push(c);
            }
        }
        out
    } else {
        trimmed.to_string()
    }
}

fn expand_home(value: &str, home: &Path) -> Option<PathBuf> {
    if value == "$HOME" || value == "$HOME/" {
        return Some(home.to_path_buf());
    }
    if let Some(rest) = value.strip_prefix("$HOME/") {
        let rest = rest.trim_start_matches('/');
        return Some(if rest.is_empty() { home.to_path_buf() } else { home.join(rest) });
    }
    let path = PathBuf::from(value);
    if path.is_absolute() { Some(path) } else { None }
}

fn paths_equal_normalized(a: &Path, b: &Path) -> bool {
    a.components().eq(b.components())
}

/// Resolves the active `XDG_TEMPLATES_DIR` on disk, if configured and existing.
pub fn templates_dir() -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    let config_path = dirs::config_dir().unwrap_or_else(|| home.join(".config")).join("user-dirs.dirs");
    let config_text = std::fs::read_to_string(&config_path).ok();
    let dir = templates_dir_from_config(config_text.as_deref(), &home)?;
    if !dir.is_dir() {
        return None;
    }
    // Reject a symlink pointing back at `$HOME` so we never scan the whole home folder.
    if let (Ok(canon_dir), Ok(canon_home)) = (std::fs::canonicalize(&dir), std::fs::canonicalize(&home)) {
        if canon_dir == canon_home {
            return None;
        }
    }
    Some(dir)
}

fn split_stem_ext(name: &str) -> (&str, &str) {
    name.split_at(name.rfind('.').filter(|&i| i > 0).unwrap_or(name.len()))
}

fn make_shell_item(id: u32, label: String, verb: String, children: Vec<ShellItem>) -> ShellItem {
    ShellItem {
        id,
        label,
        hint: None,
        mnemonic: None,
        verb,
        icon: None,
        enabled: true,
        checked: false,
        separator: false,
        children,
        deferred: None,
    }
}

/// Scans `root` for template files (and subdirectories up to [`MAX_DEPTH`]), returning menu items
/// and the id -> template path map.
pub(crate) fn scan_templates(root: &Path) -> (Vec<ShellItem>, HashMap<u32, PathBuf>) {
    let mut next_id = FIRST_TEMPLATE_ID;
    let mut remaining = MAX_TEMPLATES;
    let mut map = HashMap::new();
    let items = scan_dir(root, 0, &mut next_id, &mut remaining, &mut map);
    (items, map)
}

fn scan_dir(
    dir: &Path,
    depth: usize,
    next_id: &mut u32,
    remaining: &mut usize,
    map: &mut HashMap<u32, PathBuf>,
) -> Vec<ShellItem> {
    if *remaining == 0 {
        return Vec::new();
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    let mut dirs_found: Vec<(String, PathBuf)> = Vec::new();

    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name.ends_with('~') {
            continue;
        }
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_file() {
            files.push((name, path));
        } else if ft.is_dir() {
            dirs_found.push((name, path));
        } else if ft.is_symlink() {
            // Follow symlinks only to regular files, never directories, to avoid cycles.
            if std::fs::metadata(&path).is_ok_and(|m| m.is_file()) {
                files.push((name, path));
            }
        }
    }

    // Strip the extension from labels unless two files in the same folder share a stem.
    let mut stem_counts: HashMap<String, usize> = HashMap::new();
    for (name, _) in &files {
        let (stem, _) = split_stem_ext(name);
        *stem_counts.entry(stem.to_lowercase()).or_insert(0) += 1;
    }

    files.sort_by(|a, b| rf_core::sort::natural_cmp(&a.0.to_lowercase(), &b.0.to_lowercase()));
    dirs_found.sort_by(|a, b| rf_core::sort::natural_cmp(&a.0.to_lowercase(), &b.0.to_lowercase()));

    let mut items: Vec<ShellItem> = Vec::new();

    for (name, path) in files {
        if *remaining == 0 {
            break;
        }
        let (stem, ext) = split_stem_ext(&name);
        let label = if stem_counts.get(&stem.to_lowercase()).copied().unwrap_or(0) > 1 {
            name.clone()
        } else {
            stem.to_string()
        };
        let ext_lower = ext.trim_start_matches('.').to_ascii_lowercase();
        let id = *next_id;
        *next_id += 1;
        *remaining -= 1;
        map.insert(id, path);
        items.push(make_shell_item(id, label, format!("template:{ext_lower}"), Vec::new()));
    }

    if depth + 1 < MAX_DEPTH {
        for (name, path) in dirs_found {
            if *remaining == 0 {
                break;
            }
            let children = scan_dir(&path, depth + 1, next_id, remaining, map);
            if !children.is_empty() {
                items.push(make_shell_item(0, name, "template:dir".to_string(), children));
            }
        }
    }

    items.sort_by(|a, b| rf_core::sort::natural_cmp(&a.label.to_lowercase(), &b.label.to_lowercase()));
    items
}

/// Builds the synthetic "New" submenu carrying templates from `templates_root` for `target_dir`.
pub(crate) fn build_new_menu_from(target_dir: &Path, templates_root: &Path) -> (u64, Vec<ShellItem>) {
    if !target_dir.is_dir() {
        return (0, Vec::new());
    }
    let (templates, entries) = scan_templates(templates_root);
    if templates.is_empty() {
        return (0, Vec::new());
    }
    let session_id = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
    keep_session(Session { id: session_id, dir: target_dir.to_path_buf(), entries });

    // `split_shell_items` identifies the "New" submenu by a child with verb `NewFolder`.
    let mut children = Vec::with_capacity(templates.len() + 1);
    children.push(make_shell_item(0, String::new(), "NewFolder".to_string(), Vec::new()));
    children.extend(templates);

    (session_id, vec![make_shell_item(0, "New".to_string(), String::new(), children)])
}

/// Builds the "New" submenu for `target_dir` using the user's configured `XDG_TEMPLATES_DIR`.
pub(crate) fn build_new_menu(target_dir: &Path) -> (u64, Vec<ShellItem>) {
    let Some(root) = templates_dir() else {
        return (0, Vec::new());
    };
    build_new_menu_from(target_dir, &root)
}

/// Copies `template` into `dir` under a free name derived from the template's filename.
///
/// Uses `create_new(true)` so an existing file or dangling symlink is never overwritten.
pub(crate) fn create_from_template(dir: &Path, template: &Path) -> anyhow::Result<PathBuf> {
    let mut src = std::fs::File::open(template)?;
    let name = template
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .ok_or_else(|| anyhow::anyhow!("template has no file name"))?;
    let (stem, ext) = split_stem_ext(name);

    for n in 1u32..1000 {
        let candidate = if n == 1 {
            dir.join(format!("{stem}{ext}"))
        } else {
            dir.join(format!("{stem} ({n}){ext}"))
        };
        if std::fs::symlink_metadata(&candidate).is_ok() {
            continue;
        }
        match OpenOptions::new().write(true).create_new(true).open(&candidate) {
            Ok(mut dst) => {
                if let Err(e) = io::copy(&mut src, &mut dst) {
                    let _ = std::fs::remove_file(&candidate);
                    return Err(e.into());
                }
                return Ok(candidate);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    anyhow::bail!("could not find a free file name in {}", dir.display())
}

pub(crate) fn invoke_template(session: u64, id: u32) -> anyhow::Result<MenuOutcome> {
    let Some(s) = take_session(session) else {
        return Ok(MenuOutcome::Dismissed);
    };
    let Some(template) = s.entries.get(&id) else {
        return Ok(MenuOutcome::Dismissed);
    };
    let created = create_from_template(&s.dir, template)?;
    Ok(MenuOutcome::NewFile(created))
}

pub(crate) fn release(session: u64) {
    let _ = take_session(session);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rf-templates-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn xdg_templates_dir_expands_home_and_treats_home_itself_as_disabled() {
        let home = Path::new("/home/alice");
        let cfg = "# comment\nXDG_DESKTOP_DIR=\"$HOME/Desktop\"\nXDG_TEMPLATES_DIR=\"$HOME/Templates\"\n";
        assert_eq!(templates_dir_from_config(Some(cfg), home), Some(PathBuf::from("/home/alice/Templates")));

        let custom = "XDG_TEMPLATES_DIR=\"$HOME/My Templates\"\n";
        assert_eq!(templates_dir_from_config(Some(custom), home), Some(PathBuf::from("/home/alice/My Templates")));

        let abs = "XDG_TEMPLATES_DIR=\"/opt/shared/templates\"\n";
        assert_eq!(templates_dir_from_config(Some(abs), home), Some(PathBuf::from("/opt/shared/templates")));

        // xdg-user-dirs writes "$HOME/" when the Templates folder is disabled.
        assert_eq!(templates_dir_from_config(Some("XDG_TEMPLATES_DIR=\"$HOME/\"\n"), home), None);
        assert_eq!(templates_dir_from_config(Some("XDG_TEMPLATES_DIR=\"$HOME\"\n"), home), None);
        assert_eq!(templates_dir_from_config(Some("XDG_TEMPLATES_DIR=\"/home/alice/\"\n"), home), None);

        // Missing file or omitted entry falls back to $HOME/Templates.
        assert_eq!(templates_dir_from_config(None, home), Some(PathBuf::from("/home/alice/Templates")));
        assert_eq!(templates_dir_from_config(Some("XDG_DOWNLOAD_DIR=\"$HOME/Downloads\"\n"), home), Some(PathBuf::from("/home/alice/Templates")));
    }

    #[test]
    fn scan_templates_strips_unique_extensions_keeps_collisions_and_skips_hidden_files() {
        let root = scratch("scan");
        std::fs::write(root.join("Markdown.md"), b"# Title\n").unwrap();
        std::fs::write(root.join("Note.md"), b"").unwrap();
        std::fs::write(root.join("Note.txt"), b"").unwrap();
        std::fs::write(root.join("Makefile"), b"all:\n").unwrap();
        std::fs::write(root.join(".hidden.md"), b"").unwrap();
        std::fs::write(root.join("Draft.md~"), b"").unwrap();
        std::fs::create_dir_all(root.join("Code")).unwrap();
        std::fs::write(root.join("Code/Script.py"), b"#!/usr/bin/env python3\n").unwrap();
        std::fs::create_dir_all(root.join("EmptySubdir")).unwrap();

        let (items, map) = scan_templates(&root);
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, vec!["Code", "Makefile", "Markdown", "Note.md", "Note.txt"]);

        let md = items.iter().find(|i| i.label == "Markdown").unwrap();
        assert_eq!(md.verb, "template:md");
        assert_eq!(map.get(&md.id).unwrap(), &root.join("Markdown.md"));

        let code = items.iter().find(|i| i.label == "Code").unwrap();
        assert_eq!(code.verb, "template:dir");
        assert_eq!(code.children.len(), 1);
        assert_eq!(code.children[0].label, "Script");
        assert_eq!(code.children[0].verb, "template:py");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn creating_from_a_template_copies_contents_and_never_overwrites_existing_or_dangling_links() {
        let base = scratch("create");
        let templates = base.join("Templates");
        let target = base.join("Target");
        std::fs::create_dir_all(&templates).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(templates.join("Markdown.md"), b"# Notes\n").unwrap();

        let (session1, menu1) = build_new_menu_from(&target, &templates);
        assert_eq!(menu1.len(), 1);
        let md_item = menu1[0].children.iter().find(|c| c.label == "Markdown").expect("Markdown listed");
        let out1 = invoke_template(session1, md_item.id).unwrap();
        assert_eq!(out1, MenuOutcome::NewFile(target.join("Markdown.md")));
        assert_eq!(std::fs::read(target.join("Markdown.md")).unwrap(), b"# Notes\n");

        // Second creation gets " (2)" and preserves the first file.
        let (session2, menu2) = build_new_menu_from(&target, &templates);
        let md_item2 = menu2[0].children.iter().find(|c| c.label == "Markdown").unwrap();
        let out2 = invoke_template(session2, md_item2.id).unwrap();
        assert_eq!(out2, MenuOutcome::NewFile(target.join("Markdown (2).md")));
        assert_eq!(std::fs::read(target.join("Markdown (2).md")).unwrap(), b"# Notes\n");

        // Dangling symlink at "Markdown (3).md" must be skipped, never followed.
        let elsewhere = base.join("elsewhere.md");
        std::os::unix::fs::symlink(&elsewhere, target.join("Markdown (3).md")).unwrap();
        let (session3, menu3) = build_new_menu_from(&target, &templates);
        let md_item3 = menu3[0].children.iter().find(|c| c.label == "Markdown").unwrap();
        let out3 = invoke_template(session3, md_item3.id).unwrap();
        assert_eq!(out3, MenuOutcome::NewFile(target.join("Markdown (4).md")));
        assert!(!elsewhere.exists(), "dangling symlink target must never be created");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn empty_templates_folder_returns_no_menu_so_the_fallback_stays() {
        let base = scratch("empty");
        let templates = base.join("Templates");
        let target = base.join("Target");
        std::fs::create_dir_all(&templates).unwrap();
        std::fs::create_dir_all(&target).unwrap();

        let (session, menu) = build_new_menu_from(&target, &templates);
        assert_eq!(session, 0);
        assert!(menu.is_empty());

        let _ = std::fs::remove_dir_all(&base);
    }
}
