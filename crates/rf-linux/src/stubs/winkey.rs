//! The shell host's opt-in keyboard layer (stubbed on Linux): the API mirrors
//! `rf-win::winkey`, with the hook and service doing nothing.

pub mod fakes {
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

    use parking_lot::Mutex;

    use super::mask::MaskSender;
    use super::service::{Canary, KeyProbe};
    use crate::switcher::hook::{KeyFeed, OnRaw};

    /// Counts the masks it was asked to send.
    #[derive(Default)]
    pub struct FakeMask {
        sent: AtomicU32,
        pub refuse: AtomicBool,
    }

    impl FakeMask {
        pub fn sent(&self) -> u32 {
            self.sent.load(Ordering::Relaxed)
        }
    }

    impl MaskSender for FakeMask {
        fn send(&self) -> bool {
            self.sent.fetch_add(1, Ordering::Relaxed);
            !self.refuse.load(Ordering::Relaxed)
        }
    }

    /// A keyboard whose pressed keys the test sets.
    #[derive(Default)]
    pub struct FakeProbe {
        down: Mutex<HashSet<u32>>,
        out_of_reach: AtomicBool,
    }

    impl FakeProbe {
        pub fn set_out_of_reach(&self, v: bool) {
            self.out_of_reach.store(v, Ordering::Relaxed);
        }

        pub fn set(&self, vk: u32, down: bool) {
            let mut d = self.down.lock();
            if down {
                d.insert(vk);
            } else {
                d.remove(&vk);
            }
        }
    }

    impl KeyProbe for FakeProbe {
        fn down(&self, vk: u32) -> bool {
            self.down.lock().contains(&vk)
        }

        fn front_out_of_reach(&self) -> bool {
            self.out_of_reach.load(Ordering::Relaxed)
        }
    }

    /// A feed that cannot be started (the system refused the hook).
    #[derive(Default)]
    pub struct RefusingFeed {
        pub attempts: u32,
    }

    impl KeyFeed for RefusingFeed {
        fn start_raw(&mut self, _on_raw: OnRaw) -> anyhow::Result<()> {
            self.attempts += 1;
            anyhow::bail!("the system refused the hook")
        }

        fn stop(&mut self) {}

        fn running(&self) -> bool {
            false
        }
    }

    /// A canary hook whose events the test strikes, and which counts its own starts and stops.
    #[derive(Default)]
    pub struct FakeCanary {
        events: AtomicU64,
        starts: AtomicU32,
        stops: AtomicU32,
    }

    impl FakeCanary {
        pub fn advance(&self) {
            self.events.fetch_add(1, Ordering::Relaxed);
        }

        pub fn started(&self) -> u32 {
            self.starts.load(Ordering::Relaxed)
        }

        pub fn stopped(&self) -> u32 {
            self.stops.load(Ordering::Relaxed)
        }
    }

    impl Canary for FakeCanary {
        fn start(&mut self) -> anyhow::Result<()> {
            self.starts.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }

        fn stop(&mut self) {
            self.stops.fetch_add(1, Ordering::Relaxed);
        }

        fn events(&self) -> u64 {
            self.events.load(Ordering::Relaxed)
        }
    }
}

pub mod layer {
    use std::sync::Arc;

    use super::mask::MaskSender;
    use super::service::KeyProbe;
    use super::shared::Shared;
    use crate::switcher::hook::RawKey;

    /// A key event from the hook; on Linux the layer passes everything.
    pub struct KeyLayer;

    impl KeyLayer {
        pub fn new(_shared: Arc<Shared>, _mask: Arc<dyn MaskSender>, _win_left: bool, _win_right: bool) -> KeyLayer {
            KeyLayer
        }

        pub fn with_alt_held(self, _alt_left: bool, _alt_right: bool) -> KeyLayer {
            self
        }

        pub fn with_probe(self, _probe: Arc<dyn KeyProbe>) -> KeyLayer {
            self
        }

        pub fn on_event(&mut self, _k: &RawKey) -> bool {
            false
        }
    }
}

pub mod machine {
    use crate::shellhost::input_panel::View;

    pub const VK_LWIN: u32 = 0x5B;
    pub const VK_RWIN: u32 = 0x5C;

    /// The Windows-key chords understood by the layer.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Combo {
        Explorer,
        Desktop,
        Run,
        Snip,
        InputPanel(View),
        App(u8),
        NextLayout,
        Settings,
        SystemMenu,
        Search,
        /// Win+A: Windows' Quick Settings, which the dock's control centre stands in for.
        ControlCentre,
        /// Win+N: Windows' notification panel, which the dock's notifications stand in for.
        Notifications,
        TaskView,
    }

    pub const VK_E: u32 = 0x45;
    pub const VK_D: u32 = 0x44;
    pub const VK_R: u32 = 0x52;
    pub const VK_I: u32 = 0x49;
    pub const VK_X: u32 = 0x58;
    pub const VK_S: u32 = 0x53;
    pub const VK_V: u32 = 0x56;
    pub const VK_OEM_PERIOD: u32 = 0xBE;
    pub const VK_SPACE: u32 = 0x20;
    pub const VK_Q: u32 = 0x51;
    pub const VK_TAB: u32 = 0x09;
    pub const VK_SHIFT: u32 = 0x10;
    pub const VK_LSHIFT: u32 = 0xA0;
    pub const VK_RSHIFT: u32 = 0xA1;

    /// Whether `vk` is one of the Shift keys.
    pub const fn is_shift(vk: u32) -> bool {
        vk == VK_SHIFT || vk == VK_LSHIFT || vk == VK_RSHIFT
    }

    /// Whether `vk` is one of the two Windows keys.
    pub const fn is_win(vk: u32) -> bool {
        vk == VK_LWIN || vk == VK_RWIN
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum WinOutcome {
        Nothing,
        Tap,
        Combo(Combo),
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct WinMachine {
        left: bool,
        right: bool,
    }

    impl WinMachine {
        pub const fn new() -> WinMachine {
            WinMachine { left: false, right: false }
        }

        pub const fn seeded(left_down: bool, right_down: bool) -> WinMachine {
            WinMachine { left: left_down, right: right_down }
        }

        pub fn observe_unseen(&mut self, _vk: u32, _down: bool, _injected: bool) {}

        pub fn forget_held(&mut self) {
            *self = WinMachine::new();
        }

        pub const fn any_down(&self) -> bool {
            self.left || self.right
        }

        pub fn feed(&mut self, _vk: u32, _down: bool, _injected: bool, _modifier_held: bool) -> WinOutcome {
            WinOutcome::Nothing
        }

        pub fn feed_ex(&mut self, _vk: u32, _down: bool, _injected: bool, _modifier_held: bool, _shift_only: bool, _input_panels: bool) -> WinOutcome {
            WinOutcome::Nothing
        }
    }
}

pub mod mask {
    /// The key that is sent: nothing on a keyboard, nothing a program reacts to.
    pub const MASK_VK: u16 = 0xE8;

    /// `dwExtraInfo` of the mask key's events: "RFKY".
    pub const MASK_TAG: usize = 0x5246_4B59;

    /// Something that can send the mask key.
    pub trait MaskSender: Send + Sync {
        fn send(&self) -> bool;
    }

    /// The real thing: `SendInput` of the mask key (no-op on Linux).
    pub struct SendInputMask;

    impl MaskSender for SendInputMask {
        fn send(&self) -> bool {
            false
        }
    }
}

pub mod queue {
    use crate::shellhost::input_panel::View;
    use crate::switcher::chord::{Dir, Effect, Scope};
    use super::machine::Combo;

    /// What the callback posts. Plain `Copy` data that fits in one `u32`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Posted {
        StartTap,
        Chord { effect: Effect, seq: u16 },
        Lost,
        WinCombo(Combo),
    }

    const CODE_START: u32 = 1;
    const CODE_LOST: u32 = 2;
    const CODE_COMBO_EXPLORER: u32 = 3;
    const CODE_COMBO_DESKTOP: u32 = 4;
    const CODE_COMBO_SNIP: u32 = 5;
    const CODE_COMBO_APP: u32 = 6;
    const CODE_COMBO_EMOJI: u32 = 15;
    const CODE_COMBO_CLIPBOARD: u32 = 16;
    const CODE_COMBO_RUN: u32 = 17;
    const CODE_COMBO_LAYOUT: u32 = 18;
    const CODE_COMBO_SETTINGS: u32 = 19;
    const CODE_COMBO_SYSTEM_MENU: u32 = 20;
    const CODE_CHORD: u32 = 0x20;
    const CODE_COMBO_SEARCH: u32 = 21;
    const CODE_COMBO_APP_TEN: u32 = 22;
    const CODE_COMBO_TASK_VIEW: u32 = 23;
    const CODE_COMBO_CONTROL_CENTRE: u32 = 24;
    const CODE_COMBO_NOTIFICATIONS: u32 = 25;

    fn effect_code(e: Effect) -> u32 {
        match e {
            Effect::Open { scope, backwards } => u32::from(scope == Scope::ThisApp) | (u32::from(backwards) << 1),
            Effect::Step { backwards } => 4 + u32::from(backwards),
            Effect::Move(Dir::Left) => 6,
            Effect::Move(Dir::Right) => 7,
            Effect::Move(Dir::Up) => 8,
            Effect::Move(Dir::Down) => 9,
            Effect::Choose => 10,
            Effect::Cancel => 11,
            Effect::Close => 12,
        }
    }

    fn effect_of(code: u32) -> Option<Effect> {
        Some(match code {
            0..=3 => Effect::Open { scope: if code & 1 == 0 { Scope::AllWindows } else { Scope::ThisApp }, backwards: code & 2 != 0 },
            4 => Effect::Step { backwards: false },
            5 => Effect::Step { backwards: true },
            6 => Effect::Move(Dir::Left),
            7 => Effect::Move(Dir::Right),
            8 => Effect::Move(Dir::Up),
            9 => Effect::Move(Dir::Down),
            10 => Effect::Choose,
            11 => Effect::Cancel,
            12 => Effect::Close,
            _ => return None,
        })
    }

    impl Posted {
        pub fn encode(self) -> u32 {
            match self {
                Posted::StartTap => CODE_START,
                Posted::Lost => CODE_LOST,
                Posted::WinCombo(Combo::Explorer) => CODE_COMBO_EXPLORER,
                Posted::WinCombo(Combo::Desktop) => CODE_COMBO_DESKTOP,
                Posted::WinCombo(Combo::Run) => CODE_COMBO_RUN,
                Posted::WinCombo(Combo::Snip) => CODE_COMBO_SNIP,
                Posted::WinCombo(Combo::InputPanel(View::Emoji)) => CODE_COMBO_EMOJI,
                Posted::WinCombo(Combo::InputPanel(View::Clipboard)) => CODE_COMBO_CLIPBOARD,
                Posted::WinCombo(Combo::App(n)) if n >= 9 => CODE_COMBO_APP_TEN,
                Posted::WinCombo(Combo::App(n)) => CODE_COMBO_APP + u32::from(n),
                Posted::WinCombo(Combo::NextLayout) => CODE_COMBO_LAYOUT,
                Posted::WinCombo(Combo::Settings) => CODE_COMBO_SETTINGS,
                Posted::WinCombo(Combo::SystemMenu) => CODE_COMBO_SYSTEM_MENU,
                Posted::WinCombo(Combo::Search) => CODE_COMBO_SEARCH,
                Posted::WinCombo(Combo::TaskView) => CODE_COMBO_TASK_VIEW,
                Posted::WinCombo(Combo::ControlCentre) => CODE_COMBO_CONTROL_CENTRE,
                Posted::WinCombo(Combo::Notifications) => CODE_COMBO_NOTIFICATIONS,
                Posted::Chord { effect, seq } => (u32::from(seq) << 16) | (CODE_CHORD + effect_code(effect)),
            }
        }

        pub fn decode(v: u32) -> Option<Posted> {
            match v & 0xFFFF {
                CODE_START => Some(Posted::StartTap),
                CODE_LOST => Some(Posted::Lost),
                CODE_COMBO_EXPLORER => Some(Posted::WinCombo(Combo::Explorer)),
                CODE_COMBO_DESKTOP => Some(Posted::WinCombo(Combo::Desktop)),
                CODE_COMBO_RUN => Some(Posted::WinCombo(Combo::Run)),
                CODE_COMBO_LAYOUT => Some(Posted::WinCombo(Combo::NextLayout)),
                CODE_COMBO_SETTINGS => Some(Posted::WinCombo(Combo::Settings)),
                CODE_COMBO_SYSTEM_MENU => Some(Posted::WinCombo(Combo::SystemMenu)),
                CODE_COMBO_SNIP => Some(Posted::WinCombo(Combo::Snip)),
                CODE_COMBO_EMOJI => Some(Posted::WinCombo(Combo::InputPanel(View::Emoji))),
                CODE_COMBO_CLIPBOARD => Some(Posted::WinCombo(Combo::InputPanel(View::Clipboard))),
                CODE_COMBO_SEARCH => Some(Posted::WinCombo(Combo::Search)),
                CODE_COMBO_APP_TEN => Some(Posted::WinCombo(Combo::App(9))),
                CODE_COMBO_TASK_VIEW => Some(Posted::WinCombo(Combo::TaskView)),
                CODE_COMBO_CONTROL_CENTRE => Some(Posted::WinCombo(Combo::ControlCentre)),
                CODE_COMBO_NOTIFICATIONS => Some(Posted::WinCombo(Combo::Notifications)),
                c @ CODE_COMBO_APP..=14 => Some(Posted::WinCombo(Combo::App((c - CODE_COMBO_APP) as u8))),
                c if c >= CODE_CHORD => effect_of(c - CODE_CHORD).map(|effect| Posted::Chord { effect, seq: (v >> 16) as u16 }),
                _ => None,
            }
        }
    }

    /// The ring's size.
    pub const CAPACITY: usize = 64;

    pub struct Queue {
        slots: std::sync::Mutex<std::collections::VecDeque<Posted>>,
        lost: std::sync::atomic::AtomicBool,
    }

    impl Queue {
        pub fn new() -> Queue {
            Queue { slots: std::sync::Mutex::new(std::collections::VecDeque::new()), lost: std::sync::atomic::AtomicBool::new(false) }
        }

        pub fn push(&self, p: Posted) {
            if let Ok(mut q) = self.slots.lock() {
                if q.len() >= CAPACITY {
                    self.lost.store(true, std::sync::atomic::Ordering::Release);
                    return;
                }
                q.push_back(p);
            }
        }

        pub fn pop(&self) -> Option<Posted> {
            self.slots.lock().ok()?.pop_front()
        }

        pub fn take_lost(&self) -> bool {
            self.lost.swap(false, std::sync::atomic::Ordering::AcqRel)
        }
    }

    impl Default for Queue {
        fn default() -> Self {
            Queue::new()
        }
    }
}

pub mod service {
    use std::sync::Arc;

    use super::queue::Posted;
    use super::shared::{Clock, Shared, Tracked};
    use crate::switcher::hook::{KeyFeed, LowLevelHook};

    /// The heartbeat is considered late after this long since the previous one.
    pub const STALL_MS: u64 = 3_000;
    /// Two installations of the hook are at least this far apart.
    pub const MIN_GAP_MS: u64 = 2_000;
    /// After this many installations within [`WINDOW_MS`] the layer gives up.
    pub const MAX_REINSTALLS: usize = 5;
    pub const WINDOW_MS: u64 = 60_000;
    /// After giving up, the layer waits this long and then tries the hook again.
    pub const GIVE_UP_COOLDOWN_MS: u64 = 300_000;

    /// What the interface does with a post.
    pub type Deliver = Arc<dyn Fn(Posted) + Send + Sync>;

    /// The keyboard's own state, asked of the system.
    pub trait KeyProbe: Send + Sync {
        fn down(&self, vk: u32) -> bool;

        fn front_out_of_reach(&self) -> bool {
            false
        }
    }

    /// `GetAsyncKeyState` (stubbed on Linux).
    pub struct SystemProbe;

    impl KeyProbe for SystemProbe {
        fn down(&self, _vk: u32) -> bool {
            false
        }
    }

    /// Counts consecutive beats at which the layer's belief and the keyboard disagree.
    #[derive(Clone, Copy, Debug, Default)]
    pub struct Watchdog {
        strikes: u8,
    }

    impl Watchdog {
        pub fn step(&mut self, believed: Tracked, actual: Tracked) -> bool {
            if believed == actual {
                self.strikes = 0;
                return false;
            }
            self.strikes = self.strikes.saturating_add(1);
            self.strikes >= 2
        }

        pub fn clear(&mut self) {
            self.strikes = 0;
        }
    }

    /// Why the hook was installed again.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Why {
        ThreadEnded,
        Stall,
        Disagreement,
        Unanswered,
        Pause,
    }

    /// The canary hook.
    pub trait Canary: Send {
        fn start(&mut self) -> anyhow::Result<()>;

        fn stop(&mut self);

        fn events(&self) -> u64;
    }

    /// What a heartbeat found.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Beat {
        Idle,
        Fine,
        Reinstalled(Why),
        Deferred(Why),
        GaveUp,
    }

    pub struct KeyService<F: KeyFeed> {
        feed: Option<F>,
        clock: Arc<Clock>,
        log_only: bool,
        running: Option<Arc<Shared>>,
        combos: bool,
        win_e: bool,
        digits: bool,
        search: bool,
        panels: (bool, bool),
    }

    impl KeyService<LowLevelHook> {
        /// The real service (no-op on Linux).
        pub fn system(_deliver: Deliver, log_only: bool) -> KeyService<LowLevelHook> {
            KeyService {
                feed: None,
                clock: Arc::new(Clock::real()),
                log_only,
                running: None,
                combos: false,
                win_e: false,
                digits: false,
                search: false,
                panels: (false, false),
            }
        }
    }

    impl<F: KeyFeed> KeyService<F> {
        pub fn new(
            feed: F,
            _mask: Arc<dyn super::mask::MaskSender>,
            _probe: Box<dyn KeyProbe>,
            _canary: Box<dyn Canary>,
            _deliver: Deliver,
            clock: Arc<Clock>,
            log_only: bool,
        ) -> KeyService<F> {
            KeyService { feed: Some(feed), clock, log_only, running: None, combos: false, win_e: false, digits: false, search: false, panels: (false, false) }
        }

        /// Whether any setting is on (the hook is wanted, installed or not).
        pub fn wanted(&self) -> bool {
            self.running.is_some()
        }

        /// Whether the hook is running now.
        pub fn installed(&self) -> bool {
            self.running.is_some()
        }

        /// The state shared with the hook.
        pub fn shared(&self) -> Option<Arc<Shared>> {
            self.running.clone()
        }

        /// The feed (tests push key events through it).
        pub fn feed_mut(&mut self) -> &mut F {
            self.feed.as_mut().expect("this key service has no feed")
        }

        pub fn log_only(&self) -> bool {
            self.log_only
        }

        pub fn set_wanted(&mut self, win_key: bool, own_switcher: bool) -> anyhow::Result<()> {
            if !win_key && !own_switcher && !self.win_e {
                self.stop_because("both settings are off");
                return Ok(());
            }
            if self.running.is_none() {
                let shared = Arc::new(Shared::new(self.clock.clone(), self.log_only));
                shared.set_wanted(win_key, own_switcher);
                shared.set_combos(self.combos);
                shared.set_win_e(self.win_e);
                shared.set_digits(self.digits);
                shared.set_search(self.search);
                shared.set_panels(self.panels.0, self.panels.1);
                shared.beat(false);
                self.running = Some(shared);
            } else if let Some(r) = &self.running {
                r.set_wanted(win_key, own_switcher);
            }
            Ok(())
        }

        pub fn set_combos(&mut self, on: bool) {
            self.combos = on;
            if let Some(r) = &self.running {
                r.set_combos(on);
            }
        }

        pub fn set_digits(&mut self, on: bool) {
            self.digits = on;
            if let Some(r) = &self.running {
                r.set_digits(on);
            }
        }

        pub fn set_search(&mut self, on: bool) {
            self.search = on;
            if let Some(r) = &self.running {
                r.set_search(on);
            }
        }

        /// Win+A and Win+N open the dock's control centre and notifications (true each).
        pub fn set_panels(&mut self, control_centre: bool, notifications: bool) {
            self.panels = (control_centre, notifications);
            if let Some(r) = &self.running {
                r.set_panels(control_centre, notifications);
            }
        }

        pub fn set_win_e(&mut self, on: bool) {
            self.win_e = on;
            if let Some(r) = &self.running {
                r.set_win_e(on);
            }
        }

        /// The interface thread is alive: stamps the heartbeat.
        pub fn heartbeat(&mut self, fullscreen: bool) -> Beat {
            let Some(shared) = &self.running else { return Beat::Idle };
            shared.beat(fullscreen);
            Beat::Fine
        }

        pub fn stop(&mut self) {
            self.stop_because("stopped");
        }

        pub fn stop_because(&mut self, _why: &str) {
            self.running = None;
        }
    }

    impl<F: KeyFeed> Drop for KeyService<F> {
        fn drop(&mut self) {
            self.running = None;
        }
    }
}

pub mod shared {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
    use std::sync::{Arc, OnceLock};
    use std::thread::Thread;
    use std::time::Instant;

    use parking_lot::Mutex;

    use super::queue::Posted;

    /// How often the interface thread stamps the heartbeat.
    pub const HEARTBEAT_EVERY_MS: u64 = 250;
    /// A heartbeat older than this means the interface is not there: the layer fails open.
    pub const STALE_AFTER_MS: u64 = 1_000;

    /// Milliseconds since the layer's clock started. Real, or set by hand in tests.
    pub struct Clock {
        epoch: Instant,
        manual: Option<AtomicU64>,
    }

    impl Clock {
        pub fn real() -> Clock {
            Clock { epoch: Instant::now(), manual: None }
        }

        /// A clock that only moves when [`Clock::set`] says so (for tests).
        pub fn manual() -> Clock {
            Clock { epoch: Instant::now(), manual: Some(AtomicU64::new(0)) }
        }

        pub fn now_ms(&self) -> u64 {
            match &self.manual {
                Some(m) => m.load(Ordering::Relaxed),
                None => self.epoch.elapsed().as_millis() as u64,
            }
        }

        pub fn set(&self, ms: u64) {
            if let Some(m) = &self.manual {
                m.store(ms, Ordering::Relaxed);
            }
        }
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Tracked {
        pub win: bool,
        pub alt: bool,
    }

    impl Tracked {
        pub const fn bits(self) -> u8 {
            (self.win as u8) | ((self.alt as u8) << 1)
        }

        pub const fn from_bits(b: u8) -> Tracked {
            Tracked { win: b & 1 != 0, alt: b & 2 != 0 }
        }
    }

    /// "The switcher is gone" (the interface to the hook).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Reset {
        pub seq: u16,
        pub give_up: bool,
    }

    pub struct Shared {
        clock: Arc<Clock>,
        win_on: AtomicBool,
        alt_on: AtomicBool,
        combos_on: AtomicBool,
        win_e_on: AtomicBool,
        digits_on: AtomicBool,
        search_on: AtomicBool,
        panels_on: AtomicU8,
        log_only: AtomicBool,
        fullscreen: AtomicBool,
        heartbeat: AtomicU64,
        chord_reset: AtomicU32,
        open_seq: AtomicU32,
        believed: AtomicU8,
        chord_held: AtomicBool,
        mask_failed: AtomicU32,
        hook_events: AtomicU64,
        queue: Mutex<VecDeque<Posted>>,
        lost: AtomicBool,
        waker: OnceLock<Thread>,
    }

    impl Shared {
        pub fn new(clock: Arc<Clock>, log_only: bool) -> Shared {
            Shared {
                clock,
                win_on: AtomicBool::new(false),
                alt_on: AtomicBool::new(false),
                combos_on: AtomicBool::new(false),
                win_e_on: AtomicBool::new(false),
                digits_on: AtomicBool::new(false),
                search_on: AtomicBool::new(false),
                panels_on: AtomicU8::new(0),
                log_only: AtomicBool::new(log_only),
                fullscreen: AtomicBool::new(false),
                heartbeat: AtomicU64::new(0),
                chord_reset: AtomicU32::new(0),
                open_seq: AtomicU32::new(0),
                believed: AtomicU8::new(0),
                chord_held: AtomicBool::new(false),
                mask_failed: AtomicU32::new(0),
                hook_events: AtomicU64::new(0),
                queue: Mutex::new(VecDeque::new()),
                lost: AtomicBool::new(false),
                waker: OnceLock::new(),
            }
        }

        pub fn clock(&self) -> &Arc<Clock> {
            &self.clock
        }

        pub fn set_wanted(&self, win_key: bool, own_switcher: bool) {
            self.win_on.store(win_key, Ordering::Relaxed);
            self.alt_on.store(own_switcher, Ordering::Relaxed);
        }

        pub fn set_combos(&self, on: bool) {
            self.combos_on.store(on, Ordering::Relaxed);
        }

        pub fn set_win_e(&self, on: bool) {
            self.win_e_on.store(on, Ordering::Relaxed);
        }

        pub fn set_waker(&self, t: Thread) {
            let _ = self.waker.set(t);
        }

        pub fn beat(&self, fullscreen: bool) {
            self.fullscreen.store(fullscreen, Ordering::Relaxed);
            self.heartbeat.store(self.clock.now_ms().saturating_add(1), Ordering::Release);
        }

        pub fn chord_closed(&self, seq: u16) {
            self.chord_reset.store(u32::from(seq) << 1, Ordering::Release);
        }

        pub fn give_up(&self, seq: u16) {
            self.chord_reset.store((u32::from(seq) << 1) | 1, Ordering::Release);
        }

        pub fn close_current_chord(&self) {
            let n = self.open_seq.load(Ordering::Relaxed);
            self.chord_held.store(false, Ordering::Relaxed);
            self.chord_closed(((n & 0xFFFF) as u16).max(1));
        }

        pub fn chord_held(&self) -> bool {
            self.chord_held.load(Ordering::Relaxed)
        }

        pub fn believed(&self) -> Tracked {
            Tracked::from_bits(self.believed.load(Ordering::Relaxed))
        }

        pub fn mask_failures(&self) -> u32 {
            self.mask_failed.load(Ordering::Relaxed)
        }

        pub fn log_only(&self) -> bool {
            self.log_only.load(Ordering::Relaxed)
        }

        pub fn pop(&self) -> Option<Posted> {
            self.queue.lock().pop_front()
        }

        pub fn take_lost(&self) -> bool {
            self.lost.swap(false, Ordering::AcqRel)
        }

        pub fn win_on(&self) -> bool {
            self.win_on.load(Ordering::Relaxed)
        }

        pub fn alt_on(&self) -> bool {
            self.alt_on.load(Ordering::Relaxed)
        }

        pub fn combos_on(&self) -> bool {
            self.combos_on.load(Ordering::Relaxed)
        }

        pub fn win_e_on(&self) -> bool {
            self.win_e_on.load(Ordering::Relaxed)
        }

        pub fn digits_on(&self) -> bool {
            self.digits_on.load(Ordering::Relaxed)
        }

        pub fn set_digits(&self, on: bool) {
            self.digits_on.store(on, Ordering::Relaxed);
        }

        pub fn search_on(&self) -> bool {
            self.search_on.load(Ordering::Relaxed)
        }

        pub fn set_search(&self, on: bool) {
            self.search_on.store(on, Ordering::Relaxed);
        }

        /// Whether the chord `c` of the dock's panels (Win+A, Win+N) is to be taken.
        pub fn panel_on(&self, c: super::machine::Combo) -> bool {
            let bit = match c {
                super::machine::Combo::ControlCentre => 1,
                super::machine::Combo::Notifications => 2,
                _ => return false,
            };
            self.panels_on.load(Ordering::Relaxed) & bit != 0
        }

        /// Win+A and Win+N are to be taken.
        pub fn set_panels(&self, control_centre: bool, notifications: bool) {
            self.panels_on.store(u8::from(control_centre) | (u8::from(notifications) << 1), Ordering::Relaxed);
        }

        pub fn stale(&self) -> bool {
            let beat = self.heartbeat.load(Ordering::Acquire);
            beat == 0 || self.clock.now_ms().saturating_add(1).saturating_sub(beat) > STALE_AFTER_MS
        }

        pub fn standing_down(&self) -> bool {
            self.fullscreen.load(Ordering::Relaxed) || self.stale()
        }

        pub fn post(&self, p: Posted) {
            {
                let mut q = self.queue.lock();
                if q.len() >= super::queue::CAPACITY {
                    self.lost.store(true, Ordering::Release);
                } else {
                    q.push_back(p);
                }
            }
            if let Some(t) = self.waker.get() {
                t.unpark();
            }
        }

        pub fn next_seq(&self) -> u16 {
            let n = self.open_seq.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
            ((n & 0xFFFF) as u16).max(1)
        }

        pub fn take_reset(&self) -> Option<Reset> {
            let v = self.chord_reset.swap(0, Ordering::AcqRel);
            if v == 0 {
                return None;
            }
            Some(Reset { seq: (v >> 1) as u16, give_up: v & 1 != 0 })
        }

        pub fn set_chord_held(&self, held: bool) {
            self.chord_held.store(held, Ordering::Relaxed);
        }

        pub fn set_believed(&self, t: Tracked) {
            self.believed.store(t.bits(), Ordering::Relaxed);
        }

        pub fn note_mask_failed(&self) {
            self.mask_failed.fetch_add(1, Ordering::Relaxed);
        }

        pub fn note_hook_called(&self) {
            self.hook_events.fetch_add(1, Ordering::Relaxed);
        }

        pub fn hook_events(&self) -> u64 {
            self.hook_events.load(Ordering::Relaxed)
        }
    }
}

pub use layer::KeyLayer;
pub use machine::{Combo, WinMachine, WinOutcome};
pub use mask::{MASK_VK, MaskSender, SendInputMask};
pub use queue::Posted;
pub use service::{Beat, Deliver, KeyProbe, KeyService, SystemProbe, Why};
pub use shared::{Clock, HEARTBEAT_EVERY_MS, STALE_AFTER_MS, Shared, Tracked};
