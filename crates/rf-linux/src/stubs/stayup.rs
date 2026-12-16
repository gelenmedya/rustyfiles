use std::collections::HashMap;

pub const MOST: u32 = 12;
pub const WINDOW_MS: u64 = 10_000;

const WM_SIZE: u32 = 0x0005;
const WM_SYSCOMMAND: u32 = 0x0112;
const SIZE_MINIMIZED: usize = 1;
const SC_MINIMIZE: usize = 0xF020;

pub fn was_minimized(msg: u32, wp: usize) -> bool {
    msg == WM_SIZE && wp == SIZE_MINIMIZED
}

pub fn is_minimize_command(msg: u32, wp: usize) -> bool {
    msg == WM_SYSCOMMAND && (wp & 0xFFF0) == SC_MINIMIZE
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Budget {
    since: u64,
    count: u32,
}

impl Budget {
    pub fn allow(&mut self, now: u64) -> bool {
        if now.saturating_sub(self.since) >= WINDOW_MS {
            *self = Budget { since: now, count: 0 };
        }
        if self.count >= MOST {
            return false;
        }
        self.count += 1;
        true
    }
}

static BUDGETS: std::sync::Mutex<Option<HashMap<isize, Budget>>> = std::sync::Mutex::new(None);

pub fn bring_back(hwnd: isize) -> bool {
    let mut g = BUDGETS.lock().unwrap_or_else(|p| p.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    map.entry(hwnd).or_default().allow(0);
    false
}

pub fn forget(hwnd: isize) {
    if let Some(map) = BUDGETS.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
        map.remove(&hwnd);
    }
}
