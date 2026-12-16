    use std::path::{Path, PathBuf};
    #[derive(Debug, Clone)]
    pub struct Hit {
        pub path: PathBuf,
        pub entry: rf_core::Entry,
    }
    pub fn is_indexed(_root: &Path) -> bool { false }
    pub fn search(
        _root: &Path,
        _query: &str,
        _max: usize,
        _cancel: &dyn Fn() -> bool,
        _on_batch: &mut dyn FnMut(Vec<Hit>),
    ) -> anyhow::Result<u64> {
        Ok(0)
    }
