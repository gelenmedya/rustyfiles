    use std::path::{Path, PathBuf};
    use std::time::Duration;
    pub fn lies_in(exe: &Path, dir: &Path) -> bool { exe.starts_with(dir) }
    pub fn running_in(_dir: &Path) -> Vec<(u32, PathBuf)> { Vec::new() }
    pub fn end_in(_dir: &Path, _wait: Duration) -> usize { 0 }
