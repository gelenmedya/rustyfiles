    use std::path::{Path, PathBuf};
    pub fn full_name() -> Option<String> { None }
    pub fn store_update_available() -> anyhow::Result<bool> { Ok(false) }
    pub fn launch_path(exe: &Path) -> PathBuf { exe.to_path_buf() }
    pub fn is_packaged() -> bool { false }
