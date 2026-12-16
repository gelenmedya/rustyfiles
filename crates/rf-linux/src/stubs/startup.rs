//! Linux stand-in for reading and running Windows start-up programs.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Hive {
    CurrentUser,
    LocalMachine,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum View {
    Native,
    Wow32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegData {
    Sz(String),
    ExpandSz(String),
    Binary(Vec<u8>),
    Dword(u32),
    Other(u32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegValue {
    pub name: String,
    pub data: RegData,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Source {
    PolicyRunMachine,
    PolicyRunMachine32,
    PolicyRunUser,
    RunMachine,
    RunMachine32,
    RunUser,
    RunOnceMachine,
    RunOnceMachine32,
    RunOnceUser,
    StartupFolderUser,
    StartupFolderCommon,
}

impl Source {
    pub const ALL: [Source; 11] = [
        Source::PolicyRunMachine,
        Source::PolicyRunMachine32,
        Source::PolicyRunUser,
        Source::RunMachine,
        Source::RunMachine32,
        Source::RunUser,
        Source::RunOnceMachine,
        Source::RunOnceMachine32,
        Source::RunOnceUser,
        Source::StartupFolderUser,
        Source::StartupFolderCommon,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Source::PolicyRunMachine => "HKLM Policies Run",
            Source::PolicyRunMachine32 => "HKLM Policies Run (32-bit)",
            Source::PolicyRunUser => "HKCU Policies Run",
            Source::RunMachine => "HKLM Run",
            Source::RunMachine32 => "HKLM Run (32-bit)",
            Source::RunUser => "HKCU Run",
            Source::RunOnceMachine => "HKLM RunOnce",
            Source::RunOnceMachine32 => "HKLM RunOnce (32-bit)",
            Source::RunOnceUser => "HKCU RunOnce",
            Source::StartupFolderUser => "Startup folder (user)",
            Source::StartupFolderCommon => "Startup folder (common)",
        }
    }

    pub fn kind(self) -> SourceKind {
        match self {
            Source::PolicyRunMachine | Source::PolicyRunMachine32 | Source::PolicyRunUser | Source::RunMachine | Source::RunMachine32 | Source::RunUser => {
                SourceKind::Run
            }
            Source::RunOnceMachine | Source::RunOnceMachine32 | Source::RunOnceUser => SourceKind::RunOnce,
            Source::StartupFolderUser | Source::StartupFolderCommon => SourceKind::Folder,
        }
    }

    pub fn hive(self) -> Hive {
        match self {
            Source::PolicyRunUser | Source::RunUser | Source::RunOnceUser | Source::StartupFolderUser => Hive::CurrentUser,
            _ => Hive::LocalMachine,
        }
    }

    pub fn is_machine_wide(self) -> bool {
        self.hive() == Hive::LocalMachine
    }

    pub fn registry_key(self) -> Option<(Hive, View, &'static str)> {
        None
    }

    pub fn approval_subkey(self) -> Option<&'static str> {
        match self {
            Source::RunMachine | Source::RunUser => Some("Run"),
            Source::RunMachine32 => Some("Run32"),
            Source::StartupFolderUser | Source::StartupFolderCommon => Some("StartupFolder"),
            _ => None,
        }
    }

    pub fn user_approval_key(self) -> Option<String> {
        self.approval_subkey().map(|_| String::new())
    }

    pub fn approval_key(self) -> Option<(Hive, String)> {
        self.approval_subkey().map(|_| (self.hive(), String::new()))
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Run,
    RunOnce,
    Folder,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Approval {
    NotApplicable,
    NoRecord,
    Enabled { changed: Option<u64> },
    Disabled { since: Option<u64> },
    Unknown,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct RunOnceFlags {
    pub delete_after: bool,
    pub run_in_safe_mode: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Presence {
    Found,
    Missing,
    Unknown,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Running {
    Yes,
    No,
    Maybe,
    NotChecked,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ShortcutState {
    NotShortcut,
    Resolved,
    Unreadable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupEntry {
    pub source: Source,
    pub ordinal: usize,
    pub name: String,
    pub command: String,
    pub expanded: String,
    pub program: String,
    pub args: String,
    pub working_dir: String,
    pub show: Option<i32>,
    pub file_path: Option<String>,
    pub runonce: Option<RunOnceFlags>,
    pub shortcut: ShortcutState,
    pub run_as_admin: bool,
    pub approval: Approval,
    pub presence: Presence,
    pub running: Running,
}

impl StartupEntry {
    pub fn enabled(&self) -> bool {
        matches!(self.approval, Approval::NotApplicable | Approval::NoRecord | Approval::Enabled { .. })
    }

    pub fn disabled(&self) -> bool {
        matches!(self.approval, Approval::Disabled { .. })
    }

    pub fn approval_unknown(&self) -> bool {
        self.approval == Approval::Unknown
    }

    pub fn missing(&self) -> bool {
        self.presence == Presence::Missing
    }

    pub fn already_running(&self) -> bool {
        self.running == Running::Yes
    }

    pub fn probably_running(&self) -> bool {
        matches!(self.running, Running::Yes | Running::Maybe)
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub total: usize,
    pub enabled: usize,
    pub disabled: usize,
    pub approval_unknown: usize,
    pub missing_program: usize,
    pub already_running: usize,
}

pub fn counts_by_source(entries: &[StartupEntry]) -> Vec<(Source, Counts)> {
    let _ = entries;
    Vec::new()
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum UnknownApproval {
    Skip,
    Run,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanOptions {
    pub safe_mode: bool,
    pub elevated: bool,
    pub unknown_approval: UnknownApproval,
    pub skip_running: bool,
    pub critical_programs: Vec<String>,
    pub critical_gap_ms: u32,
    pub shell_ready_limit_ms: u32,
    pub settle_ms: u32,
    pub stagger_ms: u32,
    pub runonce_wait_ms: u32,
}

impl Default for PlanOptions {
    fn default() -> Self {
        PlanOptions {
            safe_mode: false,
            elevated: false,
            unknown_approval: UnknownApproval::Skip,
            skip_running: true,
            critical_programs: vec!["ctfmon.exe".to_string()],
            critical_gap_ms: 100,
            shell_ready_limit_ms: 30_000,
            settle_ms: 2_000,
            stagger_ms: 500,
            runonce_wait_ms: 60_000,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SkipReason {
    SafeMode,
    NeedsAdmin,
    Disabled,
    ApprovalUnknown,
    ShortcutUnreadable,
    NoProgram,
    MissingProgram,
    UnexpandedVariable,
    NeedsElevation,
    AlreadyRunning,
    Duplicate(usize),
}

impl SkipReason {
    pub fn short(self) -> &'static str {
        match self {
            SkipReason::SafeMode => "safe-mode",
            SkipReason::NeedsAdmin => "needs-admin",
            SkipReason::Disabled => "disabled",
            SkipReason::ApprovalUnknown => "approval-unknown",
            SkipReason::ShortcutUnreadable => "shortcut-unreadable",
            SkipReason::NoProgram => "no-program",
            SkipReason::MissingProgram => "missing",
            SkipReason::UnexpandedVariable => "unexpanded-variable",
            SkipReason::NeedsElevation => "needs-elevation",
            SkipReason::AlreadyRunning => "already-running",
            SkipReason::Duplicate(_) => "duplicate",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DeleteWhen {
    BeforeLaunch,
    AfterRun,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Step {
    WaitShellReady { limit_ms: u32 },
    Wait { ms: u32 },
    Skip { entry: usize, reason: SkipReason },
    DeleteRunOnce { entry: usize, when: DeleteWhen },
    Launch { entry: usize, critical: bool, wait_exit_ms: Option<u32>, recheck_running: bool },
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Plan {
    pub steps: Vec<Step>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct PlanSummary {
    pub launches: usize,
    pub critical_launches: usize,
    pub skips: Vec<(&'static str, usize)>,
    pub deletes_before: usize,
    pub deletes_after: usize,
    pub waits_ms: u64,
}

impl Plan {
    pub fn summary(&self) -> PlanSummary {
        PlanSummary::default()
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Names {
    Show,
    Hide,
}

pub fn format_plan(_entries: &[StartupEntry], _plan: &Plan, _names: Names) -> String {
    String::new()
}

pub fn format_summary(_s: &PlanSummary) -> String {
    String::new()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    ExplorerRunning,
    ProcessListUnreadable,
}

#[derive(Debug)]
pub struct ShellModeToken(());

impl ShellModeToken {
    pub fn detect() -> Result<ShellModeToken, Refusal> {
        Err(Refusal::ExplorerRunning)
    }
}

pub struct LaunchRequest<'a> {
    pub entry: &'a StartupEntry,
    pub wait_exit_ms: Option<u32>,
    pub stop: &'a dyn Fn() -> bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchOutcome {
    Started,
    Exited(u32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchError {
    Failed(String),
    TimedOut,
    Interrupted,
}

pub trait Launcher {
    fn launch(&mut self, req: &LaunchRequest) -> Result<LaunchOutcome, LaunchError>;
    fn already_running(&mut self, _entry: &StartupEntry) -> bool {
        false
    }
}

pub trait RunOnceStore {
    fn delete(&mut self, source: Source, name: &str) -> Result<(), String>;
}

pub trait Pacer {
    fn wait(&mut self, ms: u32);
    fn wait_shell_ready(&mut self, limit_ms: u32) -> bool;
    fn stop_requested(&mut self) -> bool {
        false
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Skipped(SkipReason),
    Launched,
    LaunchedAndEnded(u32),
    LaunchFailed(String),
    LaunchTimedOut,
    LaunchInterrupted,
    NotLaunchedDeleteFailed,
    Deleted(DeleteWhen),
    DeleteFailed(DeleteWhen, String),
    ShellReady(bool),
    BadIndex,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub entry: Option<usize>,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct RunReport {
    pub records: Vec<Record>,
    pub stopped_early: bool,
}

impl RunReport {
    pub fn launched(&self) -> usize {
        self.records.iter().filter(|r| matches!(r.outcome, Outcome::Launched | Outcome::LaunchedAndEnded(_))).count()
    }

    pub fn failed(&self) -> usize {
        self.records.iter().filter(|r| matches!(r.outcome, Outcome::LaunchFailed(_) | Outcome::LaunchTimedOut | Outcome::NotLaunchedDeleteFailed)).count()
    }

    pub fn log_lines(&self, entries: &[StartupEntry]) -> Vec<String> {
        let _ = entries;
        Vec::new()
    }
}

pub trait SessionMarker {
    fn already_ran(&self) -> bool;
    fn mark_ran(&mut self);
}

pub fn run_all(_entries: &[StartupEntry], _plan: &Plan, _launcher: &mut dyn Launcher, _store: &mut dyn RunOnceStore, _pacer: &mut dyn Pacer) -> RunReport {
    RunReport::default()
}

pub fn run_session(
    entries: &[StartupEntry],
    plan: &Plan,
    launcher: &mut dyn Launcher,
    store: &mut dyn RunOnceStore,
    pacer: &mut dyn Pacer,
    marker: &mut dyn SessionMarker,
) -> Option<RunReport> {
    if marker.already_ran() {
        return None;
    }
    let report = run_all(entries, plan, launcher, store, pacer);
    if !report.stopped_early {
        marker.mark_ran();
    }
    Some(report)
}

pub fn is_safe_mode() -> bool {
    false
}

pub fn session_options() -> PlanOptions {
    PlanOptions::default()
}

pub fn list() -> Vec<StartupEntry> {
    Vec::new()
}

pub fn logon_session_key() -> Option<String> {
    None
}

pub struct ShellLauncher(());

impl ShellLauncher {
    pub fn new(_token: &ShellModeToken) -> ShellLauncher {
        ShellLauncher(())
    }
}

impl Launcher for ShellLauncher {
    fn launch(&mut self, _req: &LaunchRequest) -> Result<LaunchOutcome, LaunchError> {
        Err(LaunchError::Failed("starting programs is not available on Linux".into()))
    }
}

pub struct RegistryRunOnce(());

impl RegistryRunOnce {
    pub fn new(_token: &ShellModeToken) -> RegistryRunOnce {
        RegistryRunOnce(())
    }
}

impl RunOnceStore for RegistryRunOnce {
    fn delete(&mut self, _source: Source, _name: &str) -> Result<(), String> {
        Err("deleting RunOnce values is not available on Linux".into())
    }
}

pub struct FileSessionMarker {
    path: PathBuf,
    key: String,
}

impl FileSessionMarker {
    pub const FILE_NAME: &'static str = "shell-startup-session.txt";

    pub fn new(dir: &Path, key: &str) -> FileSessionMarker {
        FileSessionMarker { path: dir.join(Self::FILE_NAME), key: key.trim().to_string() }
    }

    pub fn for_this_sign_in(_dir: &Path) -> Option<FileSessionMarker> {
        None
    }
}

impl SessionMarker for FileSessionMarker {
    fn already_ran(&self) -> bool {
        false
    }

    fn mark_ran(&mut self) {}
}

#[derive(Default)]
pub struct ThreadPacer {
    _ready: Option<Receiver<()>>,
    _stop: Option<Receiver<()>>,
}

impl ThreadPacer {
    pub fn new(ready: Option<Receiver<()>>, stop: Option<Receiver<()>>) -> ThreadPacer {
        ThreadPacer { _ready: ready, _stop: stop }
    }
}

impl Pacer for ThreadPacer {
    fn wait(&mut self, _ms: u32) {}
    fn wait_shell_ready(&mut self, _limit_ms: u32) -> bool {
        true
    }
}

pub mod plan {
    pub use super::{format_plan, format_summary, Names, Plan, PlanOptions, PlanSummary, SkipReason, Step};

    pub fn build(_entries: &[super::StartupEntry], _opts: &super::PlanOptions) -> super::Plan {
        super::Plan::default()
    }
}

pub mod model {
    pub use super::{counts_by_source, Approval, Counts, Presence, Running, ShortcutState, Source, SourceKind, StartupEntry};
}

pub mod gate {
    pub use super::{Refusal, ShellModeToken};
}

pub mod run {
    pub use super::{run_all, run_session, Launcher, Pacer, RunOnceStore, RunReport, SessionMarker};
}

pub mod system {
    pub use super::{
        is_safe_mode, list, logon_session_key, session_options, FileSessionMarker, RegistryRunOnce, ShellLauncher, ThreadPacer,
    };
}
