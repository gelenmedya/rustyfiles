//! Linux stand-in for the administrator helper crate (`rf-elevate`): the switch is off and the
//! helper cannot be reached.
#![cfg(target_os = "linux")]
#![allow(dead_code, unused_variables)]

use std::sync::atomic::AtomicBool;

pub const HELPER_VERSION: u32 = 6;
pub const EXE_NAME: &str = "rustyfiles-elevated";

pub mod exit {
    pub const OK: u32 = 0;
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShortcutDetails {
    pub target: String,
    pub args: String,
    pub working_dir: String,
    pub comment: String,
    pub show: i32,
    pub hotkey: u16,
    pub icon: String,
    pub icon_index: i32,
    pub run_as_admin: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutSave {
    pub path: String,
    pub details: ShortcutDetails,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Version,
    Mft(char),
    Shortcut(ShortcutSave),
    DeleteShared(Vec<String>),
    UsbStop(char),
    UsbResume(String),
}

pub fn parse_version_answer(s: &str) -> Option<(u32, bool)> {
    let mut it = s.split_whitespace();
    let v = it.next()?.parse().ok()?;
    let e = match it.next()? {
        "elevated" => true,
        "limited" => false,
        _ => return None,
    };
    if it.next().is_some() {
        return None;
    }
    Some((v, e))
}

pub mod win {
    use super::*;
    use std::path::Path;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum PromptResult {
        Ran(u32),
        Declined,
        NotStarted,
    }

    #[derive(Debug)]
    pub enum CallError {
        Unavailable,
    }

    #[derive(Debug)]
    pub enum MftError {
        Unavailable,
    }

    pub struct WireLink<'a> {
        pub record: u32,
        pub parent: u32,
        pub dir: bool,
        pub size: u64,
        pub name: &'a str,
    }

    pub fn call(_req: &Request) -> Result<String, CallError> {
        Err(CallError::Unavailable)
    }

    pub fn user_sid() -> Option<String> {
        None
    }

    pub fn task_exists(_sid: &str) -> bool {
        false
    }

    pub fn run_elevated(_helper: &Path, _args: &str) -> PromptResult {
        PromptResult::NotStarted
    }

    pub fn call_mft(
        _letter: char,
        _cancel: &AtomicBool,
        _on_link: impl FnMut(&WireLink<'_>),
        _progress: impl FnMut(u64),
    ) -> Result<u64, MftError> {
        Err(MftError::Unavailable)
    }
}
