    use std::path::Path;
    use std::sync::Arc;
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Launch {
        Page(String),
        Control(String),
        Command(String),
        Shell(String),
    }
    impl Launch {
        pub fn encode(&self) -> String { String::new() }
        pub fn decode(_s: &str) -> Option<Launch> { None }
        pub fn is_classic(&self) -> bool { false }
    }
    #[derive(Debug, Clone)]
    pub struct Entry {
        pub name: String,
        pub place: String,
        pub keywords: String,
        pub launch: Launch,
    }
    pub fn get_or_start(_cache_dir: &Path) -> Option<Arc<Vec<Entry>>> { None }
    pub fn open(_l: &Launch) -> anyhow::Result<()> { Ok(()) }
