use std::path::{Path, PathBuf};

use crate::ctxmenu::ShellIcon;

#[derive(Debug, Clone)]
pub struct App {
    pub name: String,
    pub icon_location: String,
    pub icon_index: i32,
    pub icon: Option<ShellIcon>,
}

pub fn handlers(_ext: &str) -> Vec<App> {
    Vec::new()
}

pub fn ext_for_items(items: &[PathBuf]) -> Option<String> {
    let ext = |p: &Path| p.extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase()));
    let first = ext(items.first()?)?;
    items.iter().all(|p| ext(p).as_ref() == Some(&first)).then_some(first)
}

pub fn invoke(ext: &str, name: &str, _items: &[PathBuf]) -> anyhow::Result<()> {
    anyhow::bail!("no handler named {name:?} for {ext} (not available on Linux)")
}
