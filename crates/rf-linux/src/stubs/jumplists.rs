use std::path::PathBuf;
use std::time::Duration;

use crate::dock::IconSource;

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct AppKey {
    pub aumid: Option<String>,
    pub exe: Option<PathBuf>,
}

impl AppKey {
    pub fn from_aumid(aumid: impl Into<String>) -> Self {
        AppKey { aumid: Some(aumid.into()), exe: None }
    }

    pub fn from_exe(exe: impl Into<PathBuf>) -> Self {
        AppKey { aumid: None, exe: Some(exe.into()) }
    }

    pub fn is_empty(&self) -> bool {
        self.aumid.is_none() && self.exe.is_none()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Which {
    #[default]
    Unknown,
    Neither,
    Recent,
    Frequent,
    Both,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JumpTarget {
    File(PathBuf),
    Link { program: PathBuf, arguments: String, working_dir: Option<PathBuf>, aumid: Option<String> },
    Separator,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JumpItem {
    pub title: String,
    pub icon: Option<IconSource>,
    pub target: JumpTarget,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JumpCategory {
    pub name: String,
    pub items: Vec<JumpItem>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JumpList {
    pub tasks: Vec<JumpItem>,
    pub custom: Vec<JumpCategory>,
    pub pinned: Vec<JumpItem>,
    pub recent: Vec<JumpItem>,
    pub frequent: Vec<JumpItem>,
    pub which: Which,
}

impl JumpList {
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty() && self.custom.iter().all(|c| c.items.is_empty()) && self.pinned.is_empty() && self.recent.is_empty() && self.frequent.is_empty()
    }

    pub fn automatic(&self) -> &[JumpItem] {
        match self.which {
            Which::Frequent => &self.frequent,
            Which::Neither => &[],
            Which::Unknown | Which::Recent | Which::Both => &self.recent,
        }
    }
}

pub const BUDGET: Duration = Duration::from_secs(5);

pub fn read(app: &AppKey, limit: usize) -> JumpList {
    let _ = (app, limit);
    JumpList::default()
}

pub fn open(_item: &JumpItem) -> anyhow::Result<()> {
    anyhow::bail!("jump lists are not available on Linux")
}
