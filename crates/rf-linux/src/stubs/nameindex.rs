    use std::path::PathBuf;
    pub fn default_excluded_names() -> &'static [&'static str] {
        &[".git", "node_modules", "target", ".cache", "__pycache__"]
    }
    pub fn set_excluded(_dirs: &[PathBuf]) {}
