    use std::path::{Path, PathBuf};
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum State { Building, Ready, Failed }
    pub fn start(_roots: Vec<PathBuf>, _dir: PathBuf) {}
    pub fn stop() {}
    pub fn status() -> Vec<(PathBuf, State, usize, usize)> { Vec::new() }
    pub fn entries_so_far() -> Vec<(PathBuf, usize)> { Vec::new() }
    pub fn local_roots(_hard_drives: bool) -> Vec<PathBuf> { Vec::new() }
    pub fn network_roots() -> Vec<PathBuf> { Vec::new() }
    pub fn roots_for_letters(_letters: &[String]) -> Vec<PathBuf> { Vec::new() }
    pub fn running() -> bool { false }
    pub fn search(_query: &str, _under: &Path, _include_hidden: bool, _max: usize) -> Option<Vec<PathBuf>> { None }
    pub fn search_ranked(_query: &str, _under: &Path, _include_hidden: bool, _max: usize, _rank: &(dyn Fn(&str) -> Option<i32> + Sync)) -> Option<Vec<(i32, PathBuf)>> { None }
    pub fn search_ranked_entries(
        _pattern: &str,
        _under: &Path,
        _include_hidden: bool,
        _dirs_only: bool,
        _max: usize,
        _rank: &(dyn Fn(&str) -> Option<i32> + Sync),
    ) -> Option<Vec<(i32, PathBuf, bool)>> { None }
    pub fn release_drive(_letter: char) -> usize { 0 }
