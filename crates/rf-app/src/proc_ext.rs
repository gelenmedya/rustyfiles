//! Windows process-creation flags and raw arguments on a `Command`: on Windows the real
//! `creation_flags`/`raw_arg`, elsewhere no-ops/plain arguments so the shared code that builds
//! helper processes compiles on Linux.

use std::ffi::OsStr;

pub(crate) trait CommandExt {
    fn creation_flags(&mut self, flags: u32) -> &mut Self;
    fn raw_arg<S: AsRef<OsStr>>(&mut self, text_to_append_as_is: S) -> &mut Self;
}

impl CommandExt for std::process::Command {
    #[cfg(windows)]
    fn creation_flags(&mut self, flags: u32) -> &mut Self {
        std::os::windows::process::CommandExt::creation_flags(self, flags)
    }
    #[cfg(not(windows))]
    fn creation_flags(&mut self, _flags: u32) -> &mut Self {
        self
    }
    #[cfg(windows)]
    fn raw_arg<S: AsRef<OsStr>>(&mut self, text_to_append_as_is: S) -> &mut Self {
        std::os::windows::process::CommandExt::raw_arg(self, text_to_append_as_is)
    }
    #[cfg(not(windows))]
    fn raw_arg<S: AsRef<OsStr>>(&mut self, text_to_append_as_is: S) -> &mut Self {
        self.arg(text_to_append_as_is)
    }
}
