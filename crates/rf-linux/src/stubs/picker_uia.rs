#![allow(non_upper_case_globals)]

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerUiaCmd {
    SetName(String),
    Accept,
    Cancel,
}

#[derive(Debug, Clone)]
pub struct PickerUiaConfig {
    pub title: String,
    pub edit_label: String,
    pub ok_label: String,
    pub cancel_label: String,
    pub initial_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerPart {
    Name,
    Accept,
    Cancel,
}

pub struct PickerUiaHandle {
    _private: (),
}

impl PickerUiaHandle {
    pub fn set_name(&self, _name: &str) {}

    pub fn set_bounds(&self, _part: PickerPart, _rect: (i32, i32, i32, i32)) {}
}

pub fn attach(_hwnd: isize, _cfg: PickerUiaConfig, _on_cmd: impl Fn(PickerUiaCmd) + Send + Sync + 'static) -> Option<PickerUiaHandle> {
    None
}
