    use std::path::PathBuf;
    #[derive(Debug, Clone)]
    pub struct Library {
        pub file: PathBuf,
        pub name: String,
        pub folders: Vec<PathBuf>,
        pub default_save: Option<PathBuf>,
    }
    pub fn list() -> Vec<Library> { Vec::new() }
    pub fn load(_path: &std::path::Path) -> Option<Library> { None }
