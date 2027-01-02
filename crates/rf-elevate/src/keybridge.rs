//! Pure, zero-allocation keyboard shortcut state machine for the opt-in elevated-window bridge (`rf-elevate`).
//!
//! Runs inside `rustyfiles-elevated.exe` only while the user's single admin switch in Settings › Advanced is on and RustyFiles'
//! Dock holds an active `keywatch` connection with fresh heartbeats (fail-open lease). Because the helper runs at High IL, Windows
//! delivers every Low-, Medium-, and High-IL keystroke to it without UIPI gaps, eliminating split-edge `Win` taps, `Win+D`
//! misses, and `Alt+Tab` handoff glitches when focus moves across integrity levels.

use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

use crate::chord::{Chord, Key, KeyInput, key_of as chord_key_of};
pub use crate::keys::{
    KeyBits, MASK_TAG as KEY_MASK_TAG, MASK_VK as KEY_MASK_VK, Mods, SCAN_ABOVE_TAB, SilentDropDetector, VK_A, VK_CONTROL,
    VK_D, VK_DELETE, VK_DOWN, VK_E, VK_ESCAPE, VK_I, VK_LCONTROL, VK_LEFT, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_N,
    VK_Q, VK_R, VK_RCONTROL, VK_RETURN, VK_RIGHT, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_S, VK_SHIFT, VK_TAB, VK_UP, VK_W, VK_X,
    is_ctrl, is_modifier, is_shift, is_win,
};

/// Fail-open lease duration in milliseconds: if RustyFiles stops sending `keybeat`/`keywatch` for this long, pass every key.
pub const LEASE_TIMEOUT_MS: u64 = 1_500;

/// Minimum delay between hook reinstalls in `serve_keywatch_session`.
pub const REINSTALL_MIN_GAP_MS: u64 = 2_000;
/// Maximum number of hook reinstalls allowed within [`REINSTALL_WINDOW_MS`] before cooling down.
pub const MAX_REINSTALLS: usize = 5;
/// Sliding window duration for [`MAX_REINSTALLS`].
pub const REINSTALL_WINDOW_MS: u64 = 60_000;
/// Cooldown duration after hitting [`MAX_REINSTALLS`] (`5` minutes).
pub const GIVE_UP_COOLDOWN_MS: u64 = 300_000;

/// Shortcut groups and runtime flags sent by the Dock as `keywatch <hex>`.
pub mod flags {
    pub const WIN_TAP: u32 = 1 << 0;
    pub const COMBOS: u32 = 1 << 1;
    pub const EXPLORER: u32 = 1 << 2;
    pub const SNIP: u32 = 1 << 3;
    pub const SEARCH: u32 = 1 << 4;
    pub const CONTROL_CENTRE: u32 = 1 << 5;
    pub const NOTIFICATIONS: u32 = 1 << 6;
    pub const TASK_MANAGER: u32 = 1 << 7;
    pub const ALT_TAB: u32 = 1 << 8;
    pub const GRAVE_LEFT: u32 = 1 << 9;
    /// Exclusive D3D (in Beside) or immersive full-screen app in front: pause `Alt+Tab` and `Ctrl+Shift+Esc`.
    pub const STAND_DOWN: u32 = 1 << 10;
    /// Remote-desktop client in front: pass `Win`, `Win` chords, `Alt+Tab`, and `Ctrl+Shift+Esc` untouched.
    pub const REMOTE_FG: u32 = 1 << 11;
    pub const ALL: u32 = WIN_TAP
        | COMBOS
        | EXPLORER
        | SNIP
        | SEARCH
        | CONTROL_CENTRE
        | NOTIFICATIONS
        | TASK_MANAGER
        | ALT_TAB
        | GRAVE_LEFT
        | STAND_DOWN
        | REMOTE_FG;
}

/// Fixed 1-byte event codes sent over the keywatch pipe (`<byte>\n`).
pub mod event {
    pub const START_TAP: u8 = b'T';
    pub const DESKTOP: u8 = b'D';
    pub const EXPLORER: u8 = b'E';
    pub const RUN: u8 = b'R';
    pub const SETTINGS: u8 = b'I';
    pub const SYSTEM_MENU: u8 = b'X';
    pub const TASK_VIEW: u8 = b'B';
    pub const SNIP: u8 = b'S';
    pub const SEARCH: u8 = b'Q';
    pub const CONTROL_CENTRE: u8 = b'A';
    pub const NOTIFICATIONS: u8 = b'N';
    pub const TASK_MANAGER: u8 = b'M';

    pub const OPEN_ALL_FWD: u8 = b'o';
    pub const OPEN_ALL_BACK: u8 = b'O';
    pub const OPEN_APP_FWD: u8 = b'g';
    pub const OPEN_APP_BACK: u8 = b'G';
    pub const STEP_FWD: u8 = b'f';
    pub const STEP_BACK: u8 = b'F';
    pub const MOVE_LEFT: u8 = b'<';
    pub const MOVE_RIGHT: u8 = b'>';
    pub const MOVE_UP: u8 = b'^';
    pub const MOVE_DOWN: u8 = b'v';
    pub const CHOOSE: u8 = b'c';
    pub const CANCEL: u8 = b'z';
    pub const CLOSE: u8 = b'w';
    pub const LOST: u8 = b'l';
    pub const GIVE_UP: u8 = b'x';

    pub const fn is_valid(b: u8) -> bool {
        matches!(
            b,
            START_TAP
                | DESKTOP
                | EXPLORER
                | RUN
                | SETTINGS
                | SYSTEM_MENU
                | TASK_VIEW
                | SNIP
                | SEARCH
                | CONTROL_CENTRE
                | NOTIFICATIONS
                | TASK_MANAGER
                | OPEN_ALL_FWD
                | OPEN_ALL_BACK
                | OPEN_APP_FWD
                | OPEN_APP_BACK
                | STEP_FWD
                | STEP_BACK
                | MOVE_LEFT
                | MOVE_RIGHT
                | MOVE_UP
                | MOVE_DOWN
                | CHOOSE
                | CANCEL
                | CLOSE
                | LOST
                | GIVE_UP
        )
    }

    pub const fn needs_foreground(ev: u8) -> bool {
        matches!(
            ev,
            START_TAP
                | EXPLORER
                | RUN
                | SETTINGS
                | SYSTEM_MENU
                | TASK_VIEW
                | SNIP
                | SEARCH
                | CONTROL_CENTRE
                | NOTIFICATIONS
                | TASK_MANAGER
                | OPEN_ALL_FWD
                | OPEN_ALL_BACK
                | OPEN_APP_FWD
                | OPEN_APP_BACK
                | CHOOSE
        )
    }

    pub const fn from_effect(effect: crate::chord::Effect) -> u8 {
        use crate::chord::{Dir, Effect, Scope};
        match effect {
            Effect::Open { scope: Scope::AllWindows, backwards: false } => OPEN_ALL_FWD,
            Effect::Open { scope: Scope::AllWindows, backwards: true } => OPEN_ALL_BACK,
            Effect::Open { scope: Scope::ThisApp, backwards: false } => OPEN_APP_FWD,
            Effect::Open { scope: Scope::ThisApp, backwards: true } => OPEN_APP_BACK,
            Effect::Step { backwards: false } => STEP_FWD,
            Effect::Step { backwards: true } => STEP_BACK,
            Effect::Move(Dir::Left) => MOVE_LEFT,
            Effect::Move(Dir::Right) => MOVE_RIGHT,
            Effect::Move(Dir::Up) => MOVE_UP,
            Effect::Move(Dir::Down) => MOVE_DOWN,
            Effect::Choose => CHOOSE,
            Effect::Cancel => CANCEL,
            Effect::Close => CLOSE,
        }
    }
}

/// Commands accepted on the keywatch pipe from RustyFiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientCmd {
    Flags(u32),
    Beat,
    SwitcherClosed,
    SwitcherGiveUp,
    FocusWindow(isize),
}

/// Parses a `keywatch <hex>` configuration line. Only known flag bits are accepted.
pub fn parse_keywatch_line(line: &str) -> Option<u32> {
    let hex = line.trim_end_matches(['\r', '\n']).strip_prefix("keywatch ")?;
    if hex.is_empty() || hex.len() > 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let val = u32::from_str_radix(hex, 16).ok()?;
    (val & !flags::ALL == 0).then_some(val)
}

/// Parses a `keyfocus <hex>` request line carrying a non-zero client window handle.
pub fn parse_focus_line(line: &str) -> Option<isize> {
    let hex = line.trim_end_matches(['\r', '\n']).strip_prefix("keyfocus ")?;
    if hex.is_empty() || hex.len() > 16 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let val = usize::from_str_radix(hex, 16).ok()?;
    (val != 0).then_some(val as isize)
}

/// Formats a `keyfocus <hex>` request line (without trailing newline).
pub fn format_focus_line(hwnd: isize) -> String {
    format!("keyfocus {:x}", hwnd as usize)
}

/// Parses any command accepted on the keywatch pipe.
pub fn parse_command_line(line: &str) -> Option<ClientCmd> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    match trimmed {
        "keybeat" => Some(ClientCmd::Beat),
        "swclosed" => Some(ClientCmd::SwitcherClosed),
        "swgiveup" => Some(ClientCmd::SwitcherGiveUp),
        _ => parse_keywatch_line(trimmed)
            .map(ClientCmd::Flags)
            .or_else(|| parse_focus_line(trimmed).map(ClientCmd::FocusWindow)),
    }
}

/// Formats a `keywatch <hex>` configuration line (without trailing newline).
pub fn format_keywatch_line(watch_flags: u32) -> String {
    format!("keywatch {:x}", watch_flags & flags::ALL)
}

/// Result of asking [`ReinstallLimiter`] whether the watchdog may reinstall hooks at `now_ms`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReinstallDecision {
    /// Less than [`REINSTALL_MIN_GAP_MS`] elapsed since the previous reinstall.
    Deferred,
    /// Reinstall allowed and recorded at `now_ms`.
    Allow,
    /// Reinstall budget ([`MAX_REINSTALLS`] within [`REINSTALL_WINDOW_MS`]) exhausted or still in [`GIVE_UP_COOLDOWN_MS`] cooldown.
    GiveUp,
}

/// Rate-limits hook reinstalls in the elevated keywatch server (`2 s` gap, `5` per `60 s`, `300 s` cooldown).
/// Uses `Option<u64>` and explicit `len` (never `0` as an empty sentinel, since `kw_now_ms` can start at `0`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReinstallLimiter {
    times: [Option<u64>; MAX_REINSTALLS],
    len: usize,
    last: Option<u64>,
    gave_up_at: Option<u64>,
}

impl ReinstallLimiter {
    pub const fn new() -> Self {
        Self {
            times: [None; MAX_REINSTALLS],
            len: 0,
            last: None,
            gave_up_at: None,
        }
    }

    pub fn in_cooldown(&self, now_ms: u64) -> bool {
        self.gave_up_at.is_some_and(|at| now_ms.saturating_sub(at) < GIVE_UP_COOLDOWN_MS)
    }

    pub fn try_reinstall(&mut self, now_ms: u64) -> ReinstallDecision {
        if let Some(at) = self.gave_up_at {
            if now_ms.saturating_sub(at) < GIVE_UP_COOLDOWN_MS {
                return ReinstallDecision::GiveUp;
            }
            self.gave_up_at = None;
            self.len = 0;
            self.times = [None; MAX_REINSTALLS];
            self.last = None;
        }
        if self.last.is_some_and(|last| now_ms.saturating_sub(last) < REINSTALL_MIN_GAP_MS) {
            return ReinstallDecision::Deferred;
        }
        let mut kept = 0usize;
        for i in 0..self.len {
            if let Some(t) = self.times[i]
                && now_ms.saturating_sub(t) <= REINSTALL_WINDOW_MS
            {
                self.times[kept] = Some(t);
                kept += 1;
            }
        }
        for i in kept..MAX_REINSTALLS {
            self.times[i] = None;
        }
        self.len = kept;
        if self.len >= MAX_REINSTALLS {
            self.gave_up_at = Some(now_ms);
            return ReinstallDecision::GiveUp;
        }
        self.times[self.len] = Some(now_ms);
        self.len += 1;
        self.last = Some(now_ms);
        ReinstallDecision::Allow
    }
}

/// One physical key event presented to [`ElevatedKeyState`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    pub vk: u32,
    pub scan: u32,
    pub down: bool,
    pub injected: bool,
    pub extra: usize,
    pub alt_down: bool,
}

/// What the hook callback must do for one event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyOutcome {
    pub swallow: bool,
    /// Emit `[0xE8 down, 0xE8 up]` before passing/swallowing (used on `Win+<key>` chords or `Alt` release).
    pub send_mask: bool,
    /// If non-zero (`0x5B` or `0x5C`), atomically send `[0xE8 down, 0xE8 up, win_vk up | EXT]` and swallow physical `Win up` on success.
    pub tap_mask_vk: u16,
    /// Single-byte event code to push into the ring (`0` = none).
    pub emit: u8,
}

/// Zero-allocation, pure state machine for the single-authoritative High-IL key bridge.
#[derive(Clone, Copy, Debug)]
pub struct ElevatedKeyState {
    lwin: bool,
    rwin: bool,
    hold_active: bool,
    armed: bool,
    clean: bool,
    combo_ok: bool,
    snip_ok: bool,
    combo_masked: bool,
    last_combo: Option<u32>,
    phys_down: KeyBits,
    pre_win_down: KeyBits,
    swallowed: KeyBits,
    task_mgr_down: bool,
    mods: Mods,
    chord: Chord,
    given_up: bool,
}

impl Default for ElevatedKeyState {
    fn default() -> Self {
        Self::new()
    }
}

impl ElevatedKeyState {
    pub fn new() -> Self {
        Self::seeded(Mods::default())
    }

    pub fn seeded(mods: Mods) -> Self {
        Self {
            lwin: false,
            rwin: false,
            hold_active: false,
            armed: false,
            clean: false,
            combo_ok: false,
            snip_ok: false,
            combo_masked: false,
            last_combo: None,
            phys_down: KeyBits([0; 4]),
            pre_win_down: KeyBits([0; 4]),
            swallowed: KeyBits([0; 4]),
            task_mgr_down: false,
            mods,
            chord: Chord::new(),
            given_up: false,
        }
    }

    pub const fn any_win_down(&self) -> bool {
        self.lwin || self.rwin
    }

    pub fn switcher_closed(&mut self) {
        self.chord.closed_elsewhere();
    }

    pub fn switcher_give_up(&mut self) {
        self.chord.closed_elsewhere();
        self.given_up = true;
    }

    /// Resets held Windows-key tracking when the OS probe proves no Win key is actually pressed.
    pub fn forget_win(&mut self) {
        self.lwin = false;
        self.rwin = false;
        self.hold_active = false;
        self.armed = false;
        self.clean = false;
        self.combo_ok = false;
        self.snip_ok = false;
        self.combo_masked = false;
        self.last_combo = None;
        self.pre_win_down.clear();
    }

    /// Records a physical key release that arrived re-entrantly while `SendInput` was executing.
    pub fn note_late_release(&mut self, vk: u32, scan: u32) {
        self.mods.observe(vk, false);
        self.phys_down.set(vk, false);
        self.pre_win_down.set(vk, false);
        self.swallowed.set(vk, false);
        if vk == VK_ESCAPE {
            self.task_mgr_down = false;
        }
        if self.last_combo == Some(vk) {
            self.last_combo = None;
        }
        if vk == VK_LWIN {
            self.lwin = false;
        } else if vk == VK_RWIN {
            self.rwin = false;
        }
        if !self.any_win_down() {
            self.forget_win();
        }
        let key = chord_key_of(vk, scan);
        if key != Key::Other {
            let _ = self.chord.feed(KeyInput { key, down: false, shift: self.mods.shift(), alt: false, injected: false });
            if key == Key::Alt {
                self.given_up = false;
            }
        }
    }

    /// Reverts a swallowed chord key if `SendInput` for the mask key failed so the release is not wrongly swallowed.
    pub fn revert_swallowed(&mut self, vk: u32) {
        self.swallowed.set(vk, false);
        if self.last_combo == Some(vk) {
            self.last_combo = None;
        }
    }

    /// Marks the mask key as sent for the current `Win` hold.
    pub fn mark_combo_masked(&mut self) {
        self.combo_masked = true;
    }

    /// Clears believed `Win` state after `TapMask` finishes (whether `SendInput` succeeded or fell back to passing `Win up`).
    pub fn finish_tap(&mut self, win_vk: u16) {
        if u32::from(win_vk) == VK_LWIN {
            self.lwin = false;
        } else if u32::from(win_vk) == VK_RWIN {
            self.rwin = false;
        }
        self.phys_down.set(u32::from(win_vk), false);
        if !self.any_win_down() {
            self.forget_win();
        }
    }

    /// Processes one low-level keyboard event across all foreground integrity levels while connected.
    ///
    /// `probe(vk)` queries `GetAsyncKeyState` only when reconciling stale modifier or Win state, or verifying at
    /// `Win` key-up that the preceding `Win` key-down actually reached Windows rather than being swallowed by a
    /// later `WH_KEYBOARD_LL` hook (such as a software KVM or key remapper).
    pub fn on_event<P: Fn(u32) -> bool>(&mut self, ev: KeyEvent, watch: u32, probe: P) -> KeyOutcome {
        let KeyEvent { vk, scan, down, injected, extra, alt_down } = ev;
        if injected {
            // Our own mask key never spoils a pending Win tap; untagged injected keys from other hotkey tools do.
            if extra != KEY_MASK_TAG && !is_win(vk) && self.any_win_down() && self.hold_active {
                self.clean = false;
            }
            return KeyOutcome::default();
        }

        self.mods.observe(vk, down);
        self.mods.reconcile(vk, down, &probe);

        let remote = watch & flags::REMOTE_FG != 0;
        let stand_down = remote || (watch & flags::STAND_DOWN != 0);
        let win_watch = watch & !(flags::ALT_TAB | flags::GRAVE_LEFT | flags::STAND_DOWN | flags::REMOTE_FG | flags::TASK_MANAGER);

        // Always match swallowed key-ups / auto-repeats to their swallowed press, even if flags changed mid-hold.
        if !is_win(vk) && self.swallowed.has(vk) {
            if !down {
                self.swallowed.set(vk, false);
                self.phys_down.set(vk, false);
                self.pre_win_down.set(vk, false);
                if vk == VK_ESCAPE {
                    self.task_mgr_down = false;
                }
                if self.last_combo == Some(vk) {
                    self.last_combo = None;
                }
            }
            return KeyOutcome { swallow: true, ..KeyOutcome::default() };
        }

        // ---- Win release
        if !down && is_win(vk) {
            self.phys_down.set(vk, false);
            self.pre_win_down.set(vk, false);
            let was_down = if vk == VK_LWIN { self.lwin } else { self.rwin };
            if !was_down {
                return KeyOutcome::default();
            }
            // At key-up the async state still reflects the preceding key-down. If a later hook
            // swallowed that down (for example a software KVM forwarding to another PC), pass
            // the matching key-up through untouched without masking or opening local Start.
            let tap = self.hold_active
                && !remote
                && self.armed
                && self.clean
                && (self.lwin != self.rwin)
                && (watch & flags::WIN_TAP != 0)
                && probe(vk);
            if tap {
                return KeyOutcome { swallow: true, tap_mask_vk: vk as u16, emit: event::START_TAP, ..KeyOutcome::default() };
            }
            if vk == VK_LWIN {
                self.lwin = false;
            } else {
                self.rwin = false;
            }
            if !self.any_win_down() {
                self.forget_win();
            }
            return KeyOutcome::default();
        }

        // ---- Win press
        if down && is_win(vk) {
            let already = if vk == VK_LWIN { self.lwin } else { self.rwin };
            if already {
                if !probe(vk) {
                    // Win release happened on the secure desktop (e.g. Win+L) or while stalled: start fresh.
                    self.forget_win();
                } else {
                    return KeyOutcome::default();
                }
            }
            let first = !self.any_win_down();
            if vk == VK_LWIN {
                self.lwin = true;
            } else {
                self.rwin = true;
            }
            self.phys_down.set(vk, true);
            if first {
                self.swallowed.clear();
                self.hold_active = !remote && win_watch != 0;
                self.combo_masked = false;
                self.last_combo = None;
                if self.hold_active {
                    self.phys_down.set(VK_LWIN, false);
                    self.phys_down.set(VK_RWIN, false);
                    self.phys_down.prune(&probe);
                    self.pre_win_down = self.phys_down;
                    self.phys_down.set(vk, true);
                    let shift = self.mods.shift();
                    let ctrl = self.mods.ctrl();
                    let alt = alt_down || self.chord.is_open() || probe(VK_LMENU) || probe(VK_RMENU);
                    let mod_held = shift || ctrl || alt;
                    self.armed = true;
                    self.clean = !mod_held;
                    // Allow modifier rollover while typing: `combo_ok` stays true and chord press checks `!mod_held`.
                    self.combo_ok = true;
                    self.snip_ok = !mod_held || (shift && !ctrl && !alt);
                } else {
                    self.armed = false;
                    self.clean = false;
                    self.combo_ok = false;
                    self.snip_ok = false;
                    self.pre_win_down.clear();
                }
            } else {
                // Second Windows key while first is held.
                self.clean = false;
                self.combo_ok = false;
                self.snip_ok = false;
            }
            return KeyOutcome::default();
        }

        // ---- Non-Win release: update Win state and always forward to Alt+Tab chord
        if !down {
            self.phys_down.set(vk, false);
            self.pre_win_down.set(vk, false);
            if self.any_win_down() && self.hold_active {
                self.clean = false;
            }
            if self.last_combo == Some(vk) {
                self.last_combo = None;
            }
            return self.chord_release(vk, scan, alt_down);
        }

        // ---- Non-Win press
        self.phys_down.set(vk, true);

        // Confirm a Win key is actually still held before intercepting a typed letter or Ctrl+Shift+Esc.
        if self.any_win_down() && !probe(VK_LWIN) && !probe(VK_RWIN) {
            self.forget_win();
            self.phys_down.set(vk, true);
        }

        // Win+<key> chord handling.
        if self.any_win_down() && self.hold_active && !remote {
            // Typematic auto-repeat of a key held before Win went down disarms StartTap without spoiling Win+D.
            if self.pre_win_down.has(vk) {
                self.clean = false;
                return KeyOutcome::default();
            }
            self.clean = false;
            if self.last_combo == Some(vk) {
                return KeyOutcome::default();
            }
            if self.lwin == self.rwin {
                self.combo_ok = false;
                self.snip_ok = false;
                return KeyOutcome::default();
            }

            let shift = self.mods.shift();
            let ctrl = self.mods.ctrl();
            let alt = alt_down || self.chord.is_open() || probe(VK_LMENU) || probe(VK_RMENU);
            let mod_held = shift || ctrl || alt;

            if self.combo_ok && !mod_held {
                if let Some(code) = combo_event(vk, watch) {
                    self.last_combo = Some(vk);
                    self.swallowed.set(vk, true);
                    return KeyOutcome {
                        swallow: true,
                        send_mask: !self.combo_masked,
                        emit: code,
                        ..KeyOutcome::default()
                    };
                }
            }

            if self.snip_ok {
                if is_shift(vk) {
                    self.combo_ok = false;
                    return KeyOutcome::default();
                }
                if vk == VK_S && shift && !ctrl && !alt && (watch & flags::SNIP != 0) {
                    self.last_combo = Some(vk);
                    self.swallowed.set(vk, true);
                    return KeyOutcome {
                        swallow: true,
                        send_mask: !self.combo_masked,
                        emit: event::SNIP,
                        ..KeyOutcome::default()
                    };
                }
            }

            self.combo_ok = false;
            self.snip_ok = false;
            return KeyOutcome::default();
        }

        // Ctrl+Shift+Esc (HyperTask) when no Win key is down.
        if vk == VK_ESCAPE && !stand_down && (watch & flags::TASK_MANAGER != 0) && !self.any_win_down() {
            let shift = self.mods.shift();
            let ctrl = self.mods.ctrl();
            let alt = alt_down || probe(VK_LMENU) || probe(VK_RMENU);
            if ctrl && shift && !alt && !self.task_mgr_down {
                self.task_mgr_down = true;
                self.swallowed.set(vk, true);
                return KeyOutcome { swallow: true, emit: event::TASK_MANAGER, ..KeyOutcome::default() };
            }
        }

        // Alt+Tab / Alt+` / switcher navigation.
        self.chord_press(vk, scan, alt_down, watch, stand_down)
    }

    fn chord_release(&mut self, vk: u32, scan: u32, alt_down: bool) -> KeyOutcome {
        let input = KeyInput {
            key: chord_key_of(vk, scan),
            down: false,
            shift: self.mods.shift(),
            alt: alt_down,
            injected: false,
        };
        let r = self.chord.feed(input);
        if input.key == Key::Alt {
            self.given_up = false;
        }
        KeyOutcome {
            swallow: r.swallow,
            send_mask: r.mask_alt,
            emit: r.effect.map_or(0, event::from_effect),
            ..KeyOutcome::default()
        }
    }

    fn chord_press(
        &mut self,
        vk: u32,
        scan: u32,
        alt_down: bool,
        watch: u32,
        stand_down: bool,
    ) -> KeyOutcome {
        let raw_key = chord_key_of(vk, scan);
        let key = match raw_key {
            Key::Alt => Key::Alt,
            _ if self.mods.ctrl() => Key::Other,
            Key::Grave if !self.chord.is_open() && (watch & flags::GRAVE_LEFT != 0) => Key::Other,
            k => k,
        };
        let input = KeyInput { key, down: true, shift: self.mods.shift(), alt: alt_down, injected: false };
        let alt_on = watch & flags::ALT_TAB != 0;
        if alt_on && !stand_down && !self.given_up {
            let r = self.chord.feed(input);
            return KeyOutcome {
                swallow: r.swallow,
                send_mask: r.mask_alt,
                emit: r.effect.map_or(0, event::from_effect),
                ..KeyOutcome::default()
            };
        }
        if stand_down && key == Key::Tab && alt_down {
            self.given_up = true;
        }
        if self.chord.is_open() {
            self.chord.closed_elsewhere();
            return KeyOutcome { emit: event::LOST, ..KeyOutcome::default() };
        }
        KeyOutcome::default()
    }
}

const fn combo_event(vk: u32, watch: u32) -> Option<u8> {
    let combos = watch & flags::COMBOS != 0;
    match vk {
        VK_D if combos => Some(event::DESKTOP),
        VK_E if combos || (watch & flags::EXPLORER != 0) => Some(event::EXPLORER),
        VK_R if combos => Some(event::RUN),
        VK_I if combos => Some(event::SETTINGS),
        VK_X if combos => Some(event::SYSTEM_MENU),
        VK_TAB if combos => Some(event::TASK_VIEW),
        VK_S | VK_Q if watch & flags::SEARCH != 0 => Some(event::SEARCH),
        VK_A if watch & flags::CONTROL_CENTRE != 0 => Some(event::CONTROL_CENTRE),
        VK_N if watch & flags::NOTIFICATIONS != 0 => Some(event::NOTIFICATIONS),
        _ => None,
    }
}

/// Fixed-capacity lock-free SPSC ring buffer for single-byte event codes (`hook_proc` -> pipe writer).
const RING_CAP: usize = 64;

pub struct EventRing {
    slots: [AtomicU8; RING_CAP],
    head: AtomicUsize,
    tail: AtomicUsize,
}

impl Default for EventRing {
    fn default() -> Self {
        Self::new()
    }
}

impl EventRing {
    pub const fn new() -> Self {
        const ZERO: AtomicU8 = AtomicU8::new(0);
        Self { slots: [ZERO; RING_CAP], head: AtomicUsize::new(0), tail: AtomicUsize::new(0) }
    }

    /// Non-blocking push from the hook thread. Drops silently if the ring is full (never blocks or allocates).
    pub fn push(&self, ev: u8) {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head.wrapping_sub(tail) >= RING_CAP {
            return;
        }
        self.slots[head % RING_CAP].store(ev, Ordering::Relaxed);
        self.head.store(head.wrapping_add(1), Ordering::Release);
    }

    /// Pops the next event byte for the pipe writer thread.
    pub fn pop(&self) -> Option<u8> {
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        if tail == head {
            return None;
        }
        let ev = self.slots[tail % RING_CAP].load(Ordering::Relaxed);
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        Some(ev)
    }

    pub fn clear(&self) {
        let head = self.head.load(Ordering::Acquire);
        self.tail.store(head, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(vk: u32, down: bool) -> KeyEvent {
        KeyEvent { vk, scan: 0, down, injected: false, extra: 0, alt_down: false }
    }

    fn alt_ev(vk: u32, scan: u32, down: bool) -> KeyEvent {
        KeyEvent { vk, scan, down, injected: false, extra: 0, alt_down: true }
    }

    #[test]
    fn commands_roundtrip_and_reject_unknown_bits_or_junk() {
        let all = flags::ALL;
        let line = format_keywatch_line(all);
        assert_eq!(parse_command_line(&line), Some(ClientCmd::Flags(all)));
        assert_eq!(parse_command_line("keywatch 0\n"), Some(ClientCmd::Flags(0)));
        assert_eq!(parse_command_line("keybeat\n"), Some(ClientCmd::Beat));
        assert_eq!(parse_command_line("swclosed\n"), Some(ClientCmd::SwitcherClosed));
        assert_eq!(parse_command_line("swgiveup\n"), Some(ClientCmd::SwitcherGiveUp));
        for bad in ["", "keywatch", "keywatch ", "keywatch zz", "keywatch 80000000", "keywatch 123456789", "version", "keybeat 1"] {
            assert_eq!(parse_command_line(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn bare_win_tap_requests_atomic_tap_mask_and_recovers_after_unseen_release() {
        let mut s = ElevatedKeyState::seeded(Mods::default());
        let w = flags::WIN_TAP | flags::COMBOS;
        assert_eq!(s.on_event(ev(VK_LWIN, true), w, |_| false), KeyOutcome::default());
        assert_eq!(
            s.on_event(ev(VK_LWIN, false), w, |vk| vk == VK_LWIN),
            KeyOutcome { swallow: true, tap_mask_vk: VK_LWIN as u16, emit: event::START_TAP, ..KeyOutcome::default() }
        );
        s.finish_tap(VK_LWIN as u16);
        assert!(!s.any_win_down());

        // Simulated Win+L where Win up occurred on secure desktop: next physical Win down sees probe(LWIN)==false and starts fresh.
        s.on_event(ev(VK_LWIN, true), w, |_| false);
        assert_eq!(s.on_event(ev(VK_LWIN, true), w, |_| false), KeyOutcome::default());
        assert_eq!(
            s.on_event(ev(VK_LWIN, false), w, |vk| vk == VK_LWIN),
            KeyOutcome { swallow: true, tap_mask_vk: VK_LWIN as u16, emit: event::START_TAP, ..KeyOutcome::default() }
        );
    }

    #[test]
    fn win_d_after_modifier_rollover_and_preheld_letter_repeat_works() {
        let mut s = ElevatedKeyState::seeded(Mods::default());
        let w = flags::WIN_TAP | flags::COMBOS;
        assert_eq!(s.on_event(ev(0x41, true), w, |vk| vk == 0x41), KeyOutcome::default());
        s.on_event(ev(VK_LSHIFT, true), w, |vk| vk == 0x41);
        s.on_event(ev(VK_LWIN, true), w, |vk| vk == 0x41 || vk == VK_LSHIFT);
        // Shift released before D; 'a' auto-repeat disarms StartTap without spoiling Win+D.
        s.on_event(ev(VK_LSHIFT, false), w, |vk| vk == 0x41 || vk == VK_LWIN);
        s.on_event(ev(0x41, true), w, |vk| vk == 0x41 || vk == VK_LWIN);
        s.on_event(ev(0x41, false), w, |vk| vk == VK_LWIN);
        assert_eq!(
            s.on_event(ev(VK_D, true), w, |vk| vk == VK_LWIN),
            KeyOutcome { swallow: true, send_mask: true, emit: event::DESKTOP, ..KeyOutcome::default() }
        );
        s.mark_combo_masked();
        assert_eq!(s.on_event(ev(VK_D, false), w, |vk| vk == VK_LWIN), KeyOutcome { swallow: true, ..KeyOutcome::default() });
        assert_eq!(s.on_event(ev(VK_LWIN, false), w, |_| false), KeyOutcome::default());
    }

    #[test]
    fn fast_alt_tab_and_alt_grave_and_ctrl_alt_tab_behave_consistently() {
        let mut s = ElevatedKeyState::seeded(Mods::default());
        let w = flags::ALT_TAB | flags::WIN_TAP;
        // Fast Alt+Tab open -> Tab up -> Alt up (must BOTH mask Alt AND emit CHOOSE).
        assert_eq!(s.on_event(alt_ev(VK_LMENU, 0x38, true), w, |_| false), KeyOutcome::default());
        assert_eq!(
            s.on_event(alt_ev(VK_TAB, 0x0F, true), w, |_| false),
            KeyOutcome { swallow: true, emit: event::OPEN_ALL_FWD, ..KeyOutcome::default() }
        );
        assert_eq!(s.on_event(alt_ev(VK_TAB, 0x0F, false), w, |_| false), KeyOutcome { swallow: true, ..KeyOutcome::default() });
        assert_eq!(
            s.on_event(ev(VK_LMENU, false), w, |_| false),
            KeyOutcome { swallow: false, send_mask: true, emit: event::CHOOSE, ..KeyOutcome::default() }
        );

        // Alt+` opens ThisApp; GRAVE_LEFT suppresses it when closed.
        assert_eq!(
            s.on_event(alt_ev(0xC0, SCAN_ABOVE_TAB, true), w | flags::GRAVE_LEFT, |_| false),
            KeyOutcome::default()
        );
        assert_eq!(
            s.on_event(alt_ev(0xC0, SCAN_ABOVE_TAB, true), w, |_| false),
            KeyOutcome { swallow: true, emit: event::OPEN_APP_FWD, ..KeyOutcome::default() }
        );
        s.on_event(alt_ev(0xC0, SCAN_ABOVE_TAB, false), w, |_| false);
        assert_eq!(
            s.on_event(ev(VK_LMENU, false), w, |_| false),
            KeyOutcome { swallow: false, send_mask: true, emit: event::CHOOSE, ..KeyOutcome::default() }
        );

        // Ctrl+Alt+Tab passes untouched.
        s.on_event(ev(VK_LCONTROL, true), w, |_| false);
        assert_eq!(s.on_event(alt_ev(VK_TAB, 0x0F, true), w, |vk| vk == VK_LCONTROL), KeyOutcome::default());
        s.on_event(ev(VK_LCONTROL, false), w, |_| false);
    }

    #[test]
    fn win_shift_s_ctrl_shift_esc_and_remote_or_stand_down_flags_work() {
        let mut s = ElevatedKeyState::seeded(Mods::default());
        let w = flags::WIN_TAP | flags::COMBOS | flags::SNIP | flags::TASK_MANAGER | flags::ALT_TAB;
        // Own tagged 0xE8 does not spoil StartTap; untagged injected key does.
        s.on_event(ev(VK_LWIN, true), w, |_| false);
        s.on_event(KeyEvent { vk: u32::from(KEY_MASK_VK), scan: 0, down: true, injected: true, extra: KEY_MASK_TAG, alt_down: false }, w, |vk| vk == VK_LWIN);
        assert_eq!(s.on_event(ev(VK_LWIN, false), w, |vk| vk == VK_LWIN).tap_mask_vk, VK_LWIN as u16);
        s.finish_tap(VK_LWIN as u16);

        s.on_event(ev(VK_LWIN, true), w, |_| false);
        s.on_event(KeyEvent { vk: u32::from(KEY_MASK_VK), scan: 0, down: true, injected: true, extra: 0, alt_down: false }, w, |vk| vk == VK_LWIN);
        assert_eq!(s.on_event(ev(VK_LWIN, false), w, |vk| vk == VK_LWIN), KeyOutcome::default());

        // Win+Shift+S
        s.on_event(ev(VK_LWIN, true), w, |vk| vk == VK_LWIN);
        s.on_event(ev(VK_LSHIFT, true), w, |vk| vk == VK_LWIN);
        assert_eq!(
            s.on_event(ev(VK_S, true), w, |vk| vk == VK_LWIN || vk == VK_LSHIFT),
            KeyOutcome { swallow: true, send_mask: true, emit: event::SNIP, ..KeyOutcome::default() }
        );
        s.mark_combo_masked();
        assert_eq!(s.on_event(ev(VK_S, false), w, |vk| vk == VK_LWIN || vk == VK_LSHIFT).swallow, true);
        s.on_event(ev(VK_LSHIFT, false), w, |vk| vk == VK_LWIN);
        s.on_event(ev(VK_LWIN, false), w, |_| false);

        // Ctrl+Shift+Esc
        s.on_event(ev(VK_LCONTROL, true), w, |_| false);
        s.on_event(ev(VK_LSHIFT, true), w, |vk| vk == VK_LCONTROL);
        assert_eq!(
            s.on_event(ev(VK_ESCAPE, true), w, |vk| vk == VK_LCONTROL || vk == VK_LSHIFT),
            KeyOutcome { swallow: true, emit: event::TASK_MANAGER, ..KeyOutcome::default() }
        );
        assert!(s.on_event(ev(VK_ESCAPE, false), w, |vk| vk == VK_LCONTROL || vk == VK_LSHIFT).swallow);

        // REMOTE_FG passes Win tap untouched; STAND_DOWN passes Alt+Tab.
        s.on_event(ev(VK_LWIN, true), w | flags::REMOTE_FG, |_| false);
        assert_eq!(s.on_event(ev(VK_LWIN, false), w | flags::REMOTE_FG, |vk| vk == VK_LWIN), KeyOutcome::default());
        assert_eq!(s.on_event(alt_ev(VK_TAB, 0x0F, true), w | flags::STAND_DOWN, |_| false), KeyOutcome::default());
    }

    #[test]
    fn event_ring_preserves_order_and_drops_when_full() {
        let r = EventRing::new();
        for i in 1..=64u8 {
            r.push(i);
        }
        r.push(99);
        let got: Vec<u8> = std::iter::from_fn(|| r.pop()).collect();
        assert_eq!(got, (1..=64u8).collect::<Vec<_>>());
        assert_eq!(r.pop(), None);
    }

    #[test]
    fn give_up_event_is_valid() {
        assert!(event::is_valid(event::GIVE_UP));
        assert!(!event::is_valid(b'?'));
    }

    #[test]
    fn focus_command_round_trips_and_validates_hex() {
        let hwnd = 0x0001_a2b3_c4d5isize;
        let line = format_focus_line(hwnd);
        assert_eq!(line, "keyfocus 1a2b3c4d5");
        assert_eq!(parse_command_line(&line), Some(ClientCmd::FocusWindow(hwnd)));
        assert_eq!(parse_command_line("keyfocus 1234\r\n"), Some(ClientCmd::FocusWindow(0x1234)));
        assert_eq!(parse_command_line("keyfocus FFFFFFFF"), Some(ClientCmd::FocusWindow(0xFFFF_FFFF)));
        assert_eq!(parse_command_line("keyfocus 0"), None);
        assert_eq!(parse_command_line("keyfocus 0000"), None);
        assert_eq!(parse_command_line("keyfocus "), None);
        assert_eq!(parse_command_line("keyfocus"), None);
        assert_eq!(parse_command_line("keyfocus xyz"), None);
        assert_eq!(parse_command_line("keyfocus 1234 extra"), None);
        assert_eq!(parse_command_line("keyfocus 1234567890abcdef0"), None);
    }

    #[test]
    fn event_needs_foreground_matches_expected_events() {
        for ev in [
            event::START_TAP,
            event::EXPLORER,
            event::RUN,
            event::SETTINGS,
            event::SYSTEM_MENU,
            event::TASK_VIEW,
            event::SNIP,
            event::SEARCH,
            event::CONTROL_CENTRE,
            event::NOTIFICATIONS,
            event::TASK_MANAGER,
            event::OPEN_ALL_FWD,
            event::OPEN_ALL_BACK,
            event::OPEN_APP_FWD,
            event::OPEN_APP_BACK,
            event::CHOOSE,
        ] {
            assert!(event::needs_foreground(ev), "expected needs_foreground for {}", ev as char);
        }
        for ev in [
            event::DESKTOP,
            event::STEP_FWD,
            event::STEP_BACK,
            event::MOVE_LEFT,
            event::MOVE_RIGHT,
            event::MOVE_UP,
            event::MOVE_DOWN,
            event::CANCEL,
            event::CLOSE,
            event::LOST,
            event::GIVE_UP,
            0,
        ] {
            assert!(!event::needs_foreground(ev), "expected !needs_foreground for {ev}");
        }
    }

    #[test]
    fn reinstall_limiter_enforces_gap_window_cap_cooldown_and_zero_timestamp() {
        let mut l = ReinstallLimiter::new();
        // t = 0 is a valid timestamp (not an empty sentinel), and < 2000 ms afterwards is deferred.
        assert_eq!(l.try_reinstall(0), ReinstallDecision::Allow);
        assert_eq!(l.try_reinstall(0), ReinstallDecision::Deferred);
        assert_eq!(l.try_reinstall(REINSTALL_MIN_GAP_MS - 1), ReinstallDecision::Deferred);

        // Total 5 reinstalls within 60 s are allowed.
        for i in 1..MAX_REINSTALLS {
            assert_eq!(l.try_reinstall((i as u64) * REINSTALL_MIN_GAP_MS), ReinstallDecision::Allow, "reinstall #{i}");
        }

        // Min-gap still defers if called < 2 s after the 5th reinstall, then 6th within 60 s gives up and starts 300 s cooldown.
        let fifth = ((MAX_REINSTALLS - 1) as u64) * REINSTALL_MIN_GAP_MS;
        assert_eq!(l.try_reinstall(fifth + 500), ReinstallDecision::Deferred);
        let give_up_at = fifth + REINSTALL_MIN_GAP_MS;
        assert_eq!(l.try_reinstall(give_up_at), ReinstallDecision::GiveUp);
        assert!(l.in_cooldown(give_up_at));
        assert!(l.in_cooldown(give_up_at + GIVE_UP_COOLDOWN_MS - 1));
        assert_eq!(l.try_reinstall(give_up_at + GIVE_UP_COOLDOWN_MS - 1), ReinstallDecision::GiveUp);

        // Recovery after 300 s cooldown expires.
        let after = give_up_at + GIVE_UP_COOLDOWN_MS;
        assert!(!l.in_cooldown(after));
        assert_eq!(l.try_reinstall(after), ReinstallDecision::Allow);

        // Sliding window expiry: entries older than 60_000 ms are pruned so steady slow drops never trigger GiveUp.
        let mut slow = ReinstallLimiter::new();
        for i in 0..(MAX_REINSTALLS * 2) {
            assert_eq!(slow.try_reinstall((i as u64) * 15_000), ReinstallDecision::Allow, "slow #{i}");
        }
    }

    #[test]
    fn shortcuts_swallowed_by_later_hook_pass_untouched_and_recover_immediately() {
        // When a later WH_KEYBOARD_LL hook (such as Deskflow/Input Leap/Mouse Without Borders or a key remapper)
        // swallows modifier key-downs before Windows updates `gafAsyncKeyState`, `probe` returns false and
        // `LLKHF_ALTDOWN` stays clear regardless of foreground window or cursor state. Bare Win taps (LWin and
        // RWin), Win+D, Win+Shift+S, Alt+Tab, and Ctrl+Shift+Esc must all pass untouched with zero masks, and the
        // very next local press must work immediately.
        let mut s = ElevatedKeyState::seeded(Mods::default());
        let w = flags::WIN_TAP | flags::COMBOS | flags::SNIP | flags::TASK_MANAGER | flags::ALT_TAB;

        // Bare LWin and RWin taps whose down was swallowed by a later hook pass both edges cleanly.
        for vk in [VK_LWIN, VK_RWIN] {
            assert_eq!(s.on_event(ev(vk, true), w, |_| false), KeyOutcome::default());
            assert_eq!(s.on_event(ev(vk, false), w, |_| false), KeyOutcome::default());
            assert!(!s.any_win_down());
        }

        // Win+D and Win+Shift+S pass untouched when later hook swallowed Win / Shift downs.
        assert_eq!(s.on_event(ev(VK_LWIN, true), w, |_| false), KeyOutcome::default());
        assert_eq!(s.on_event(ev(VK_D, true), w, |_| false), KeyOutcome::default());
        assert_eq!(s.on_event(ev(VK_D, false), w, |_| false), KeyOutcome::default());
        assert_eq!(s.on_event(ev(VK_LWIN, false), w, |_| false), KeyOutcome::default());

        assert_eq!(s.on_event(ev(VK_LWIN, true), w, |_| false), KeyOutcome::default());
        assert_eq!(s.on_event(ev(VK_LSHIFT, true), w, |_| false), KeyOutcome::default());
        assert_eq!(s.on_event(ev(VK_S, true), w, |_| false), KeyOutcome::default());
        assert_eq!(s.on_event(ev(VK_S, false), w, |_| false), KeyOutcome::default());
        assert_eq!(s.on_event(ev(VK_LSHIFT, false), w, |_| false), KeyOutcome::default());
        assert_eq!(s.on_event(ev(VK_LWIN, false), w, |_| false), KeyOutcome::default());

        // Alt+Tab passes untouched when later hook swallowed Alt down (`alt_down == false`).
        assert_eq!(s.on_event(ev(VK_LMENU, true), w, |_| false), KeyOutcome::default());
        assert_eq!(s.on_event(ev(VK_TAB, true), w, |_| false), KeyOutcome::default());
        assert_eq!(s.on_event(ev(VK_TAB, false), w, |_| false), KeyOutcome::default());
        assert_eq!(s.on_event(ev(VK_LMENU, false), w, |_| false), KeyOutcome::default());

        // Ctrl+Shift+Esc passes untouched when later hook swallowed Ctrl/Shift downs.
        assert_eq!(s.on_event(ev(VK_LCONTROL, true), w, |_| false), KeyOutcome::default());
        assert_eq!(s.on_event(ev(VK_LSHIFT, true), w, |_| false), KeyOutcome::default());
        assert_eq!(s.on_event(ev(VK_ESCAPE, true), w, |_| false), KeyOutcome::default());
        assert_eq!(s.on_event(ev(VK_ESCAPE, false), w, |_| false), KeyOutcome::default());
        assert_eq!(s.on_event(ev(VK_LSHIFT, false), w, |_| false), KeyOutcome::default());
        assert_eq!(s.on_event(ev(VK_LCONTROL, false), w, |_| false), KeyOutcome::default());

        // Returning locally: bare LWin/RWin taps and Win+D work immediately on the very next press.
        for vk in [VK_LWIN, VK_RWIN] {
            assert_eq!(s.on_event(ev(vk, true), w, |_| false), KeyOutcome::default());
            assert_eq!(
                s.on_event(ev(vk, false), w, |k| k == vk),
                KeyOutcome { swallow: true, tap_mask_vk: vk as u16, emit: event::START_TAP, ..KeyOutcome::default() }
            );
            s.finish_tap(vk as u16);
        }
        assert_eq!(s.on_event(ev(VK_LWIN, true), w, |_| false), KeyOutcome::default());
        assert_eq!(
            s.on_event(ev(VK_D, true), w, |vk| vk == VK_LWIN),
            KeyOutcome { swallow: true, send_mask: true, emit: event::DESKTOP, ..KeyOutcome::default() }
        );
    }
}
