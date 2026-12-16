    use std::path::{Path, PathBuf};
    pub fn expand_env(s: &str) -> String { s.to_string() }
    pub fn is_network(p: &Path) -> bool { crate::drives::is_network_path(p) }
    pub fn is_known(_p: &Path) -> bool { false }
    pub fn folder_label(_p: &Path, _attrs: Option<u32>) -> Option<std::sync::Arc<str>> { None }
    pub fn label_if_known(_p: &Path) -> Option<std::sync::Arc<str>> { None }
    pub fn warm<I: IntoIterator<Item = PathBuf>>(_dirs: I) -> usize { 0 }
