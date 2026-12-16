    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
    use crate::diskusage::DiskTree;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[repr(u8)]
    pub enum Phase {
        Sizes = 0,
        Starts = 1,
        Whole = 2,
        Done = 3,
    }

    #[derive(Default)]
    pub struct Progress {
        phase: AtomicU8,
        pub files_done: AtomicU64,
        pub files_total: AtomicU64,
        pub bytes_done: AtomicU64,
        pub bytes_total: AtomicU64,
    }
    impl Progress {
        pub fn phase(&self) -> Phase {
            match self.phase.load(Ordering::Relaxed) {
                0 => Phase::Sizes,
                1 => Phase::Starts,
                2 => Phase::Whole,
                _ => Phase::Done,
            }
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Dup {
        pub path: PathBuf,
        pub modified: u64,
        pub links: Vec<PathBuf>,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Group {
        pub size: u64,
        pub files: Vec<Dup>,
    }
    impl Group {
        pub fn wasted(&self) -> u64 {
            let plain = self.files.iter().filter(|d| d.links.is_empty()).count() as u64;
            let keep = if plain as usize == self.files.len() { 1 } else { 0 };
            self.size * plain.saturating_sub(keep)
        }
    }

    #[derive(Debug, Default, Clone)]
    pub struct Outcome {
        pub groups: Vec<Group>,
        pub skipped: u32,
        pub cancelled: bool,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Candidate {
        pub path: PathBuf,
        pub size: u64,
    }

    pub struct DupScan {
        progress: Arc<Progress>,
        outcome: Option<Outcome>,
    }
    impl DupScan {
        pub fn start(_tree: Arc<DiskTree>, _under: u32, _min: u64) -> DupScan {
            let progress = Arc::new(Progress::default());
            progress.phase.store(Phase::Done as u8, Ordering::Relaxed);
            DupScan { progress, outcome: Some(Outcome::default()) }
        }
        pub fn progress(&self) -> &Progress { &self.progress }
        pub fn take(&self) -> Option<Outcome> { self.outcome.clone() }
        pub fn cancel(&self) {}
    }

    pub fn unchanged(_path: &Path, _size: u64, _modified: u64) -> bool { false }
    pub fn readers_for(_root: &Path) -> usize { 1 }
