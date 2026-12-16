    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    pub fn available() -> bool { false }
    pub fn folder_sizes(_dirs: &[PathBuf]) -> HashMap<PathBuf, u64> { HashMap::new() }
    pub fn forget(_parent: &Path) {}
    pub fn search(_pattern: &str, _dirs_only: bool, _max: usize) -> Vec<(PathBuf, bool)> { Vec::new() }
