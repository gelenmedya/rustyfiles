    use std::path::Path;
    use crate::thumbs::Bgra;
    pub fn set_enabled(_on: bool) {}
    pub fn handles(_path: &Path) -> bool { false }
    pub fn thumbnail(_path: &Path, _size: u32) -> Option<Bgra> { None }
