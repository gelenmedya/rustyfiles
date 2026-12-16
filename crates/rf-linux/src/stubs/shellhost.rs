//! Linux stubs for the Windows shell-host helpers.

pub mod appcmd {
    use std::time::{Duration, Instant};

    use super::mode::{self, Owner, ShellMode};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum AppCommand {
        VolumeMute,
        VolumeDown,
        VolumeUp,
        MediaNext,
        MediaPrevious,
        MediaStop,
        MediaPlayPause,
        Other(u16),
    }

    impl AppCommand {
        pub fn from_code(code: u16) -> AppCommand {
            match code {
                8 => AppCommand::VolumeMute,
                9 => AppCommand::VolumeDown,
                10 => AppCommand::VolumeUp,
                11 => AppCommand::MediaNext,
                12 => AppCommand::MediaPrevious,
                13 => AppCommand::MediaStop,
                14 => AppCommand::MediaPlayPause,
                n => AppCommand::Other(n),
            }
        }
    }

    pub fn command_of_lparam(lparam: isize) -> u16 {
        (((lparam as usize >> 16) & 0xFFFF) as u16) & !0xF000
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum MediaAction {
        Next,
        Previous,
        PlayPause,
        Stop,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum VolumeAction {
        Up,
        Down,
        ToggleMute,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Do {
        Nothing,
        Media(MediaAction),
        Volume(VolumeAction),
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Shell {
        Explorer,
        Foreign,
        Nobody,
    }

    pub fn shell_of(owner: Option<&Owner>, windows_dir: &str) -> Shell {
        match owner {
            None => Shell::Nobody,
            Some(o) if o.own_process => Shell::Nobody,
            Some(o) => match mode::decide(Some(o), windows_dir) {
                ShellMode::Beside => Shell::Explorer,
                ShellMode::Shell if o.program.eq_ignore_ascii_case("ShellAppRuntime.exe") => Shell::Nobody,
                ShellMode::Shell => Shell::Foreign,
            },
        }
    }

    pub fn shell_now() -> Shell {
        shell_of(mode::shell_window_owner().as_ref(), "")
    }

    pub fn decide(command: AppCommand, shell: Shell) -> Do {
        if shell != Shell::Nobody {
            return Do::Nothing;
        }
        match command {
            AppCommand::MediaNext => Do::Media(MediaAction::Next),
            AppCommand::MediaPrevious => Do::Media(MediaAction::Previous),
            AppCommand::MediaPlayPause => Do::Media(MediaAction::PlayPause),
            AppCommand::MediaStop => Do::Media(MediaAction::Stop),
            AppCommand::VolumeUp => Do::Volume(VolumeAction::Up),
            AppCommand::VolumeDown => Do::Volume(VolumeAction::Down),
            AppCommand::VolumeMute => Do::Volume(VolumeAction::ToggleMute),
            AppCommand::Other(_) => Do::Nothing,
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Level {
        pub volume: f32,
        pub muted: bool,
        pub steps: u32,
    }

    pub const WINDOWS_STEP: f32 = 0.02;

    pub fn step_of(steps: u32) -> f32 {
        if (2..=101).contains(&steps) { 1.0 / (steps - 1) as f32 } else { WINDOWS_STEP }
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct VolumePlan {
        pub volume: Option<f32>,
        pub muted: Option<bool>,
    }

    pub fn plan_volume(action: VolumeAction, level: Level, pending: Option<f32>) -> VolumePlan {
        match action {
            VolumeAction::ToggleMute => VolumePlan { volume: None, muted: Some(!level.muted) },
            VolumeAction::Up | VolumeAction::Down => {
                let base = pending.unwrap_or(level.volume);
                let delta = if action == VolumeAction::Up { step_of(level.steps) } else { -step_of(level.steps) };
                let v = (base + delta).clamp(0.0, 1.0);
                VolumePlan { volume: Some(v), muted: level.muted.then_some(false) }
            }
        }
    }

    pub const PENDING_MS: u64 = 600;

    pub trait Outputs {
        fn media(&mut self, action: MediaAction);
        fn level(&mut self) -> Option<Level>;
        fn set_volume(&mut self, fraction: f32);
        fn set_muted(&mut self, muted: bool);
    }

    #[derive(Default)]
    pub struct Executor {
        pending: Option<(Instant, f32)>,
    }

    impl Executor {
        pub fn new() -> Executor {
            Executor::default()
        }

        pub fn run(&mut self, d: Do, now: Instant, out: &mut dyn Outputs) -> bool {
            match d {
                Do::Nothing => false,
                Do::Media(a) => {
                    out.media(a);
                    true
                }
                Do::Volume(a) => {
                    let Some(level) = out.level() else { return false };
                    let pending = self
                        .pending
                        .filter(|(t, _)| now.saturating_duration_since(*t) < Duration::from_millis(PENDING_MS))
                        .map(|(_, v)| v);
                    let plan = plan_volume(a, level, pending);
                    if let Some(v) = plan.volume {
                        out.set_volume(v);
                        self.pending = Some((now, v));
                    }
                    if let Some(m) = plan.muted {
                        out.set_muted(m);
                    }
                    true
                }
            }
        }
    }

    pub fn act(code: u16, shell: Shell, ex: &mut Executor, now: Instant, out: &mut dyn Outputs) -> Do {
        let d = decide(AppCommand::from_code(code), shell);
        ex.run(d, now, out);
        d
    }

    pub struct SystemOutputs;

    impl Outputs for SystemOutputs {
        fn media(&mut self, _action: MediaAction) {}
        fn level(&mut self) -> Option<Level> {
            None
        }
        fn set_volume(&mut self, _fraction: f32) {}
        fn set_muted(&mut self, _muted: bool) {}
    }
}

pub mod input_panel {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum View {
        Emoji = 1,
        Clipboard = 3,
    }

    impl View {
        pub const fn shortcut(self) -> &'static str {
            match self {
                Self::Emoji => "win+.",
                Self::Clipboard => "win+v",
            }
        }
    }

    pub fn show(_view: View) -> windows::core::Result<()> {
        Err(windows::core::Error)
    }

    pub fn next_keyboard_layout() -> bool {
        false
    }
}

pub mod minimized {
    use super::appcmd::Shell;
    use super::workarea::ShellState;

    pub const ARW_HIDE: u32 = 0x0008;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Metrics {
        pub width: i32,
        pub horz_gap: i32,
        pub vert_gap: i32,
        pub arrange: u32,
    }

    impl Metrics {
        pub fn hidden(&self) -> bool {
            self.arrange & ARW_HIDE != 0
        }

        pub fn with_hide(&self) -> Metrics {
            Metrics { arrange: self.arrange | ARW_HIDE, ..*self }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Write {
        Hide,
        Restore,
    }

    pub trait MetricsApi {
        fn get(&mut self) -> Option<Metrics>;
        fn set(&mut self, m: Metrics, why: Write) -> bool;
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Done {
        Nothing,
        Hidden,
        Restored,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Held {
        ShellPresent(Shell),
        AlreadyHidden,
        Unreadable,
        Refused,
    }

    #[derive(Default)]
    pub struct MinimizedKeeper {
        before: Option<Metrics>,
        applied: Option<Metrics>,
        last_held: Option<Held>,
    }

    pub fn permitted(shell: Shell, why: Write) -> bool {
        match why {
            Write::Hide => shell == Shell::Nobody,
            Write::Restore => matches!(shell, Shell::Nobody | Shell::Foreign),
        }
    }

    impl MinimizedKeeper {
        pub fn new() -> MinimizedKeeper {
            MinimizedKeeper::default()
        }

        pub fn held(&self) -> Option<Held> {
            self.last_held
        }

        pub fn active(&self) -> bool {
            self.applied.is_some()
        }

        pub fn apply(&mut self, state: &dyn ShellState, api: &mut dyn MetricsApi, hide: bool) -> Done {
            let shell = state.shell();
            if shell != Shell::Nobody {
                self.last_held = Some(Held::ShellPresent(shell));
                let ours = self.applied.take();
                let before = self.before.take();
                if shell == Shell::Foreign
                    && let (Some(ours), Some(before)) = (ours, before)
                    && api.get() == Some(ours)
                    && api.set(before, Write::Restore)
                {
                    self.last_held = None;
                    return Done::Restored;
                }
                return Done::Nothing;
            }
            if hide {
                let Some(cur) = api.get() else {
                    self.last_held = Some(Held::Unreadable);
                    return Done::Nothing;
                };
                if self.applied == Some(cur) {
                    return Done::Nothing;
                }
                if cur.hidden() {
                    self.last_held = Some(Held::AlreadyHidden);
                    return Done::Nothing;
                }
                if self.before.is_none() {
                    self.before = Some(cur);
                }
                let want = cur.with_hide();
                if api.set(want, Write::Hide) {
                    self.applied = Some(want);
                    self.last_held = None;
                    Done::Hidden
                } else {
                    self.last_held = Some(Held::Refused);
                    Done::Nothing
                }
            } else {
                let (Some(ours), Some(before)) = (self.applied.take(), self.before.take()) else { return Done::Nothing };
                if api.get() != Some(ours) {
                    return Done::Nothing;
                }
                if api.set(before, Write::Restore) {
                    self.last_held = None;
                    Done::Restored
                } else {
                    self.last_held = Some(Held::Refused);
                    Done::Nothing
                }
            }
        }
    }

    pub const ENV_KEEP: &str = "RUSTYFILES_KEEP_MINIMIZED";

    pub fn left_alone(value: Option<&str>) -> bool {
        value.is_some_and(|v| v.trim() == "1")
    }

    pub const WRITE_FLAGS: u32 = 0;

    pub struct SystemMetrics;

    impl MetricsApi for SystemMetrics {
        fn get(&mut self) -> Option<Metrics> {
            None
        }

        fn set(&mut self, _m: Metrics, _why: Write) -> bool {
            false
        }
    }

    pub fn is_shown_bar(iconic: bool, visible: bool, left: i32, top: i32) -> bool {
        iconic && visible && left > -30000 && top > -30000
    }

    pub fn park_shown_bars() -> usize {
        0
    }
}

pub mod mode {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ShellMode {
        Beside,
        Shell,
    }

    impl ShellMode {
        pub fn name(self) -> &'static str {
            match self {
                ShellMode::Beside => "beside",
                ShellMode::Shell => "shell",
            }
        }

        pub fn parse(s: &str) -> Option<ShellMode> {
            match s.trim().to_ascii_lowercase().as_str() {
                "beside" => Some(ShellMode::Beside),
                "shell" => Some(ShellMode::Shell),
                _ => None,
            }
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Owner {
        pub class: String,
        pub program: String,
        pub path: Option<String>,
        pub pid: u32,
        pub own_process: bool,
    }

    pub fn decide(shell_window_owner: Option<&Owner>, windows_dir: &str) -> ShellMode {
        let Some(o) = shell_window_owner else { return ShellMode::Shell };
        if o.own_process {
            return ShellMode::Shell;
        }
        let explorer = format!("{}\\explorer.exe", windows_dir.trim_end_matches(['\\', '/'])).to_ascii_lowercase();
        let is_explorer = match &o.path {
            Some(p) => p.trim_start_matches(r"\\?\").to_ascii_lowercase() == explorer,
            None => o.program.eq_ignore_ascii_case("explorer.exe"),
        };
        if is_explorer { ShellMode::Beside } else { ShellMode::Shell }
    }

    pub fn shell_window_owner() -> Option<Owner> {
        None
    }

    pub fn tray_window_owner() -> Option<Owner> {
        None
    }

    pub fn owner_of(_hwnd: isize) -> Owner {
        Owner { class: String::new(), program: String::new(), path: None, pid: 0, own_process: false }
    }

    pub fn hide_app_runtime_desktop() -> bool {
        false
    }

    pub fn detect() -> ShellMode {
        ShellMode::Beside
    }
}

pub mod probe {
    use std::path::Path;

    use rf_core::desktop::registry::{Hive, RegRead};
    use serde_json::{json, Value};

    use super::mode::{Owner, ShellMode};
    use crate::desktop::monitors::MonitorInfo;

    pub const GUARD_EXE: &str = "rustyfiles-shellguard.exe";

    const WINLOGON: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon";
    const CURRENT_VERSION: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    const LOGON_POLICY: &str = r"SOFTWARE\Microsoft\PolicyManager\current\device\WindowsLogon";

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Report {
        pub mode: ShellMode,
        pub requested_mode: Option<String>,
        pub session: u32,
        pub build: Option<String>,
        pub shell_window: Option<Owner>,
        pub tray_window: Option<Owner>,
        pub shell_value_user: Option<String>,
        pub shell_value_machine: Option<String>,
        pub override_shell_policy: Option<u32>,
        pub monitors: Vec<MonitorInfo>,
        pub guard_next_to_exe: bool,
        pub settings_on: Vec<String>,
    }

    #[derive(Clone, Debug, Default)]
    pub struct Inputs {
        pub requested_mode: Option<String>,
        pub settings_on: Vec<String>,
    }

    fn nonempty(s: Option<String>) -> Option<String> {
        s.filter(|v| !v.trim().is_empty())
    }

    fn file_name_of(value: &str) -> String {
        let v = value.trim().trim_start_matches('"');
        let program = if let Some((quoted, _)) = value.trim().strip_prefix('"').and_then(|r| r.split_once('"')) { quoted } else { v.split_whitespace().next().unwrap_or(v) };
        program.rsplit(['\\', '/']).next().unwrap_or(program).to_string()
    }

    impl Report {
        #[allow(clippy::too_many_arguments)]
        pub fn build(
            reg: &dyn RegRead,
            mode: ShellMode,
            session: u32,
            shell_window: Option<Owner>,
            tray_window: Option<Owner>,
            monitors: Vec<MonitorInfo>,
            exe_dir: Option<&Path>,
            guard_exists: &dyn Fn(&Path) -> bool,
            inputs: Inputs,
        ) -> Report {
            let build = reg.string(Hive::LocalMachine, CURRENT_VERSION, "CurrentBuild").map(|b| match reg.dword(Hive::LocalMachine, CURRENT_VERSION, "UBR") {
                Some(u) => format!("{b}.{u}"),
                None => b,
            });
            Report {
                mode,
                requested_mode: inputs.requested_mode,
                session,
                build,
                shell_window,
                tray_window,
                shell_value_user: nonempty(reg.string(Hive::CurrentUser, WINLOGON, "Shell")),
                shell_value_machine: nonempty(reg.string(Hive::LocalMachine, WINLOGON, "Shell")),
                override_shell_policy: reg.dword(Hive::LocalMachine, LOGON_POLICY, "OverrideShellProgram"),
                monitors,
                guard_next_to_exe: exe_dir.is_some_and(|d| guard_exists(&d.join(GUARD_EXE))),
                settings_on: inputs.settings_on,
            }
        }

        pub fn to_json(&self) -> Value {
            let owner = |o: &Option<Owner>| match o {
                None => Value::Null,
                Some(o) => json!({ "class": o.class, "program": o.program, "own_process": o.own_process }),
            };
            let rect = |l: i32, t: i32, r: i32, b: i32| json!({ "left": l, "top": t, "right": r, "bottom": b, "width": r - l, "height": b - t });
            json!({
                "mode": self.mode.name(),
                "requested_mode": self.requested_mode,
                "session": self.session,
                "build": self.build,
                "shell_window": owner(&self.shell_window),
                "tray_window": owner(&self.tray_window),
                "winlogon_shell": { "user": self.shell_value_user.as_deref().map(file_name_of), "machine": self.shell_value_machine.as_deref().map(file_name_of), "policy_override": self.override_shell_policy },
                "monitors": self.monitors.iter().enumerate().map(|(i, m)| json!({
                    "index": i + 1,
                    "primary": m.primary,
                    "rect": rect(m.rect.left, m.rect.top, m.rect.right, m.rect.bottom),
                    "work_area": rect(m.work.left, m.work.top, m.work.right, m.work.bottom),
                    "dpi": m.dpi,
                    "scale_percent": m.scale_percent,
                })).collect::<Vec<_>>(),
                "guard": { "program": GUARD_EXE, "next_to_exe": self.guard_next_to_exe },
                "settings_on": self.settings_on,
            })
        }

        pub fn to_pretty_string(&self) -> String {
            serde_json::to_string_pretty(&self.to_json()).unwrap_or_default()
        }
    }

    pub fn gather(inputs: Inputs) -> Report {
        Report {
            mode: super::mode::detect(),
            requested_mode: inputs.requested_mode,
            session: 1,
            build: None,
            shell_window: None,
            tray_window: None,
            shell_value_user: None,
            shell_value_machine: None,
            override_shell_policy: None,
            monitors: Vec::new(),
            guard_next_to_exe: false,
            settings_on: inputs.settings_on,
        }
    }
}

pub mod ready {
    use std::ffi::OsStr;

    pub const VAR: &str = "RUSTYFILES_SHELL_READY_EVENT";

    pub fn signal_if_asked() -> Result<bool, String> {
        match std::env::var_os(VAR) {
            Some(name) if !name.is_empty() => signal(&name).map(|_| true),
            _ => Ok(false),
        }
    }

    pub fn signal(_name: &OsStr) -> Result<(), String> {
        Ok(())
    }
}

pub mod shellhook {
    use std::sync::Mutex;

    pub const HSHELL_APPCOMMAND: usize = 12;
    pub const HSHELL_GETMINRECT: usize = 5;

    pub fn pack_small_rect(r: [i32; 4]) -> [i16; 4] {
        r.map(|v| v.clamp(i16::MIN as i32, i16::MAX as i32) as i16)
    }

    static MIN_TARGETS: Mutex<Vec<(u32, Vec<(isize, [i32; 4])>)>> = Mutex::new(Vec::new());

    pub fn set_min_targets(island: u32, targets: Vec<(isize, [i32; 4])>) {
        let mut all = MIN_TARGETS.lock().unwrap_or_else(|p| p.into_inner());
        all.retain(|(i, _)| *i != island);
        if !targets.is_empty() {
            all.push((island, targets));
        }
    }

    pub fn min_target(all: &[(u32, Vec<(isize, [i32; 4])>)], hwnd: isize, on_windows_monitor: &dyn Fn(&[i32; 4]) -> bool) -> Option<[i32; 4]> {
        let mut found = all.iter().filter_map(|(_, list)| list.iter().find(|(h, _)| *h == hwnd).map(|(_, r)| *r));
        let first = found.next()?;
        if on_windows_monitor(&first) {
            return Some(first);
        }
        Some(found.find(|r| on_windows_monitor(r)).unwrap_or(first))
    }

    pub struct ShellHook {
        hwnd: isize,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl ShellHook {
        pub fn start() -> anyhow::Result<ShellHook> {
            Ok(ShellHook { hwnd: 0, thread: None })
        }
    }

    impl Drop for ShellHook {
        fn drop(&mut self) {
            let _ = (self.hwnd, self.thread.take());
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum TaskmanAction {
        Keep,
        ReRegisterExisting,
        CreateAndRegister,
    }

    pub fn taskman_action(shell_missing: bool, taskman_missing: bool, existing_window_valid: bool) -> TaskmanAction {
        if !shell_missing || !taskman_missing {
            return TaskmanAction::Keep;
        }
        if existing_window_valid { TaskmanAction::ReRegisterExisting } else { TaskmanAction::CreateAndRegister }
    }

    pub fn should_reclaim_taskman(hook_active: bool, shell_missing: bool, taskman_missing: bool) -> bool {
        hook_active && shell_missing && taskman_missing
    }

    pub fn ensure_taskman_if_missing() {}
}

pub mod watch {
    use super::mode::{self, ShellMode};

    pub const MIN_LOOK_MS: u64 = 2_000;

    pub trait ShellLook {
        fn shell_window(&self) -> Option<isize>;
        fn mode(&self) -> ShellMode;
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Cause {
        Tick,
        Announced,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Seen {
        Nothing,
        Changed { mode: ShellMode, mode_changed: bool },
    }

    #[derive(Debug)]
    pub struct ModeWatch {
        mode: ShellMode,
        window: Option<isize>,
        last_look_ms: Option<u64>,
        owed: bool,
    }

    impl ModeWatch {
        pub fn new(look: &dyn ShellLook) -> ModeWatch {
            ModeWatch { mode: look.mode(), window: look.shell_window(), last_look_ms: None, owed: false }
        }

        pub fn mode(&self) -> ShellMode {
            self.mode
        }

        pub fn check(&mut self, look: &dyn ShellLook, now_ms: u64, cause: Cause) -> Seen {
            let window = look.shell_window();
            if cause == Cause::Tick && window == self.window && !self.owed {
                return Seen::Nothing;
            }
            let throttled = self.last_look_ms.is_some_and(|t| now_ms.saturating_sub(t) < MIN_LOOK_MS);
            if throttled {
                self.owed |= cause == Cause::Announced;
                return Seen::Nothing;
            }
            let announced = cause == Cause::Announced || self.owed;
            self.owed = false;
            let mode = look.mode();
            self.last_look_ms = Some(now_ms);
            let changed_window = window != self.window;
            self.window = window;
            let mode_changed = mode != self.mode;
            self.mode = mode;
            if changed_window || mode_changed || announced {
                Seen::Changed { mode, mode_changed }
            } else {
                Seen::Nothing
            }
        }
    }

    pub struct SystemLook;

    impl ShellLook for SystemLook {
        fn shell_window(&self) -> Option<isize> {
            None
        }

        fn mode(&self) -> ShellMode {
            mode::detect()
        }
    }
}

pub mod workarea {
    use super::appcmd::{shell_now, Shell};
    use crate::dock::layout::{DockEdge, Rect};

    pub trait ShellState {
        fn shell(&self) -> Shell;
    }

    pub struct SystemShell;

    impl ShellState for SystemShell {
        fn shell(&self) -> Shell {
            shell_now()
        }
    }

    pub trait WorkAreaSetter {
        fn set(&mut self, rc: Rect) -> bool;
    }

    #[derive(Clone, Copy, Debug)]
    pub enum Done {
        Nothing,
        Set(Rect),
        Restored(Rect),
    }

    impl PartialEq for Done {
        fn eq(&self, other: &Self) -> bool {
            match (self, other) {
                (Done::Nothing, Done::Nothing) => true,
                (Done::Set(a), Done::Set(b)) | (Done::Restored(a), Done::Restored(b)) => rect_eq(a, b),
                _ => false,
            }
        }
    }

    impl Eq for Done {}

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Held {
        ShellPresent(Shell),
        Refused,
        AsWanted,
    }

    #[derive(Default)]
    pub struct WorkAreaKeeper {
        before: Option<Rect>,
        applied: Option<Rect>,
        last_held: Option<Held>,
    }

    fn rect_eq(a: &Rect, b: &Rect) -> bool {
        a.left == b.left && a.top == b.top && a.right == b.right && a.bottom == b.bottom
    }

    pub fn target(monitor: Rect, thickness: i32) -> Rect {
        target_on(monitor, thickness, DockEdge::Bottom)
    }

    pub fn target_on(monitor: Rect, thickness: i32, edge: DockEdge) -> Rect {
        let t = thickness.max(1);
        match edge {
            DockEdge::Bottom => Rect { left: monitor.left, top: monitor.top, right: monitor.right, bottom: (monitor.bottom - t).max(monitor.top + 1) },
            DockEdge::Right => Rect { left: monitor.left, top: monitor.top, right: (monitor.right - t).max(monitor.left + 1), bottom: monitor.bottom },
        }
    }

    impl WorkAreaKeeper {
        pub fn new() -> WorkAreaKeeper {
            WorkAreaKeeper::default()
        }

        pub fn held(&self) -> Option<Held> {
            self.last_held
        }

        pub fn active(&self) -> bool {
            self.applied.is_some()
        }

        pub fn apply(&mut self, state: &dyn ShellState, setter: &mut dyn WorkAreaSetter, thickness: Option<i32>, monitor: Rect, work: Rect) -> Done {
            self.apply_on(state, setter, thickness, monitor, work, DockEdge::Bottom)
        }

        pub fn apply_on(&mut self, state: &dyn ShellState, setter: &mut dyn WorkAreaSetter, thickness: Option<i32>, monitor: Rect, work: Rect, edge: DockEdge) -> Done {
            let shell = state.shell();
            if shell != Shell::Nobody {
                self.before = None;
                self.applied = None;
                self.last_held = Some(Held::ShellPresent(shell));
                return Done::Nothing;
            }
            match thickness {
                Some(t) => {
                    let want = target_on(monitor, t, edge);
                    if rect_eq(&work, &want) {
                        if self.applied.is_none() {
                            self.applied = Some(want);
                            if self.before.is_none() {
                                self.before = Some(monitor);
                            }
                        }
                        self.last_held = Some(Held::AsWanted);
                        return Done::Nothing;
                    }
                    if self.before.is_none() {
                        self.before = Some(work);
                    }
                    if setter.set(want) {
                        self.applied = Some(want);
                        self.last_held = None;
                        Done::Set(want)
                    } else {
                        self.last_held = Some(Held::Refused);
                        Done::Nothing
                    }
                }
                None => {
                    let Some(back) = self.before.take() else { return Done::Nothing };
                    self.applied = None;
                    if setter.set(back) {
                        self.last_held = None;
                        Done::Restored(back)
                    } else {
                        self.last_held = Some(Held::Refused);
                        Done::Nothing
                    }
                }
            }
        }
    }

    pub fn permitted(shell: Shell) -> bool {
        shell == Shell::Nobody
    }

    pub struct SystemSetter;

    impl WorkAreaSetter for SystemSetter {
        fn set(&mut self, _rc: Rect) -> bool {
            false
        }
    }
}

pub use mode::ShellMode;
