//! Window-specific thumbnail buttons sent to the dock's taskband. Linux has no taskband host;
//! the types stay for the preview's API, with no buttons and clicks that do nothing.

use super::winops::WinRef;
use crate::trayhost::IconBitmap;
use std::sync::Arc;

#[derive(Clone, PartialEq, Eq, Default)]
pub struct Button {
    pub id: u32,
    pub icon: Option<Arc<IconBitmap>>,
    pub tip: String,
    flags: u32,
}

impl Button {
    pub fn enabled(&self) -> bool {
        self.flags & (1 | 8 | 16) == 0
    }
    pub fn dismiss(&self) -> bool {
        self.flags & 2 != 0
    }
}

pub fn enabled() -> bool {
    false
}
pub fn set_enabled(_on: bool) {}
pub fn clear() {}
pub fn receive(_hwnd: isize, _add: bool, _data: &[u8], _icon: impl FnMut(isize) -> Option<IconBitmap>) {}
pub fn buttons(_win: WinRef) -> Vec<Button> {
    Vec::new()
}
pub fn click(_win: WinRef, _button: &Button) -> bool {
    false
}
