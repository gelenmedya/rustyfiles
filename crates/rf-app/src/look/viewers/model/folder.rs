//! The files that belong to a model: its materials and pictures.
//!
//! A model names them, often by a path on somebody else's computer. Only the model's own folder and a few folders in it are looked
//! into, by the file's name; never a path or an address the model gives.
use std::{collections::HashMap, path::{Path, PathBuf}};

/// The files that a model may use, listed once: hundreds of materials would otherwise ask the disk thousands of times.
pub struct Folder(HashMap<String, PathBuf>);

impl Folder {
    pub fn of(model: &Path) -> Self {
        let mut files = HashMap::new();
        let Some(folder) = model.parent() else { return Self(files) };
        let own = model.with_extension("fbm");
        let own = own.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut look = |folder: &Path| for entry in std::fs::read_dir(folder).into_iter().flatten().flatten().take(20_000) {
            // (a link is not followed: it can lead anywhere)
            if entry.file_type().is_ok_and(|t| t.is_file()) {
                files.entry(entry.file_name().to_string_lossy().to_lowercase()).or_insert_with(|| entry.path());
            }
        };
        look(folder);
        for name in ["textures","texture","tex","maps","images",&own] {
            let inner = folder.join(name);
            if inner.symlink_metadata().is_ok_and(|m| m.is_dir()) { look(&inner); }
        }
        Self(files)
    }

    pub fn find(&self, name: &str) -> Option<PathBuf> {
        let name = name.rsplit(['/','\\']).next()?.trim().to_lowercase();
        self.0.get(&name).cloned()
    }
}
