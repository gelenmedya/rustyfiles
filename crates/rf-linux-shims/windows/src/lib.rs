//! Linux stand-ins for the small part of the `windows` crate rf-app calls.
//!
//! Only the types and functions the file manager's shared code mentions compile here; nothing
//! reaches real Win32. Calls that would need Windows return "no answer"/failure so the callers
//! take their existing fallbacks.
#![cfg(target_os = "linux")]
#![allow(non_snake_case, non_upper_case_globals, dead_code, unused_variables, clippy::all)]

pub mod core {
    use std::ffi::c_void;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct PCWSTR(pub *const u16);
    impl PCWSTR {
        pub const fn null() -> Self {
            PCWSTR(std::ptr::null())
        }
        pub fn is_null(&self) -> bool {
            self.0.is_null()
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct PWSTR(pub *mut u16);
    impl PWSTR {
        /// The NUL-terminated string behind the pointer.
        pub fn as_wide(&self) -> &[u16] {
            if self.0.is_null() {
                return &[];
            }
            unsafe {
                let mut n = 0usize;
                while *self.0.add(n) != 0 {
                    n += 1;
                }
                std::slice::from_raw_parts(self.0, n)
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Error;
    impl std::fmt::Display for Error {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("not available on Linux")
        }
    }
    impl std::error::Error for Error {}

    pub type Result<T> = std::result::Result<T, Error>;

    pub trait Interface: Sized {
        fn as_raw(&self) -> *mut c_void;
        fn cast<T: Interface>(&self) -> Result<T> {
            Err(Error)
        }
    }

    /// UTF-16 with a trailing NUL, leaked for the life of the program (the `w!` macro).
    pub fn wide(s: &str) -> &'static [u16] {
        let v: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
        Box::leak(v.into_boxed_slice())
    }

    pub use crate::w;
}

#[macro_export]
macro_rules! w {
    ($s:literal) => {
        $crate::core::PCWSTR($crate::core::wide($s).as_ptr())
    };
}

pub mod Win32 {
    pub mod Foundation {
        use crate::core::Result;
        use std::ffi::c_void;

        #[repr(transparent)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub struct HWND(pub *mut c_void);
        impl HWND {
            pub fn is_invalid(&self) -> bool {
                self.0.is_null() || self.0 as isize == -1
            }
        }
        impl Default for HWND {
            fn default() -> Self {
                HWND(std::ptr::null_mut())
            }
        }

        #[repr(C)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
        pub struct RECT {
            pub left: i32,
            pub top: i32,
            pub right: i32,
            pub bottom: i32,
        }

        #[repr(C)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
        pub struct POINT {
            pub x: i32,
            pub y: i32,
        }

        #[repr(C)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
        pub struct FILETIME {
            pub dwLowDateTime: u32,
            pub dwHighDateTime: u32,
        }

        #[repr(transparent)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct HANDLE(pub *mut c_void);
        impl Default for HANDLE {
            fn default() -> Self {
                HANDLE(std::ptr::null_mut())
            }
        }

        #[repr(transparent)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct HLOCAL(pub *mut c_void);

        #[repr(transparent)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct HINSTANCE(pub *mut c_void);

        #[repr(transparent)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct HCURSOR(pub *mut c_void);

        #[repr(transparent)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
        pub struct LPARAM(pub isize);

        #[repr(transparent)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
        pub struct WPARAM(pub usize);

        #[repr(transparent)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
        pub struct LRESULT(pub isize);

        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
        pub struct BOOL(pub i32);
        impl BOOL {
            pub fn as_bool(self) -> bool {
                self.0 != 0
            }
        }

        pub const WAIT_OBJECT_0: u32 = 0;
        pub const WAIT_ABANDONED: u32 = 0x80;

        pub fn CloseHandle(_h: HANDLE) -> Result<()> {
            Ok(())
        }
        pub fn LocalFree(_h: Option<HLOCAL>) -> Option<HLOCAL> {
            None
        }
    }

    pub mod System {
        pub mod Threading {
            use super::super::Foundation::*;
            use crate::core::{PCWSTR, Result};
            use std::ffi::c_void;

            #[derive(Debug, Clone, Copy, PartialEq, Eq)]
            pub struct PROCESS_CREATION_FLAGS(pub u32);
            pub const BELOW_NORMAL_PRIORITY_CLASS: PROCESS_CREATION_FLAGS = PROCESS_CREATION_FLAGS(0x0000_4000);
            pub const PROCESS_MODE_BACKGROUND_BEGIN: PROCESS_CREATION_FLAGS = PROCESS_CREATION_FLAGS(0x0010_0000);
            pub const CREATE_NO_WINDOW: PROCESS_CREATION_FLAGS = PROCESS_CREATION_FLAGS(0x0800_0000);

            #[derive(Debug, Clone, Copy, PartialEq, Eq)]
            pub struct PROCESS_ACCESS_RIGHTS(pub u32);
            pub const PROCESS_SYNCHRONIZE: PROCESS_ACCESS_RIGHTS = PROCESS_ACCESS_RIGHTS(0x0010_0000);

            pub fn GetCurrentProcess() -> HANDLE {
                HANDLE(1 as *mut c_void)
            }
            pub fn GetCurrentProcessId() -> u32 {
                std::process::id()
            }
            pub fn GetCurrentThreadId() -> u32 {
                1
            }
            pub fn SetPriorityClass(_h: HANDLE, _class: PROCESS_CREATION_FLAGS) -> Result<()> {
                Ok(())
            }
            pub fn GetPriorityClass(_h: HANDLE) -> u32 {
                0x20
            }
            pub fn GetSystemTimes(
                _idle: Option<&mut FILETIME>,
                _kernel: Option<&mut FILETIME>,
                _user: Option<&mut FILETIME>,
            ) -> Result<()> {
                Ok(())
            }
            pub fn OpenProcess(_access: PROCESS_ACCESS_RIGHTS, _inherit: bool, _pid: u32) -> Result<HANDLE> {
                Ok(HANDLE(1 as *mut c_void))
            }
            pub fn WaitForSingleObject(_h: HANDLE, _ms: u32) -> u32 {
                WAIT_OBJECT_0
            }
            pub fn CreateMutexW(
                _attrs: Option<*mut c_void>,
                _initial: bool,
                _name: PCWSTR,
            ) -> Result<HANDLE> {
                Ok(HANDLE(1 as *mut c_void))
            }
            pub fn ReleaseMutex(_h: HANDLE) -> Result<()> {
                Ok(())
            }

            #[derive(Debug, Clone, Copy, PartialEq, Eq)]
            pub struct PROCESS_INFORMATION_CLASS(pub i32);
            pub const ProcessPowerThrottling: PROCESS_INFORMATION_CLASS = PROCESS_INFORMATION_CLASS(4);
            pub const PROCESS_POWER_THROTTLING_CURRENT_VERSION: u32 = 1;
            #[repr(C)]
            #[derive(Debug, Clone, Copy, Default)]
            pub struct PROCESS_POWER_THROTTLING_STATE {
                pub Version: u32,
                pub ControlMask: u32,
                pub StateMask: u32,
            }
            pub fn GetProcessInformation(
                _h: HANDLE,
                _class: PROCESS_INFORMATION_CLASS,
                _info: *mut c_void,
                _size: u32,
            ) -> Result<()> {
                Ok(())
            }
        }

        pub mod DataExchange {
            use std::ffi::c_void;

            #[repr(C)]
            #[derive(Debug, Clone, Copy)]
            pub struct COPYDATASTRUCT {
                pub dwData: usize,
                pub cbData: u32,
                pub lpData: *mut c_void,
            }
        }
    }

    pub mod UI {
        pub mod Input {
            pub mod KeyboardAndMouse {
                use crate::core::Result;

                #[derive(Debug, Clone, Copy, PartialEq, Eq)]
                pub struct VIRTUAL_KEY(pub u16);
                pub const VK_LBUTTON: VIRTUAL_KEY = VIRTUAL_KEY(0x01);
                pub const VK_RBUTTON: VIRTUAL_KEY = VIRTUAL_KEY(0x02);
                pub const VK_SHIFT: VIRTUAL_KEY = VIRTUAL_KEY(0x10);
                pub const VK_CONTROL: VIRTUAL_KEY = VIRTUAL_KEY(0x11);

                pub fn GetAsyncKeyState(_vk: i32) -> i16 {
                    0
                }
                pub fn GetKeyState(_vk: i32) -> i16 {
                    0
                }
                pub fn GetDoubleClickTime() -> u32 {
                    500
                }
                pub fn ReleaseCapture() -> Result<()> {
                    Ok(())
                }
            }
        }

        pub mod WindowsAndMessaging {
            use super::super::Foundation::*;
            use super::super::super::core::{PCWSTR, Result};

            pub const SM_SWAPBUTTON: i32 = 23;
            pub const GA_ROOT: u32 = 2;
            pub const SW_MINIMIZE: i32 = 6;
            pub const SW_RESTORE: i32 = 9;
            pub const SMTO_ABORTIFHUNG: u32 = 0x0002;
            pub const WM_COPYDATA: u32 = 0x004A;

            pub const IDC_NO: PCWSTR = PCWSTR(std::ptr::null());

            pub fn GetCursorPos(_p: *mut POINT) -> Result<()> {
                Err(crate::core::Error)
            }
            pub fn GetClientRect(_h: HWND, _r: *mut RECT) -> Result<()> {
                Ok(())
            }
            pub fn GetWindowRect(_h: HWND, _r: *mut RECT) -> Result<()> {
                Ok(())
            }
            pub fn GetForegroundWindow() -> HWND {
                HWND(std::ptr::null_mut())
            }
            pub fn GetSystemMetrics(_index: i32) -> i32 {
                0
            }
            pub fn GetAncestor(h: HWND, _flags: u32) -> HWND {
                h
            }
            pub fn WindowFromPoint(_p: POINT) -> HWND {
                HWND(std::ptr::null_mut())
            }
            pub fn LoadCursorW(_h: Option<HINSTANCE>, _name: PCWSTR) -> Result<HCURSOR> {
                Err(crate::core::Error)
            }
            pub fn SetCursor(_h: Option<HCURSOR>) -> HCURSOR {
                HCURSOR(std::ptr::null_mut())
            }
            pub fn FindWindowW(_class: PCWSTR, _name: PCWSTR) -> Result<HWND> {
                Err(crate::core::Error)
            }
            pub fn SendMessageTimeoutW(
                _hwnd: HWND,
                _msg: u32,
                _wparam: WPARAM,
                _lparam: LPARAM,
                _flags: u32,
                _timeout: u32,
                _result: Option<&mut usize>,
            ) -> LRESULT {
                LRESULT(0)
            }
            pub fn GetClassNameW(_h: HWND, _buf: &mut [u16]) -> i32 {
                0
            }
            pub fn GetWindowThreadProcessId(_h: HWND, _pid: Option<&mut u32>) -> u32 {
                0
            }
            pub fn ShowWindowAsync(_h: HWND, _cmd: i32) -> Result<()> {
                Ok(())
            }
            pub fn IsWindow(_h: Option<HWND>) -> BOOL {
                BOOL(0)
            }
            pub fn IsWindowVisible(_h: HWND) -> BOOL {
                BOOL(0)
            }
        }

        pub mod Shell {
            use crate::core::{PCWSTR, PWSTR};

            pub fn CommandLineToArgvW(_cmd: PCWSTR, _count: &mut i32) -> *mut PWSTR {
                std::ptr::null_mut()
            }
        }
    }

    pub mod Globalization {
        pub fn GetUserDefaultUILanguage() -> u16 {
            0x0409
        }
        pub fn LCIDToLocaleName(_locale: u32, name: Option<&mut [u16]>, _flags: u32) -> i32 {
            let locale: Vec<u16> = "en-US\0".encode_utf16().collect();
            if let Some(buf) = name {
                let n = locale.len().min(buf.len());
                buf[..n].copy_from_slice(&locale[..n]);
            }
            locale.len() as i32
        }
    }

    pub mod Storage {
        pub mod FileSystem {
            use crate::core::{PCWSTR, Result};

            #[derive(Debug, Clone, Copy, PartialEq, Eq)]
            pub struct FILE_FLAGS_AND_ATTRIBUTES(pub u32);
            pub const FILE_ATTRIBUTE_HIDDEN: FILE_FLAGS_AND_ATTRIBUTES = FILE_FLAGS_AND_ATTRIBUTES(0x2);

            pub fn SetFileAttributesW(_name: PCWSTR, _attrs: FILE_FLAGS_AND_ATTRIBUTES) -> Result<()> {
                Ok(())
            }
            pub fn GetDiskFreeSpaceExW(
                _dir: PCWSTR,
                free: Option<&mut u64>,
                _total: Option<&mut u64>,
                _total_free: Option<&mut u64>,
            ) -> Result<()> {
                if let Some(f) = free {
                    *f = 1 << 40;
                }
                Ok(())
            }
        }
    }

    pub mod Graphics {
        pub mod Direct3D11 {
            use crate::core::Interface;
            use std::ffi::c_void;

            #[derive(Debug, Clone, Copy, Default)]
            pub struct ID3D11Device;
            impl Interface for ID3D11Device {
                fn as_raw(&self) -> *mut c_void {
                    self as *const _ as *mut c_void
                }
            }
            #[derive(Debug, Clone, Copy, Default)]
            pub struct ID3D11DeviceContext;
            impl Interface for ID3D11DeviceContext {
                fn as_raw(&self) -> *mut c_void {
                    self as *const _ as *mut c_void
                }
            }
            #[derive(Debug, Clone, Copy, Default)]
            pub struct ID3D11Texture2D;
            impl Interface for ID3D11Texture2D {
                fn as_raw(&self) -> *mut c_void {
                    self as *const _ as *mut c_void
                }
            }
            unsafe impl Send for ID3D11Device {}
            unsafe impl Sync for ID3D11Device {}
            unsafe impl Send for ID3D11DeviceContext {}
            unsafe impl Sync for ID3D11DeviceContext {}
            unsafe impl Send for ID3D11Texture2D {}
            unsafe impl Sync for ID3D11Texture2D {}
        }
        pub mod Dxgi {
            use crate::core::{Interface, Result};
            use std::ffi::c_void;

            #[derive(Debug, Clone, Copy, Default)]
            pub struct IDXGIDevice;
            impl Interface for IDXGIDevice {
                fn as_raw(&self) -> *mut c_void {
                    self as *const _ as *mut c_void
                }
            }
            impl IDXGIDevice {
                pub fn SetGPUThreadPriority(&self, _priority: i32) -> Result<()> {
                    Ok(())
                }
            }
        }
    }
}
