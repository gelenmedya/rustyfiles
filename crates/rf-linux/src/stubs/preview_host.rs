use std::path::{Path, PathBuf};
use windows::Win32::Foundation::RECT;

#[derive(Debug, Clone, Copy, Default)]
pub struct Colors { pub background: u32, pub text: u32 }

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct MediaState {
    pub playing: bool,
    pub position: f64,
    pub duration: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaEvent { Playing(bool), DoubleClick }

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandlerLookup {
    Found(u32),
    None,
    EmptyKey { ext: String },
    Unregistered { ext: String, clsid: String },
}

pub fn handler_for(_path: &Path) -> Option<u32> { None }
pub fn lookup_handler(_path: &Path) -> HandlerLookup { HandlerLookup::None }
pub fn is_playable(_path: &Path) -> bool { false }
pub fn mf_decodes(_codec: &str) -> bool { false }
pub fn stopped_answering(_path: &Path) -> bool { false }
pub fn begin_show(_owner: isize) -> u64 { 0 }
pub fn show(_owner: isize, _path: &Path, _rect: RECT, _colors: &Colors) -> bool { false }
pub fn show_gen(_epoch: u64, _owner: isize, _path: &Path, _rect: RECT, _colors: &Colors) -> bool { false }
pub fn reposition(_rect: RECT) {}
pub fn hide() {}
pub fn set_holes(_holes: Vec<RECT>) {}
pub fn host_exists() -> bool { false }
pub fn release_paths(_paths: &[PathBuf], _limit: std::time::Duration) -> bool { true }
pub fn detach_for_hide() {}
pub fn detach_from(_owner: isize) {}
pub fn owner_closed(_owner: isize) {}
pub fn set_media_events(_cb: impl Fn(MediaEvent) + Send + 'static) {}
pub fn media_play(_owner: isize, _path: &Path, _rect: Option<RECT>) {}
pub fn media_play_from(_owner: isize, _path: &Path, _rect: Option<RECT>, _from: Option<f64>) {}
pub fn media_pause() {}
pub fn media_toggle() -> Option<bool> { None }
pub fn media_seek(_fraction: f64) {}
pub fn media_reposition(_rect: RECT) {}
pub fn media_state() -> Option<MediaState> { None }
