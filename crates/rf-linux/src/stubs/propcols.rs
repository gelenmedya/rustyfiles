use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;
use rf_core::propcols::{PropCell, PropKind, PropValue};

pub fn kind_of_vartype(vt: u16) -> PropKind {
    if vt & 0xf000 != 0 {
        return PropKind::Text;
    }
    match vt {
        2..=6 | 16..=23 => PropKind::Number,
        11 => PropKind::Bool,
        64 => PropKind::DateTime,
        _ => PropKind::Text,
    }
}

pub fn is_online_only(attributes: u32) -> bool {
    attributes & (rf_core::attrs::OFFLINE | rf_core::attrs::RECALL_ON_OPEN | rf_core::attrs::RECALL_ON_DATA_ACCESS) != 0
}

pub fn filetime_to_unix_ms(ticks: u64) -> i64 {
    if ticks == 0 {
        return 0;
    }
    (ticks / 10_000) as i64 - 11_644_473_600_000
}

pub fn date_value(ticks: u64) -> PropValue {
    if ticks == 0 { PropValue::Empty } else { PropValue::Int(filetime_to_unix_ms(ticks)) }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropInfo {
    pub canonical: String,
    pub display: String,
    pub kind: PropKind,
    pub default_width: u16,
    pub multiple: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listing { Viewable, Column }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadFail { Timeout, Unavailable, OnlineOnly }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchEnd { Finished, Cancelled, Stalled }

pub trait PropSource: Send + Sync {
    fn read(&self, path: &Path, names: &[Arc<str>]) -> Result<Vec<PropCell>, ReadFail>;
}

pub struct SystemSource;
impl SystemSource {
    pub fn new(_limit: Duration) -> Self { Self }
    pub fn with_flags(_limit: Duration, _flags: i32) -> Self { Self }
}
impl PropSource for SystemSource {
    fn read(&self, _path: &Path, _names: &[Arc<str>]) -> Result<Vec<PropCell>, ReadFail> {
        Err(ReadFail::Unavailable)
    }
}

pub fn precheck(attributes: u32) -> Result<(), ReadFail> {
    if is_online_only(attributes) {
        Err(ReadFail::OnlineOnly)
    } else if attributes & rf_core::attrs::DIRECTORY != 0 {
        Err(ReadFail::Unavailable)
    } else {
        Ok(())
    }
}

pub const COMMENT: &str = "System.Comment";
pub const QUEUE_WAIT: Duration = Duration::from_secs(10);
pub const STRIKES: usize = 3;
pub const STALL_PAUSE: Duration = Duration::from_secs(10);

type FakeAnswer = dyn Fn(&Path, &[Arc<str>]) -> Result<Vec<PropCell>, ReadFail> + Send + Sync;

pub struct FakeSource {
    answer: Box<FakeAnswer>,
    pub calls: AtomicUsize,
}

impl FakeSource {
    pub fn new(answer: impl Fn(&Path, &[Arc<str>]) -> Result<Vec<PropCell>, ReadFail> + Send + Sync + 'static) -> Self {
        Self { answer: Box::new(answer), calls: AtomicUsize::new(0) }
    }
}

impl PropSource for FakeSource {
    fn read(&self, path: &Path, names: &[Arc<str>]) -> Result<Vec<PropCell>, ReadFail> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        (self.answer)(path, names)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueJob {
    pub path: PathBuf,
    pub size: u64,
    pub modified_ms: i64,
}

pub struct Done {
    pub job: QueueJob,
    pub names: Arc<[Arc<str>]>,
    pub result: Result<Vec<PropCell>, ReadFail>,
}

pub struct ReadQueue;
impl ReadQueue {
    pub fn new(_src: Arc<dyn PropSource>, _sink: impl Fn(Done) + Send + Sync + 'static) -> Self { Self }
    pub fn replace(&self, _names: Arc<[Arc<str>]>, _jobs: Vec<QueueJob>) {}
    pub fn clear(&self) {}
    pub fn waiting(&self) -> usize { 0 }
    pub fn paused(&self) -> bool { false }
}

pub fn list_properties(_which: Listing) -> Vec<PropInfo> { Vec::new() }
pub fn describe(names: &[Arc<str>]) -> Vec<Option<PropInfo>> { vec![None; names.len()] }
pub fn read_batch<T>(
    _src: &dyn PropSource,
    _jobs: impl IntoIterator<Item = (T, PathBuf)>,
    _names: &[Arc<str>],
    _cancel: &AtomicBool,
    _on_result: impl FnMut(T, Result<Vec<PropCell>, ReadFail>),
) -> BatchEnd {
    BatchEnd::Finished
}
