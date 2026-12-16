    use std::path::Path;
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct Editable {
        pub title: String,
        pub subject: String,
        pub tags: String,
        pub comment: String,
        pub authors: String,
    }
    pub fn media_props(_path: &Path) -> Vec<(&'static str, String)> { Vec::new() }
    pub fn editable(_path: &Path) -> Option<Editable> { None }
    pub fn set_editable(_path: &Path, _old: &Editable, _new: &Editable) -> anyhow::Result<()> { Ok(()) }
