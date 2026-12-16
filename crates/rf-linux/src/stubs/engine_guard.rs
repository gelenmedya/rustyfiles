//! Linux stand-in for the shell file-operation engine guard.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Rename,
    PermanentDelete,
    RecycleDelete,
    Copy,
    Move,
    RestoreFromBin,
    DeleteFromBin,
}

impl Op {
    pub fn what(self) -> &'static str {
        match self {
            Op::Rename => "Renaming",
            Op::PermanentDelete => "Deleting some of these items",
            Op::RecycleDelete => "Moving to the Recycle Bin",
            Op::Copy => "This copy",
            Op::Move => "This move",
            Op::RestoreFromBin => "Restoring from the Recycle Bin",
            Op::DeleteFromBin => "Deleting in the Recycle Bin",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    Shell,
    Own,
    Refuse,
}

pub fn plan(op: Op, shell_present: bool) -> Plan {
    if shell_present {
        return Plan::Shell;
    }
    match op {
        Op::Rename | Op::PermanentDelete => Plan::Own,
        Op::RecycleDelete | Op::Copy | Op::Move | Op::RestoreFromBin | Op::DeleteFromBin => Plan::Refuse,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoShellEngine {
    pub op: Op,
}

impl std::fmt::Display for NoShellEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} needs the Windows shell (Explorer), and no shell is running. Nothing was changed.", self.op.what())
    }
}

impl std::error::Error for NoShellEngine {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartlyDone {
    pub op: Op,
    pub left: Option<usize>,
}

impl std::fmt::Display for PartlyDone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let items = match self.left {
            Some(1) => "1 item".to_string(),
            Some(n) => format!("{n} items"),
            None => "Some items".to_string(),
        };
        match self.op {
            Op::Copy | Op::Move => {
                let verb = if self.op == Op::Copy { "copied" } else { "moved" };
                write!(f, "{items} could not be {verb} because that needs the Windows shell (Explorer), and no shell is running. Everything else was done.")
            }
            _ => write!(f, "{items} could not be deleted (locked, read-only or access denied); the rest was deleted. No shell is running to show details."),
        }
    }
}

impl std::error::Error for PartlyDone {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineStalled {
    pub op: Op,
    pub waited: Duration,
}

impl std::fmt::Display for EngineStalled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "The Windows file engine did not start within {} s ({}). Explorer may have closed or hung; the operation may still finish, look at the engine's own window.",
            self.waited.as_secs(),
            self.op.what()
        )
    }
}

impl std::error::Error for EngineStalled {}

thread_local! {
    static FORCED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

pub fn shell_present() -> bool {
    FORCED.with(|f| f.get()).unwrap_or(true)
}

pub fn with_forced_shell<R>(present: bool, f: impl FnOnce() -> R) -> R {
    struct Reset(Option<bool>);
    impl Drop for Reset {
        fn drop(&mut self) {
            FORCED.with(|c| c.set(self.0));
        }
    }
    let _reset = Reset(FORCED.with(|c| c.replace(Some(present))));
    f()
}

pub fn with_no_shell<R>(f: impl FnOnce() -> R) -> R {
    with_forced_shell(false, f)
}

pub fn not_run_without_shell(test: &str) -> bool {
    if shell_present() {
        return false;
    }
    eprintln!("NOT RUN: {test} needs the Windows shell (the engine of IFileOperation / the shell's window list), and no shell window exists on this machine now");
    true
}

pub const START_LIMIT: Duration = Duration::from_secs(60);

pub struct Life {
    started: AtomicBool,
}

impl Life {
    pub fn new() -> Arc<Life> {
        Arc::new(Life { started: AtomicBool::new(false) })
    }

    pub fn signal(&self) {
        self.started.store(true, Ordering::Release);
    }

    pub fn alive(&self) -> bool {
        self.started.load(Ordering::Acquire)
    }

    pub fn beat(&self) {}
}

pub fn supervise_with<T: Send + 'static>(
    _op: Op,
    _life: Arc<Life>,
    _limit: Duration,
    _poll: Duration,
    job: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    job()
}

pub fn supervise<T: Send + 'static>(op: Op, life: Arc<Life>, job: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> anyhow::Result<T> {
    supervise_with(op, life, START_LIMIT, Duration::from_millis(100), job)
}
