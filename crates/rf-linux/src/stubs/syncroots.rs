use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncRoot {
    pub name: String,
    pub path: PathBuf,
    pub provider: String,
    pub namespace: Option<String>,
}

impl SyncRoot {
    pub fn shell_item(&self) -> Option<String> {
        self.namespace.as_ref().map(|c| format!("::{c}"))
    }
}

pub fn without_root_items(pinned: Vec<SyncRoot>, roots: &[SyncRoot]) -> Vec<SyncRoot> {
    let is_root_item = |p: &SyncRoot| {
        p.namespace.as_deref().is_some_and(|c| roots.iter().any(|r| r.namespace.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(c))))
    };
    pinned.into_iter().filter(|p| !is_root_item(p)).collect()
}

pub fn id_parts(id: &str) -> (&str, &str, &str) {
    let mut it = id.splitn(3, '!');
    let provider = it.next().unwrap_or(id);
    (provider, it.next().unwrap_or(""), it.next().unwrap_or(""))
}

pub fn shown_name(display: Option<&str>, id: &str) -> String {
    if let Some(d) = display.map(str::trim).filter(|d| !d.is_empty()) {
        return d.to_string();
    }
    match id_parts(id) {
        (p, _, "") => p.to_string(),
        (p, _, account) => format!("{p} - {account}"),
    }
}

pub fn list() -> Vec<SyncRoot> {
    Vec::new()
}

pub fn pinned_folders() -> Vec<SyncRoot> {
    Vec::new()
}
