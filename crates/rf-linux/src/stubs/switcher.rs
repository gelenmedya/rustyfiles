//! Linux stubs for the Windows window-switcher helpers.

pub mod activate {
    pub trait ActivateOps {
        fn exists(&mut self, hwnd: isize) -> bool;
        fn is_minimized(&mut self, hwnd: isize) -> bool;
        fn is_cloaked(&mut self, hwnd: isize) -> bool;
        fn restore(&mut self, hwnd: isize) -> bool;
        fn switch_to(&mut self, hwnd: isize);
        fn sleep_ms(&mut self, ms: u64);
        fn set_foreground(&mut self, hwnd: isize) -> bool;
        fn foreground_root(&mut self) -> isize;
        fn root_of(&mut self, hwnd: isize) -> isize;
        fn raise_attached(&mut self, hwnd: isize);
        fn flash(&mut self, hwnd: isize);
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Outcome {
        Done,
        Gone,
        Flashed,
    }

    pub fn activate(_ops: &mut dyn ActivateOps, _hwnd: isize) -> Outcome {
        Outcome::Gone
    }

    pub struct Win32Ops;

    impl ActivateOps for Win32Ops {
        fn exists(&mut self, _hwnd: isize) -> bool {
            false
        }

        fn is_minimized(&mut self, _hwnd: isize) -> bool {
            false
        }

        fn is_cloaked(&mut self, _hwnd: isize) -> bool {
            false
        }

        fn restore(&mut self, _hwnd: isize) -> bool {
            false
        }

        fn switch_to(&mut self, _hwnd: isize) {}

        fn sleep_ms(&mut self, _ms: u64) {}

        fn set_foreground(&mut self, _hwnd: isize) -> bool {
            false
        }

        fn foreground_root(&mut self) -> isize {
            0
        }

        fn root_of(&mut self, _hwnd: isize) -> isize {
            0
        }

        fn raise_attached(&mut self, _hwnd: isize) {}

        fn flash(&mut self, _hwnd: isize) {}
    }
}

pub mod chord {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Key {
        Tab,
        Grave,
        Left,
        Right,
        Up,
        Down,
        Enter,
        Escape,
        Close,
        Alt,
        Other,
    }

    impl Key {
        const fn bit(self) -> u16 {
            1 << (self as u16)
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct KeyInput {
        pub key: Key,
        pub down: bool,
        pub shift: bool,
        pub alt: bool,
        pub injected: bool,
    }

    impl KeyInput {
        pub const fn down(key: Key) -> KeyInput {
            KeyInput { key, down: true, shift: false, alt: false, injected: false }
        }
        pub const fn up(key: Key) -> KeyInput {
            KeyInput { key, down: false, shift: false, alt: false, injected: false }
        }
        pub const fn with_alt(mut self) -> KeyInput {
            self.alt = true;
            self
        }
        pub const fn with_shift(mut self) -> KeyInput {
            self.shift = true;
            self
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Scope {
        AllWindows,
        ThisApp,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Dir {
        Left,
        Right,
        Up,
        Down,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Effect {
        Open { scope: Scope, backwards: bool },
        Step { backwards: bool },
        Move(Dir),
        Choose,
        Cancel,
        Close,
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Reaction {
        pub swallow: bool,
        pub effect: Option<Effect>,
        pub mask_alt: bool,
    }

    impl Reaction {
        const NOTHING: Reaction = Reaction { swallow: false, effect: None, mask_alt: false };
        fn swallowed(effect: Effect) -> Reaction {
            Reaction { swallow: true, effect: Some(effect), mask_alt: false }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum State {
        Closed,
        Open { held: bool },
    }

    #[derive(Clone, Copy, Debug)]
    pub struct Chord {
        state: State,
        swallowed: u16,
        tainted: bool,
    }

    impl Default for Chord {
        fn default() -> Self {
            Chord::new()
        }
    }

    impl Chord {
        pub fn new() -> Chord {
            Chord { state: State::Closed, swallowed: 0, tainted: false }
        }

        pub fn is_open(&self) -> bool {
            matches!(self.state, State::Open { .. })
        }

        pub fn open_by_command(&mut self) {
            self.state = State::Open { held: false };
        }

        pub fn closed_elsewhere(&mut self) {
            self.state = State::Closed;
        }

        pub fn is_open_held(&self) -> bool {
            matches!(self.state, State::Open { held: true })
        }

        pub fn holds(&self, key: Key) -> bool {
            self.swallowed & key.bit() != 0
        }

        fn swallow_down(&mut self, key: Key, alt: bool) {
            self.swallowed |= key.bit();
            if alt {
                self.tainted = true;
            }
        }

        pub fn feed(&mut self, k: KeyInput) -> Reaction {
            if k.injected {
                return Reaction::NOTHING;
            }
            if !k.down {
                if k.key == Key::Alt {
                    let mask = std::mem::take(&mut self.tainted);
                    let choose = matches!(self.state, State::Open { held: true });
                    if choose {
                        self.state = State::Closed;
                    }
                    return Reaction { swallow: false, effect: choose.then_some(Effect::Choose), mask_alt: mask };
                }
                if self.swallowed & k.key.bit() != 0 {
                    self.swallowed &= !k.key.bit();
                    return Reaction { swallow: true, ..Reaction::NOTHING };
                }
                return Reaction::NOTHING;
            }
            match self.state {
                State::Closed => {
                    let scope = match k.key {
                        Key::Tab if k.alt => Scope::AllWindows,
                        Key::Grave if k.alt => Scope::ThisApp,
                        _ => return Reaction::NOTHING,
                    };
                    self.state = State::Open { held: true };
                    self.swallow_down(k.key, true);
                    Reaction::swallowed(Effect::Open { scope, backwards: k.shift })
                }
                State::Open { .. } => {
                    let effect = match k.key {
                        Key::Tab | Key::Grave => Effect::Step { backwards: k.shift },
                        Key::Left => Effect::Move(Dir::Left),
                        Key::Right => Effect::Move(Dir::Right),
                        Key::Up => Effect::Move(Dir::Up),
                        Key::Down => Effect::Move(Dir::Down),
                        Key::Enter => Effect::Choose,
                        Key::Escape => Effect::Cancel,
                        Key::Close => Effect::Close,
                        Key::Alt | Key::Other => return Reaction::NOTHING,
                    };
                    self.swallow_down(k.key, k.alt);
                    if matches!(effect, Effect::Choose | Effect::Cancel) {
                        self.state = State::Closed;
                    }
                    Reaction::swallowed(effect)
                }
            }
        }
    }
}

pub mod hook {
    use std::sync::Arc;

    use super::chord::{Chord, Key, KeyInput, Reaction};

    pub type OnKey = Box<dyn FnMut(KeyInput) -> bool + Send>;
    pub type OnRaw = Box<dyn FnMut(&RawKey) -> bool + Send>;

    pub trait KeyFeed {
        fn start(&mut self, mut on_key: OnKey) -> anyhow::Result<()> {
            self.start_raw(Box::new(move |k| on_key(translate(k.vk, k.scan, k.flags, k.down, k.mods))))
        }
        fn start_raw(&mut self, on_raw: OnRaw) -> anyhow::Result<()>;
        fn stop(&mut self);
        fn running(&self) -> bool;
    }

    pub fn chord_callback(chord: Arc<parking_lot::Mutex<Chord>>, on_reaction: impl Fn(Reaction) + Send + 'static) -> OnKey {
        Box::new(move |k| {
            let r: Reaction = chord.lock().feed(k);
            if r.effect.is_some() || r.mask_alt {
                on_reaction(r);
            }
            r.swallow
        })
    }

    pub const VK_TAB: u32 = 0x09;
    pub const VK_RETURN: u32 = 0x0D;
    pub const VK_SHIFT: u32 = 0x10;
    pub const VK_CONTROL: u32 = 0x11;
    pub const VK_LSHIFT: u32 = 0xA0;
    pub const VK_RSHIFT: u32 = 0xA1;
    pub const VK_LCONTROL: u32 = 0xA2;
    pub const VK_RCONTROL: u32 = 0xA3;
    pub const VK_MENU: u32 = 0x12;
    pub const VK_ESCAPE: u32 = 0x1B;
    pub const VK_DELETE: u32 = 0x2E;
    pub const VK_W: u32 = 0x57;
    pub const VK_LEFT: u32 = 0x25;
    pub const VK_UP: u32 = 0x26;
    pub const VK_RIGHT: u32 = 0x27;
    pub const VK_DOWN: u32 = 0x28;
    pub const VK_LMENU: u32 = 0xA4;
    pub const VK_RMENU: u32 = 0xA5;
    pub const SCAN_ABOVE_TAB: u32 = 0x29;
    pub const LLKHF_ALTDOWN: u32 = 0x20;
    pub const LLKHF_INJECTED: u32 = 0x10;

    pub fn key_of(vk: u32, scan: u32) -> Key {
        match vk {
            _ if scan == SCAN_ABOVE_TAB && !is_modifier(vk) => Key::Grave,
            VK_TAB => Key::Tab,
            VK_LEFT => Key::Left,
            VK_RIGHT => Key::Right,
            VK_UP => Key::Up,
            VK_DOWN => Key::Down,
            VK_RETURN => Key::Enter,
            VK_ESCAPE => Key::Escape,
            VK_DELETE | VK_W => Key::Close,
            VK_MENU | VK_LMENU | VK_RMENU => Key::Alt,
            _ => Key::Other,
        }
    }

    fn is_modifier(vk: u32) -> bool {
        matches!(vk, VK_SHIFT | VK_LSHIFT | VK_RSHIFT | VK_CONTROL | VK_LCONTROL | VK_RCONTROL | VK_MENU | VK_LMENU | VK_RMENU)
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Mods {
        lshift: bool,
        rshift: bool,
        lctrl: bool,
        rctrl: bool,
    }

    impl Mods {
        pub fn seeded(lshift: bool, rshift: bool, lctrl: bool, rctrl: bool) -> Mods {
            Mods { lshift, rshift, lctrl, rctrl }
        }

        pub fn observe(&mut self, vk: u32, down: bool) {
            match vk {
                VK_LSHIFT | VK_SHIFT => self.lshift = down,
                VK_RSHIFT => self.rshift = down,
                VK_LCONTROL | VK_CONTROL => self.lctrl = down,
                VK_RCONTROL => self.rctrl = down,
                _ => {}
            }
        }

        pub fn shift(&self) -> bool {
            self.lshift || self.rshift
        }

        pub fn ctrl(&self) -> bool {
            self.lctrl || self.rctrl
        }
    }

    pub fn translate(vk: u32, scan: u32, flags: u32, down: bool, mods: Mods) -> KeyInput {
        let key = match key_of(vk, scan) {
            Key::Alt => Key::Alt,
            _ if down && mods.ctrl() => Key::Other,
            k => k,
        };
        KeyInput { key, down, shift: mods.shift(), alt: flags & LLKHF_ALTDOWN != 0, injected: flags & LLKHF_INJECTED != 0 }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct RawKey {
        pub vk: u32,
        pub scan: u32,
        pub flags: u32,
        pub down: bool,
        pub mods: Mods,
    }

    impl RawKey {
        pub const fn injected(&self) -> bool {
            self.flags & LLKHF_INJECTED != 0
        }
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct RawTracker {
        mods: Mods,
    }

    impl RawTracker {
        pub const fn seeded(mods: Mods) -> RawTracker {
            RawTracker { mods }
        }

        pub fn observe(&mut self, vk: u32, scan: u32, flags: u32, down: bool) -> RawKey {
            self.mods.observe(vk, down);
            RawKey { vk, scan, flags, down, mods: self.mods }
        }
    }

    pub struct LowLevelHook {
        thread: Option<std::thread::JoinHandle<()>>,
        thread_id: u32,
        running: bool,
    }

    impl LowLevelHook {
        pub fn new() -> LowLevelHook {
            LowLevelHook { thread: None, thread_id: 0, running: false }
        }
    }

    impl Default for LowLevelHook {
        fn default() -> Self {
            LowLevelHook::new()
        }
    }

    impl KeyFeed for LowLevelHook {
        fn start_raw(&mut self, _on_raw: OnRaw) -> anyhow::Result<()> {
            self.running = true;
            Ok(())
        }

        fn stop(&mut self) {
            self.running = false;
            self.thread_id = 0;
        }

        fn running(&self) -> bool {
            self.running
        }
    }

    impl Drop for LowLevelHook {
        fn drop(&mut self) {
            self.stop();
        }
    }

    pub struct CanaryHook {
        thread: Option<std::thread::JoinHandle<()>>,
        thread_id: u32,
        events: std::sync::Arc<std::sync::atomic::AtomicU64>,
        running: bool,
    }

    impl CanaryHook {
        pub fn new() -> CanaryHook {
            CanaryHook { thread: None, thread_id: 0, events: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)), running: false }
        }

        pub fn start(&mut self) -> anyhow::Result<()> {
            self.running = true;
            Ok(())
        }

        pub fn stop(&mut self) {
            self.running = false;
            self.thread_id = 0;
        }

        pub fn events(&self) -> u64 {
            self.events.load(std::sync::atomic::Ordering::Relaxed)
        }
    }

    impl Default for CanaryHook {
        fn default() -> Self {
            CanaryHook::new()
        }
    }

    impl crate::winkey::service::Canary for CanaryHook {
        fn start(&mut self) -> anyhow::Result<()> {
            CanaryHook::start(self)
        }
        fn stop(&mut self) {
            CanaryHook::stop(self)
        }
        fn events(&self) -> u64 {
            CanaryHook::events(self)
        }
    }

    impl Drop for CanaryHook {
        fn drop(&mut self) {
            self.stop();
        }
    }

    #[derive(Default)]
    pub struct FakeFeed {
        on_key: Option<OnKey>,
        on_raw: Option<OnRaw>,
        tracker: RawTracker,
    }

    impl FakeFeed {
        pub fn push(&mut self, k: KeyInput) -> bool {
            self.on_key.as_mut().is_some_and(|f| f(k))
        }

        pub fn push_raw(&mut self, vk: u32, scan: u32, flags: u32, down: bool) -> bool {
            let raw = self.tracker.observe(vk, scan, flags, down);
            self.on_raw.as_mut().is_some_and(|f| f(&raw))
        }
    }

    impl KeyFeed for FakeFeed {
        fn start(&mut self, on_key: OnKey) -> anyhow::Result<()> {
            self.on_key = Some(on_key);
            Ok(())
        }
        fn start_raw(&mut self, on_raw: OnRaw) -> anyhow::Result<()> {
            self.on_raw = Some(on_raw);
            Ok(())
        }
        fn stop(&mut self) {
            self.on_key = None;
            self.on_raw = None;
        }
        fn running(&self) -> bool {
            self.on_key.is_some() || self.on_raw.is_some()
        }
    }

    pub fn hook_thread_priority() {}
}

pub mod layout {
    use crate::dock::layout::Rect;

    pub const CARD_W: f32 = 224.0;
    pub const CARD_H: f32 = 176.0;
    pub const INSET: f32 = 10.0;
    pub const THUMB_H: f32 = 124.0;
    pub const ROW_H: f32 = 24.0;
    pub const GAP: f32 = 12.0;
    pub const PAD: f32 = 24.0;
    pub const MAX_WIDTH_SHARE: f32 = 0.92;
    pub const MAX_HEIGHT_SHARE: f32 = 0.80;
    pub const MIN_FACTOR: f32 = 0.5;
    const FACTOR_STEP: f32 = 0.05;

    fn rect_xywh(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { left: x, top: y, right: x + w, bottom: y + h }
    }

    fn rect_w(r: &Rect) -> i32 {
        r.right - r.left
    }

    fn rect_h(r: &Rect) -> i32 {
        r.bottom - r.top
    }

    fn rect_contains(r: &Rect, x: i32, y: i32) -> bool {
        x >= r.left && x < r.right && y >= r.top && y < r.bottom
    }

    fn rect_eq(a: &Rect, b: &Rect) -> bool {
        a.left == b.left && a.top == b.top && a.right == b.right && a.bottom == b.bottom
    }

    fn px(logical: f32, scale: f32) -> i32 {
        (logical * scale).round() as i32
    }

    #[derive(Clone, Copy, Debug)]
    pub struct Layout {
        pub window: Rect,
        pub cols: usize,
        pub rows: usize,
        pub visible: usize,
        pub factor: f32,
        pub scale: f32,
        card_w: i32,
        card_h: i32,
        gap: i32,
        pad: i32,
        inset: i32,
        thumb_h: i32,
        row_h: i32,
        last_row: usize,
    }

    impl PartialEq for Layout {
        fn eq(&self, o: &Self) -> bool {
            rect_eq(&self.window, &o.window)
                && self.cols == o.cols
                && self.rows == o.rows
                && self.visible == o.visible
                && self.factor == o.factor
                && self.scale == o.scale
                && self.card_w == o.card_w
                && self.card_h == o.card_h
                && self.gap == o.gap
                && self.pad == o.pad
                && self.inset == o.inset
                && self.thumb_h == o.thumb_h
                && self.row_h == o.row_h
                && self.last_row == o.last_row
        }
    }

    fn columns_for(n: usize, avail_w: f32, card_w: f32) -> usize {
        let fit = (((avail_w + GAP) / (card_w + GAP)).floor() as usize).clamp(1, n.max(1));
        let rows = n.div_ceil(fit).max(1);
        n.div_ceil(rows).max(1)
    }

    pub fn plan(n: usize, work: Rect, scale: f32) -> Layout {
        let scale = if scale > 0.0 { scale } else { 1.0 };
        let n = n.max(1);
        let (work_w, work_h) = (rect_w(&work) as f32 / scale, rect_h(&work) as f32 / scale);
        let (max_w, max_h) = (work_w * MAX_WIDTH_SHARE, work_h * MAX_HEIGHT_SHARE);
        let avail_w = max_w - 2.0 * PAD;
        let mut factor = 1.0f32;
        let (mut cols, mut rows);
        loop {
            let cw = CARD_W * factor;
            cols = columns_for(n, avail_w, cw);
            rows = n.div_ceil(cols);
            let height = rows as f32 * CARD_H * factor + (rows - 1) as f32 * GAP + 2.0 * PAD;
            let width = cols as f32 * cw + (cols - 1) as f32 * GAP + 2.0 * PAD;
            if (height <= max_h && width <= max_w) || factor <= MIN_FACTOR + 1e-4 {
                break;
            }
            factor = (factor - FACTOR_STEP).max(MIN_FACTOR);
        }
        let card_w = px(CARD_W * factor, scale);
        let card_h = px(CARD_H * factor, scale);
        let (gap, pad) = (px(GAP, scale), px(PAD, scale));
        let mut visible = n;
        let height_of = |r: usize| r as f32 * CARD_H * factor + (r.saturating_sub(1)) as f32 * GAP + 2.0 * PAD;
        if height_of(rows) > max_h {
            let mut r = rows;
            while r > 1 && height_of(r) > max_h {
                r -= 1;
            }
            rows = r;
            visible = (rows * cols).min(n);
        }
        let last_row = visible - (rows - 1) * cols;
        let w = cols as i32 * card_w + (cols as i32 - 1) * gap + 2 * pad;
        let h = rows as i32 * card_h + (rows as i32 - 1) * gap + 2 * pad;
        let left = work.left + (rect_w(&work) - w) / 2;
        let top = work.top + (rect_h(&work) - h) / 2;
        Layout {
            window: rect_xywh(left, top, w, h),
            cols,
            rows,
            visible,
            factor,
            scale,
            card_w,
            card_h,
            gap,
            pad,
            inset: px(INSET * factor, scale),
            thumb_h: px(THUMB_H * factor, scale),
            row_h: px(ROW_H * factor, scale),
            last_row,
        }
    }

    impl Layout {
        pub fn card(&self, i: usize) -> Rect {
            let (row, col) = (i / self.cols, i % self.cols);
            let in_row = if row + 1 == self.rows { self.last_row } else { self.cols };
            let shift = (self.cols - in_row) as i32 * (self.card_w + self.gap) / 2;
            let x = self.pad + shift + col as i32 * (self.card_w + self.gap);
            let y = self.pad + row as i32 * (self.card_h + self.gap);
            rect_xywh(x, y, self.card_w, self.card_h)
        }

        pub fn picture(&self, i: usize) -> Rect {
            let c = self.card(i);
            let top = c.top + self.inset + self.row_h + px(6.0 * self.factor, self.scale);
            rect_xywh(c.left + self.inset, top, rect_w(&c) - 2 * self.inset, self.thumb_h)
        }

        pub fn label(&self, i: usize) -> Rect {
            let c = self.card(i);
            rect_xywh(c.left + self.inset, c.top + self.inset, rect_w(&c) - 2 * self.inset, self.row_h)
        }

        pub fn small_icon(&self) -> i32 {
            px(20.0 * self.factor, self.scale)
        }

        pub fn large_icon(&self) -> i32 {
            px(64.0 * self.factor, self.scale)
        }

        pub fn card_at(&self, x: i32, y: i32) -> Option<usize> {
            (0..self.visible).find(|&i| rect_contains(&self.card(i), x, y))
        }

        pub fn window_logical(&self) -> (f32, f32) {
            (rect_w(&self.window) as f32 / self.scale, rect_h(&self.window) as f32 / self.scale)
        }
    }

    pub fn fit_picture(src: (i32, i32), boxr: Rect) -> Rect {
        if src.0 <= 0 || src.1 <= 0 {
            return boxr;
        }
        let k = (rect_w(&boxr) as f32 / src.0 as f32).min(rect_h(&boxr) as f32 / src.1 as f32).min(1.0);
        let (w, h) = (((src.0 as f32 * k).round() as i32).max(1), ((src.1 as f32 * k).round() as i32).max(1));
        rect_xywh(boxr.left + (rect_w(&boxr) - w) / 2, boxr.top + (rect_h(&boxr) - h) / 2, w, h)
    }
}

pub mod mru {
    use std::sync::Mutex;

    use super::rules::WindowFacts;

    const KEPT: usize = 256;

    static RECENT: Mutex<Vec<isize>> = Mutex::new(Vec::new());

    pub fn used(hwnd: isize) {
        if hwnd == 0 {
            return;
        }
        let mut r = RECENT.lock().unwrap_or_else(|e| e.into_inner());
        record(&mut r, hwnd);
    }

    fn record(r: &mut Vec<isize>, hwnd: isize) {
        r.retain(|&h| h != hwnd);
        r.insert(0, hwnd);
        r.truncate(KEPT);
    }

    pub fn order(facts: Vec<WindowFacts>) -> Vec<WindowFacts> {
        let r = RECENT.lock().unwrap_or_else(|e| e.into_inner()).clone();
        sorted(facts, &r)
    }

    fn sorted(mut facts: Vec<WindowFacts>, recent: &[isize]) -> Vec<WindowFacts> {
        if recent.is_empty() {
            return facts;
        }
        let rank = |f: &WindowFacts| {
            let own = recent.iter().position(|&h| h == f.hwnd || (f.last_popup != 0 && h == f.last_popup));
            let root = if f.root_owner != 0 && f.root_owner != f.hwnd { recent.iter().position(|&h| h == f.root_owner) } else { None };
            match (own, root) {
                (Some(a), Some(b)) => a.min(b),
                (a, b) => a.or(b).unwrap_or(usize::MAX),
            }
        };
        facts.sort_by_key(|f| rank(f));
        facts
    }
}

pub mod rules {
    use std::collections::HashMap;

    pub const WS_EX_TOPMOST: u32 = 0x0000_0008;
    pub const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    pub const WS_EX_APPWINDOW: u32 = 0x0004_0000;
    pub const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
    pub const CLOAKED_APP: u32 = 1;
    pub const CLOAKED_SHELL: u32 = 2;
    pub const CLOAKED_INHERITED: u32 = 4;
    const SPECK: i32 = 8;

    pub fn is_speck(width: i32, height: i32) -> bool {
        (1..=SPECK).contains(&width) && (1..=SPECK).contains(&height)
    }

    const NEVER_CLASSES: &[&str] = &[
        "Progman",
        "WorkerW",
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
        "Windows.UI.Core.CoreWindow",
    ];

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct WindowFacts {
        pub hwnd: isize,
        pub visible: bool,
        pub ex_style: u32,
        pub root_owner: isize,
        pub last_popup: isize,
        pub cloak: u32,
        pub minimized: bool,
        pub title: String,
        pub class: String,
        pub width: i32,
        pub height: i32,
        pub pid: u32,
        pub shell_window: bool,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Desktop {
        Current,
        Other,
        Unknown,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Why {
        NotVisible,
        OurShellWindow,
        NeverListed,
        NoActivate,
        ZeroSize,
        NotTheLastPopup,
        CloakedByApp,
        Untitled,
        CloakedNotMinimized,
        DesktopUnknown,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Pre {
        Listed,
        NeedsDesktop,
        Skip(Why),
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Verdict {
        Listed,
        Suspended,
        OtherDesktop,
        Skip(Why),
    }

    #[derive(Clone, Copy, Debug, Default)]
    pub struct Options {
        pub other_desktops: bool,
    }

    fn is_tool(f: &WindowFacts) -> bool {
        f.ex_style & WS_EX_TOOLWINDOW != 0 && f.ex_style & WS_EX_APPWINDOW == 0
    }

    fn walk_visible(f: &WindowFacts) -> bool {
        f.visible && !is_tool(f) && f.cloak & CLOAKED_APP == 0
    }

    fn ends_on_itself(f: &WindowFacts, index: &HashMap<isize, &WindowFacts>) -> bool {
        let app = f.ex_style & WS_EX_APPWINDOW != 0;
        let start = if app || f.root_owner == 0 { f.hwnd } else { f.root_owner };
        let mut walk = start;
        let mut found = walk;
        for _ in 0..32 {
            let popup = match index.get(&walk) {
                Some(w) if w.last_popup != 0 => w.last_popup,
                _ => walk,
            };
            found = popup;
            if popup == walk {
                break;
            }
            if index.get(&popup).is_some_and(|p| walk_visible(p)) {
                break;
            }
            walk = popup;
        }
        let entry = if index.get(&found).is_some_and(|w| walk_visible(w)) { found } else { start };
        entry == f.hwnd
    }

    pub fn pre(f: &WindowFacts, index: &HashMap<isize, &WindowFacts>) -> Pre {
        if f.shell_window {
            return Pre::Skip(Why::OurShellWindow);
        }
        if !f.visible {
            return Pre::Skip(Why::NotVisible);
        }
        if NEVER_CLASSES.iter().any(|c| f.class.eq_ignore_ascii_case(c)) {
            return Pre::Skip(Why::NeverListed);
        }
        if f.ex_style & WS_EX_NOACTIVATE != 0 && f.ex_style & WS_EX_APPWINDOW == 0 {
            return Pre::Skip(Why::NoActivate);
        }
        if !f.minimized && (f.width <= 0 || f.height <= 0) {
            return Pre::Skip(Why::ZeroSize);
        }
        if !f.minimized && is_speck(f.width, f.height) {
            return Pre::Skip(Why::NeverListed);
        }
        if f.cloak & CLOAKED_APP != 0 {
            return Pre::Skip(Why::CloakedByApp);
        }
        if is_tool(f) || !ends_on_itself(f, index) {
            return Pre::Skip(if is_tool(f) { Why::NeverListed } else { Why::NotTheLastPopup });
        }
        if f.cloak & (CLOAKED_SHELL | CLOAKED_INHERITED) != 0 {
            if f.title.trim().is_empty() {
                return Pre::Skip(Why::Untitled);
            }
            return Pre::NeedsDesktop;
        }
        Pre::Listed
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Chosen {
        pub index: usize,
        pub suspended: bool,
        pub other_desktop: bool,
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Counts {
        pub windows_seen: usize,
        pub listed: usize,
        pub minimized: usize,
        pub suspended: usize,
        pub on_other_desktop: usize,
        pub cloaked_by_app: usize,
        pub desktop_unknown: usize,
        pub cloaked_not_minimized: usize,
    }

    pub fn needing_desktop(facts: &[WindowFacts]) -> Vec<isize> {
        let index: HashMap<isize, &WindowFacts> = facts.iter().map(|f| (f.hwnd, f)).collect();
        facts.iter().filter(|f| pre(f, &index) == Pre::NeedsDesktop).map(|f| f.hwnd).collect()
    }

    pub fn verdict(pre: Pre, desktop: Desktop, minimized: bool) -> Verdict {
        match pre {
            Pre::Listed => Verdict::Listed,
            Pre::Skip(w) => Verdict::Skip(w),
            Pre::NeedsDesktop => match desktop {
                Desktop::Current if minimized => Verdict::Suspended,
                Desktop::Current => Verdict::Skip(Why::CloakedNotMinimized),
                Desktop::Other => Verdict::OtherDesktop,
                Desktop::Unknown => Verdict::Skip(Why::DesktopUnknown),
            },
        }
    }

    pub fn select(facts: &[WindowFacts], desktops: &HashMap<isize, Desktop>, opts: Options) -> (Vec<Chosen>, Counts) {
        let index: HashMap<isize, &WindowFacts> = facts.iter().map(|f| (f.hwnd, f)).collect();
        let mut out = Vec::new();
        let mut counts = Counts { windows_seen: facts.len(), ..Counts::default() };
        for (i, f) in facts.iter().enumerate() {
            let p = pre(f, &index);
            let v = verdict(p, desktops.get(&f.hwnd).copied().unwrap_or(Desktop::Unknown), f.minimized);
            match v {
                Verdict::Listed => out.push(Chosen { index: i, suspended: false, other_desktop: false }),
                Verdict::Suspended => {
                    counts.suspended += 1;
                    out.push(Chosen { index: i, suspended: true, other_desktop: false });
                }
                Verdict::OtherDesktop => {
                    counts.on_other_desktop += 1;
                    if opts.other_desktops {
                        out.push(Chosen { index: i, suspended: true, other_desktop: true });
                    }
                }
                Verdict::Skip(Why::CloakedByApp) => counts.cloaked_by_app += 1,
                Verdict::Skip(Why::DesktopUnknown) => counts.desktop_unknown += 1,
                Verdict::Skip(Why::CloakedNotMinimized) => counts.cloaked_not_minimized += 1,
                Verdict::Skip(_) => {}
            }
        }
        out.sort_by_key(|c| facts[c.index].ex_style & WS_EX_TOPMOST != 0);
        counts.listed = out.len();
        counts.minimized = out.iter().filter(|c| facts[c.index].minimized).count();
        (out, counts)
    }

    pub fn promote_foreground(chosen: &mut [Chosen], facts: &[WindowFacts], foreground_root: isize) -> bool {
        if foreground_root == 0 {
            return false;
        }
        let pos = chosen.iter().position(|c| {
            let f = &facts[c.index];
            f.hwnd == foreground_root || f.root_owner == foreground_root
        });
        match pos {
            Some(p) => {
                if p > 0 {
                    chosen[..=p].rotate_right(1);
                }
                true
            }
            None => false,
        }
    }
}

pub mod select {
    use super::chord::Dir;
    use super::chord::Scope;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Selection {
        len: usize,
        cols: usize,
        index: usize,
    }

    impl Selection {
        pub fn opened(len: usize, cols: usize, backwards: bool) -> Selection {
            Selection::opened_from(len, cols, backwards, true)
        }

        pub fn opened_from(len: usize, cols: usize, backwards: bool, first_is_current: bool) -> Selection {
            let index = match (len, backwards) {
                (0 | 1, _) => 0,
                (n, true) => n - 1,
                (_, false) => usize::from(first_is_current),
            };
            Selection { len, cols: cols.max(1), index }
        }

        pub fn index(&self) -> Option<usize> {
            (self.len > 0).then_some(self.index)
        }

        pub fn len(&self) -> usize {
            self.len
        }

        pub fn is_empty(&self) -> bool {
            self.len == 0
        }

        pub fn set_cols(&mut self, cols: usize) {
            self.cols = cols.max(1);
        }

        pub fn set(&mut self, index: usize) {
            if index < self.len {
                self.index = index;
            }
        }

        pub fn step(&mut self, backwards: bool) {
            if self.len == 0 {
                return;
            }
            self.index = if backwards { (self.index + self.len - 1) % self.len } else { (self.index + 1) % self.len };
        }

        pub fn move_dir(&mut self, dir: Dir) {
            if self.len == 0 {
                return;
            }
            match dir {
                Dir::Left => self.step(true),
                Dir::Right => self.step(false),
                Dir::Down | Dir::Up => {
                    let cols = self.cols;
                    let rows = self.len.div_ceil(cols);
                    if rows < 2 {
                        return;
                    }
                    let (row, col) = (self.index / cols, self.index % cols);
                    let to_row = if dir == Dir::Down { (row + 1) % rows } else { (row + rows - 1) % rows };
                    self.index = (to_row * cols + col).min(self.len - 1);
                }
            }
        }

        pub fn chosen(&self) -> Option<usize> {
            self.index()
        }
    }

    pub fn keep_scope<T>(items: Vec<T>, scope: Scope, group_of: impl Fn(&T) -> String) -> Vec<T> {
        match scope {
            Scope::AllWindows => items,
            Scope::ThisApp => {
                let Some(front) = items.first().map(&group_of) else { return items };
                items.into_iter().filter(|i| group_of(i) == front).collect()
            }
        }
    }
}

pub mod session {
    use super::chord::{Effect, Scope};
    use super::layout::Layout;
    use super::select::{Selection, keep_scope};
    use super::SwitchItem;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Step {
        Nothing,
        Redraw,
        Choose(isize),
        Cancel,
        Close(isize, u32),
    }

    #[derive(Clone, Debug)]
    pub struct Session {
        items: Vec<SwitchItem>,
        selection: Selection,
        scope: Scope,
    }

    impl Session {
        pub fn open(all: Vec<SwitchItem>, scope: Scope, backwards: bool) -> Session {
            Session::open_from(all, scope, backwards, true)
        }

        pub fn open_from(all: Vec<SwitchItem>, scope: Scope, backwards: bool, first_is_current: bool) -> Session {
            let items = keep_scope(all, scope, |i| i.group.clone());
            let selection = Selection::opened_from(items.len(), 1, backwards, first_is_current);
            Session { items, selection, scope }
        }

        pub fn fit(&mut self, layout: &Layout) {
            let selected = self.selection.index();
            self.items.truncate(layout.visible.max(1));
            self.selection = Selection::opened(self.items.len(), layout.cols, false);
            if let Some(i) = selected {
                self.selection.set(i.min(self.items.len().saturating_sub(1)));
            }
        }

        pub fn items(&self) -> &[SwitchItem] {
            &self.items
        }

        pub fn scope(&self) -> Scope {
            self.scope
        }

        pub fn selected(&self) -> Option<usize> {
            self.selection.index()
        }

        pub fn is_empty(&self) -> bool {
            self.items.is_empty()
        }

        pub fn apply(&mut self, effect: Effect) -> Step {
            let before = self.selection.index();
            match effect {
                Effect::Open { .. } => return Step::Nothing,
                Effect::Step { backwards } => self.selection.step(backwards),
                Effect::Move(dir) => self.selection.move_dir(dir),
                Effect::Choose => {
                    return match self.selection.chosen() {
                        Some(i) => Step::Choose(self.items[i].hwnd),
                        None => Step::Cancel,
                    };
                }
                Effect::Cancel => return Step::Cancel,
                Effect::Close => {
                    return match self.selection.index().filter(|_| !self.items.is_empty()) {
                        Some(i) => self.close_at(i),
                        None => Step::Nothing,
                    };
                }
            }
            if self.selection.index() != before {
                Step::Redraw
            } else {
                Step::Nothing
            }
        }

        pub fn hover(&mut self, i: usize) -> Step {
            if self.selection.index() == Some(i) || i >= self.items.len() {
                return Step::Nothing;
            }
            self.selection.set(i);
            Step::Redraw
        }

        pub fn close_at(&mut self, i: usize) -> Step {
            if i >= self.items.len() {
                return Step::Nothing;
            }
            let selected = self.selection.index().map(|s| if s > i { s - 1 } else { s });
            let gone = self.items.remove(i);
            self.selection = Selection::opened(self.items.len(), 1, false);
            if let Some(s) = selected.filter(|_| !self.items.is_empty()) {
                self.selection.set(s.min(self.items.len() - 1));
            }
            Step::Close(gone.hwnd, gone.pid)
        }

        pub fn click(&mut self, i: usize) -> Step {
            match self.items.get(i) {
                Some(item) => Step::Choose(item.hwnd),
                None => Step::Nothing,
            }
        }
    }
}

pub mod source {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::time::Duration;

    use super::rules::{Desktop, WindowFacts};

    pub const DESKTOP_LIMIT: Duration = Duration::from_millis(400);

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComRoute {
        ShellThread,
        CallingThread,
    }

    pub fn mark_shell_window(_h: isize) {}

    pub fn unmark_shell_window(_h: isize) {}

    pub fn is_shell_window(_h: isize) -> bool {
        false
    }

    pub fn gather() -> Vec<WindowFacts> {
        Vec::new()
    }

    pub fn desktops(_hwnds: Vec<isize>, _route: ComRoute) -> HashMap<isize, Desktop> {
        HashMap::new()
    }

    pub fn monitor_at_cursor() -> Option<crate::dock::MonitorInfo> {
        None
    }

    pub fn app_process(_h: isize, _class: &str, frame_pid: u32) -> u32 {
        frame_pid
    }

    pub fn exe_of(_pid: u32) -> Option<PathBuf> {
        None
    }
}

pub mod thumbs {
    use crate::dock::layout::Rect;

    pub trait ThumbApi {
        fn register(&mut self, dest: isize, source: isize) -> anyhow::Result<isize>;
        fn source_size(&mut self, thumb: isize) -> Option<(i32, i32)>;
        fn place(&mut self, thumb: isize, rect: Rect) -> anyhow::Result<()>;
        fn unregister(&mut self, thumb: isize);
        fn window_size(&mut self, _source: isize) -> Option<(i32, i32)> {
            None
        }
    }

    pub fn usable_size(size: Option<(i32, i32)>, minimized: bool) -> Option<(i32, i32)> {
        let (w, h) = size?;
        if w <= 0 || h <= 0 || (minimized && (w < MIN_SOURCE || h < MIN_SOURCE)) {
            return None;
        }
        Some((w, h))
    }

    pub fn probe_size<A: ThumbApi>(api: &mut A, dest: isize, source: isize, minimized: bool) -> Option<(i32, i32)> {
        if source == 0 {
            return None;
        }
        let via_dwm = api.register(dest, source).ok().and_then(|t| {
            let size = api.source_size(t);
            api.unregister(t);
            size
        });
        usable_size(via_dwm.or_else(|| if minimized { None } else { api.window_size(source) }), minimized)
    }

    #[derive(Clone, Copy, Debug)]
    pub enum Picture {
        Live(Rect),
        Icon,
    }

    impl PartialEq for Picture {
        fn eq(&self, other: &Self) -> bool {
            match (self, other) {
                (Picture::Live(a), Picture::Live(b)) => {
                    a.left == b.left && a.top == b.top && a.right == b.right && a.bottom == b.bottom
                }
                (Picture::Icon, Picture::Icon) => true,
                _ => false,
            }
        }
    }

    impl Eq for Picture {}

    pub struct ThumbSet<A: ThumbApi> {
        api: A,
        dest: isize,
        origin: (i32, i32),
        registered: Vec<isize>,
    }

    pub const MIN_SOURCE: i32 = 64;

    impl<A: ThumbApi> ThumbSet<A> {
        pub fn new(api: A, dest: isize) -> ThumbSet<A> {
            ThumbSet { api, dest, origin: (0, 0), registered: Vec::new() }
        }

        pub fn with_origin(mut self, origin: (i32, i32)) -> ThumbSet<A> {
            self.origin = origin;
            self
        }

        pub fn show(&mut self, cards: &[(isize, bool, Rect)]) -> Vec<Picture> {
            let _ = (&self.api, self.dest, self.origin, &self.registered);
            vec![Picture::Icon; cards.len()]
        }

        pub fn count(&self) -> usize {
            self.registered.len()
        }

        pub fn clear(&mut self) {
            self.registered.clear();
        }
    }

    impl<A: ThumbApi> Drop for ThumbSet<A> {
        fn drop(&mut self) {
            self.clear();
        }
    }

    pub struct Dwm;

    impl ThumbApi for Dwm {
        fn register(&mut self, _dest: isize, _source: isize) -> anyhow::Result<isize> {
            anyhow::bail!("DWM thumbnails are not available on Linux")
        }

        fn source_size(&mut self, _thumb: isize) -> Option<(i32, i32)> {
            None
        }

        fn place(&mut self, _thumb: isize, _rect: Rect) -> anyhow::Result<()> {
            Ok(())
        }

        fn unregister(&mut self, _thumb: isize) {}

        fn window_size(&mut self, _source: isize) -> Option<(i32, i32)> {
            None
        }
    }
}

pub mod watch {
    use crate::dock::layout::Rect;

    #[derive(Clone, Copy, Debug)]
    pub struct Look {
        pub hwnd: isize,
        pub foreground: isize,
        pub been_front: bool,
        pub since_open_ms: u64,
        pub was_down: bool,
        pub down: bool,
        pub cursor: Option<(i32, i32)>,
        pub rect: Rect,
    }

    pub fn should_dismiss(look: &Look, hooked: bool) -> bool {
        should_dismiss_for(look, hooked, false)
    }

    pub fn should_dismiss_for(look: &Look, hooked: bool, held_by_menu: bool) -> bool {
        if held_by_menu {
            return false;
        }
        let outside = look.cursor.is_some_and(|c| {
            look.down && !look.was_down && !(c.0 >= look.rect.left && c.0 < look.rect.right && c.1 >= look.rect.top && c.1 < look.rect.bottom)
        });
        let lost = !hooked
            && look.foreground != 0
            && look.foreground != look.hwnd
            && (look.been_front || look.since_open_ms >= 1_200);
        outside || lost
    }
}

use std::path::PathBuf;
use std::time::Duration;

pub use rules::{Counts, Desktop, Options};
pub use source::{is_shell_window, mark_shell_window, monitor_at_cursor, unmark_shell_window, ComRoute};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwitchItem {
    pub hwnd: isize,
    pub title: String,
    pub pid: u32,
    pub exe: Option<PathBuf>,
    pub app_id: Option<String>,
    pub group: String,
    pub minimized: bool,
    pub suspended: bool,
    pub other_desktop: bool,
}

impl SwitchItem {
    pub fn no_live_picture(&self) -> bool {
        self.minimized || self.suspended || self.other_desktop
    }

    pub fn icon_chain(&self) -> Vec<crate::dock::IconSource> {
        Vec::new()
    }

    pub fn icon_key(&self, _side: u32) -> String {
        String::new()
    }

    pub fn icon_key_is_stable(&self) -> bool {
        false
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Timings {
    pub facts: Duration,
    pub desktops: Duration,
    pub items: Duration,
    pub total: Duration,
}

#[derive(Clone, Debug)]
pub struct Listing {
    pub items: Vec<SwitchItem>,
    pub front_listed: bool,
    pub counts: Counts,
    pub took: Timings,
}

pub fn list(_route: ComRoute, _opts: Options) -> Listing {
    Listing { items: Vec::new(), front_listed: false, counts: Counts::default(), took: Timings::default() }
}
