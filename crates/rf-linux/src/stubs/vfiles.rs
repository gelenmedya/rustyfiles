    use std::path::{Path, PathBuf};
    use std::sync::atomic::AtomicBool;
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Clash { KeepBoth, Skip, Replace }
    #[derive(Debug, Clone, Default)]
    pub struct Progress<'a> {
        pub bytes: (u64, u64),
        pub files: (usize, usize),
        pub current: Option<&'a str>,
    }
    #[derive(Debug, Clone, Default)]
    pub struct Pasted {
        pub arrived: Vec<PathBuf>,
        pub failed: usize,
        pub first_error: Option<String>,
        pub cancelled: bool,
    }
    pub fn clipboard_has() -> bool { false }
    pub fn clipboard_clashes(_dest: &Path) -> anyhow::Result<Vec<String>> { Ok(Vec::new()) }
    pub fn paste_clipboard_with(_dest: &Path, _clash: Clash, _progress: &mut dyn FnMut(Progress), _cancel: &AtomicBool) -> anyhow::Result<Pasted> {
        Ok(Pasted::default())
    }
    pub fn drag_paths(_data: *mut std::ffi::c_void, _fetch: bool) -> Option<Vec<PathBuf>> { None }
    pub fn keep_dropped(paths: Vec<PathBuf>) -> Vec<PathBuf> { paths }
