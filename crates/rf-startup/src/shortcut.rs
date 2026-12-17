//! Minimal `.lnk` shortcut reader via IShellLinkW + IPersistFile.

use std::path::Path;

use windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance, CoInitializeEx, IPersistFile, STGM_READ,
};
use windows::Win32::UI::Shell::{IShellLinkDataList, IShellLinkW, ShellLink};
use windows::core::{Interface, PCWSTR};

use crate::wide::{from_wide, wide};

/// SLDF_RUNAS_USER: the link asks to run elevated.
const SLDF_RUNAS_USER: u32 = 0x2000;
/// SLGP_RAWPATH: give the path with %env% variables unexpanded.
const SLGP_RAWPATH: u32 = 0x4;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ShortcutDetails {
    pub target: String,
    pub args: String,
    pub working_dir: String,
    pub show: i32,
    pub run_as_admin: bool,
}

/// Initializes an STA on the current thread (idempotent; errors ignored when already initialized).
pub(crate) fn ensure_com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    }
}

pub(crate) fn details(path: &Path) -> Result<ShortcutDetails, ()> {
    ensure_com();
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(|_| ())?;
        let file: IPersistFile = link.cast().map_err(|_| ())?;
        let w = wide(path);
        file.Load(PCWSTR(w.as_ptr()), STGM_READ).map_err(|_| ())?;

        let mut buf = vec![0u16; 32768];
        let mut fd = WIN32_FIND_DATAW::default();
        let _ = link.GetPath(&mut buf, &mut fd, SLGP_RAWPATH);
        let target = from_wide(&buf);
        buf.fill(0);
        let _ = link.GetArguments(&mut buf);
        let args = from_wide(&buf);
        buf.fill(0);
        let _ = link.GetWorkingDirectory(&mut buf);
        let working_dir = from_wide(&buf);
        let show = link.GetShowCmd().map(|s| s.0).unwrap_or(1);
        let run_as_admin = link.cast::<IShellLinkDataList>().and_then(|dl| dl.GetFlags()).is_ok_and(|f| f & SLDF_RUNAS_USER != 0);
        Ok(ShortcutDetails { target, args, working_dir, show, run_as_admin })
    }
}
