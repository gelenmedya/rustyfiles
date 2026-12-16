    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use crate::thumbs::Bgra;

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub struct Key;
    pub struct Store;

    pub fn configure(_dir: Option<PathBuf>, _enabled: bool, _limit_mb: u64) {}
    pub fn store() -> Option<Arc<Store>> { None }
    pub fn usage() -> Option<(u64, u64)> { None }
    pub fn clear_async(_dir: Option<PathBuf>) {}
    pub fn key_for(_path: &Path, _px: u32, _fit: u32, _kind: u8) -> Option<(Arc<Store>, Key)> { None }
    pub fn get_safe(_store: &Store, _key: &Key) -> Option<Bgra> { None }
    pub fn put_safe(_store: &Store, _key: &Key, _b: &Bgra) {}
