//! Starting apps from the Start panel on Linux: the application's `.desktop` entry starts it and names its file.

use std::path::{Path, PathBuf};

use crate::apps::App;

pub fn launch(app: &App) -> anyhow::Result<()> {
    crate::apps::launch(app)
}

pub fn location(app: &App) -> Option<PathBuf> {
    crate::apps::entry_path(&app.id)
}

pub fn launch_as_admin(_app: &App) -> anyhow::Result<()> {
    anyhow::bail!("not supported on Linux yet")
}

pub fn launch_file_as_admin(_path: &Path) -> anyhow::Result<()> {
    anyhow::bail!("not supported on Linux yet")
}

pub fn is_cancelled(_e: &anyhow::Error) -> bool {
    false
}

/// The target a shell item's parsing path names ([`App::parsing`]). None on Linux in stage 1: no shell property store.
pub(crate) fn target_of(_parsing: &str) -> Option<PathBuf> {
    None
}
