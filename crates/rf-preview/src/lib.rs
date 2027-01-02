//! Windows Explorer's preview pane for KDL, SDL (sdlang) and CentrMark.
//! The DLL is loaded by prevhost.exe only after the user turns the setting on.
//! A file is read here and shown as the same Markdown DirectLook draws, as plain text,
//! so a parser fault cannot take the preview host down with a panic.

#![allow(non_snake_case)]

#[cfg(windows)]
pub use com::*;

#[cfg(windows)]
mod com {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::path::Path;

    use windows::Win32::Foundation::{
        CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_NOTIMPL, E_POINTER, HWND, RECT, S_FALSE, S_OK,
    };
    use windows::Win32::Graphics::Gdi::{CLEARTYPE_QUALITY, CreateFontW, DEFAULT_CHARSET, FF_DONTCARE, FW_NORMAL, HFONT};
    use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};
    use windows::Win32::System::Ole::{IObjectWithSite, IObjectWithSite_Impl, IOleWindow, IOleWindow_Impl};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus as FocusWindow};
    use windows::Win32::UI::Shell::IPreviewHandler;
    use windows::Win32::UI::Shell::IPreviewHandler_Impl;
    use windows::Win32::UI::Shell::PropertiesSystem::{IInitializeWithFile, IInitializeWithFile_Impl};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, ES_AUTOVSCROLL, ES_MULTILINE, ES_READONLY, HMENU, IsChild, MoveWindow,
        SendMessageW, SetWindowTextW, WINDOW_EX_STYLE, WM_SETFONT, WS_CHILD, WS_VISIBLE, WS_VSCROLL,
    };
    use windows::core::{GUID, HRESULT, IUnknown, Interface, PCWSTR, Ref, Result, implement};
    use windows_core::BOOL as WBOOL;

    /// Same value as `rf_win::preview_reg::CLSID`.
    pub const HANDLER: GUID = GUID::from_u128(0xA7C3E91B_4D52_4F08_9B6E_2C8F1D0A5E73);

    const READ_MAX: usize = 2 << 20;

    /// Text the preview pane shows for one file. Never panics: a fault becomes the file's own text.
    pub fn preview_text(path: &Path) -> String {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let source = read_head(path);
        let shown = std::panic::catch_unwind(|| rf_core::structured::to_markdown(&ext, &source)).unwrap_or_else(|_| source.clone());
        shown.replace('\n', "\r\n")
    }

    fn read_head(path: &Path) -> String {
        use std::io::Read;
        let Ok(file) = std::fs::File::open(path) else {
            return String::from("This file could not be read.");
        };
        let mut buf = Vec::new();
        let _ = file.take(READ_MAX as u64).read_to_end(&mut buf);
        if buf.len() == READ_MAX
            && let Err(e) = std::str::from_utf8(&buf)
            && e.error_len().is_none()
        {
            buf.truncate(e.valid_up_to());
        }
        rf_core::textload::detect_and_decode(&buf).0
    }

    struct State {
        path: Option<String>,
        parent: HWND,
        rect: RECT,
        child: HWND,
        site: Option<IUnknown>,
        font: HFONT,
    }

    #[implement(IPreviewHandler, IInitializeWithFile, IObjectWithSite, IOleWindow)]
    struct Handler {
        state: RefCell<State>,
    }

    impl Handler {
        fn new() -> Self {
            Self {
                state: RefCell::new(State {
                    path: None,
                    parent: HWND::default(),
                    rect: RECT::default(),
                    child: HWND::default(),
                    site: None,
                    font: HFONT::default(),
                }),
            }
        }

        fn place(&self) {
            let s = self.state.borrow();
            if s.child.is_invalid() {
                return;
            }
            let w = (s.rect.right - s.rect.left).max(0);
            let h = (s.rect.bottom - s.rect.top).max(0);
            unsafe {
                let _ = MoveWindow(s.child, s.rect.left, s.rect.top, w, h, true);
            }
        }

        fn drop_child(&self) {
            let mut s = self.state.borrow_mut();
            if !s.child.is_invalid() {
                unsafe {
                    let _ = DestroyWindow(s.child);
                }
                s.child = HWND::default();
            }
        }
    }

    impl IInitializeWithFile_Impl for Handler_Impl {
        fn Initialize(&self, pszfilepath: &PCWSTR, _grfmode: u32) -> Result<()> {
            let path = unsafe { pszfilepath.to_string() }.map_err(|_| windows::core::Error::from(E_FAIL))?;
            self.state.borrow_mut().path = Some(path);
            Ok(())
        }
    }

    impl IPreviewHandler_Impl for Handler_Impl {
        fn SetWindow(&self, hwnd: HWND, prc: *const RECT) -> Result<()> {
            if prc.is_null() {
                return Err(E_POINTER.into());
            }
            {
                let mut s = self.state.borrow_mut();
                s.parent = hwnd;
                s.rect = unsafe { *prc };
            }
            self.place();
            Ok(())
        }

        fn SetRect(&self, prc: *const RECT) -> Result<()> {
            if prc.is_null() {
                return Err(E_POINTER.into());
            }
            self.state.borrow_mut().rect = unsafe { *prc };
            self.place();
            Ok(())
        }

        fn DoPreview(&self) -> Result<()> {
            self.drop_child();
            let (parent, rect, path) = {
                let s = self.state.borrow();
                (s.parent, s.rect, s.path.clone())
            };
            if parent.is_invalid() {
                return Err(E_FAIL.into());
            }
            let Some(path) = path else { return Err(E_FAIL.into()) };
            let text = preview_text(Path::new(&path));
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let style = WS_CHILD | WS_VISIBLE | WS_VSCROLL | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32);
            let w = (rect.right - rect.left).max(0);
            let h = (rect.bottom - rect.top).max(0);
            let child = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    windows::core::w!("EDIT"),
                    PCWSTR::null(),
                    style,
                    rect.left,
                    rect.top,
                    w,
                    h,
                    Some(parent),
                    Some(HMENU::default()),
                    None,
                    None,
                )?
            };
            let font = unsafe {
                CreateFontW(
                    -16,
                    0,
                    0,
                    0,
                    FW_NORMAL.0 as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    windows::Win32::Graphics::Gdi::FONT_OUTPUT_PRECISION(0),
                    windows::Win32::Graphics::Gdi::FONT_CLIP_PRECISION(0),
                    CLEARTYPE_QUALITY,
                    FF_DONTCARE.0 as u32,
                    windows::core::w!("Consolas"),
                )
            };
            unsafe {
                SendMessageW(child, WM_SETFONT, Some(windows::Win32::Foundation::WPARAM(font.0 as usize)), Some(windows::Win32::Foundation::LPARAM(1)));
                SetWindowTextW(child, PCWSTR(wide.as_ptr()))?;
            }
            let mut s = self.state.borrow_mut();
            s.child = child;
            s.font = font;
            Ok(())
        }

        fn Unload(&self) -> Result<()> {
            self.drop_child();
            let mut s = self.state.borrow_mut();
            s.path = None;
            Ok(())
        }

        fn SetFocus(&self) -> Result<()> {
            let child = self.state.borrow().child;
            if child.is_invalid() {
                return Err(E_FAIL.into());
            }
            unsafe {
                let _ = FocusWindow(Some(child));
            }
            Ok(())
        }

        fn QueryFocus(&self) -> Result<HWND> {
            let focus = unsafe { GetFocus() };
            let child = self.state.borrow().child;
            if focus.is_invalid() {
                return Err(E_FAIL.into());
            }
            if focus == child || unsafe { IsChild(child, focus).as_bool() } {
                Ok(focus)
            } else {
                Err(E_FAIL.into())
            }
        }

        fn TranslateAccelerator(&self, _pmsg: *const windows::Win32::UI::WindowsAndMessaging::MSG) -> Result<()> {
            // The host keeps the keys: the preview is read, not edited.
            Err(S_FALSE.into())
        }
    }

    impl IObjectWithSite_Impl for Handler_Impl {
        fn SetSite(&self, punksite: Ref<IUnknown>) -> Result<()> {
            self.state.borrow_mut().site = punksite.cloned();
            Ok(())
        }

        fn GetSite(&self, riid: *const GUID, ppvsite: *mut *mut c_void) -> Result<()> {
            if riid.is_null() || ppvsite.is_null() {
                return Err(E_POINTER.into());
            }
            unsafe { *ppvsite = std::ptr::null_mut() };
            let site = self.state.borrow().site.clone().ok_or_else(|| windows::core::Error::from(E_FAIL))?;
            unsafe { site.query(riid, ppvsite).ok() }
        }
    }

    impl IOleWindow_Impl for Handler_Impl {
        fn GetWindow(&self) -> Result<HWND> {
            let child = self.state.borrow().child;
            if child.is_invalid() {
                Err(E_FAIL.into())
            } else {
                Ok(child)
            }
        }

        fn ContextSensitiveHelp(&self, _fentermode: WBOOL) -> Result<()> {
            Err(E_NOTIMPL.into())
        }
    }

    #[implement(IClassFactory)]
    struct Factory;

    impl IClassFactory_Impl for Factory_Impl {
        fn CreateInstance(&self, outer: Ref<IUnknown>, iid: *const GUID, object: *mut *mut c_void) -> Result<()> {
            if object.is_null() || iid.is_null() {
                return Err(E_POINTER.into());
            }
            unsafe { *object = std::ptr::null_mut() };
            if outer.is_some() {
                return Err(CLASS_E_NOAGGREGATION.into());
            }
            let unk: IUnknown = Handler::new().into();
            unsafe { unk.query(iid, object).ok() }
        }

        fn LockServer(&self, _lock: WBOOL) -> Result<()> {
            Ok(())
        }
    }

    /// COM entry point: the one preview class.
    ///
    /// # Safety
    /// Called by COM with valid pointers.
    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn DllGetClassObject(clsid: *const GUID, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
        if clsid.is_null() || iid.is_null() || out.is_null() {
            return E_POINTER;
        }
        unsafe { *out = std::ptr::null_mut() };
        if unsafe { *clsid } != HANDLER {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let factory: IClassFactory = Factory.into();
        unsafe { factory.query(iid, out) }
    }

    /// Kept loaded: the host may still hold the object.
    #[unsafe(no_mangle)]
    pub extern "system" fn DllCanUnloadNow() -> HRESULT {
        S_FALSE
    }

    #[allow(dead_code)]
    const _: (HRESULT, HRESULT) = (S_OK, E_NOTIMPL);

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
        use windows::Win32::UI::WindowsAndMessaging::{
            CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, GetWindowTextW, RegisterClassW, WNDCLASSW, WS_OVERLAPPED,
        };
        use windows::core::w;

        #[test]
        fn a_kdl_file_becomes_the_same_preview_text_directlook_shows() {
            let dir = std::env::temp_dir().join(format!("rf-preview-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("sample.kdl");
            std::fs::write(&path, "package {\n  name \"rustyfiles\"\n}\n").unwrap();
            let text = preview_text(&path);
            assert!(text.contains("package"), "{text}");
            assert!(text.contains("rustyfiles"), "{text}");
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn the_preview_handler_draws_a_file_in_a_window_without_registering_it() {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }
            let mut factory: *mut c_void = std::ptr::null_mut();
            let hr = unsafe { DllGetClassObject(&HANDLER, &IClassFactory::IID, &mut factory) };
            assert!(hr.is_ok(), "{hr:?}");
            let factory = unsafe { IClassFactory::from_raw(factory) };
            let handler: IInitializeWithFile = unsafe { factory.CreateInstance(None).unwrap() };

            let dir = std::env::temp_dir().join(format!("rf-preview-com-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("note.kdl");
            std::fs::write(&path, "title \"Hello\"\n").unwrap();
            let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
            unsafe { handler.Initialize(PCWSTR(wide.as_ptr()), 0).unwrap() };

            unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: windows::Win32::Foundation::WPARAM, l: windows::Win32::Foundation::LPARAM) -> windows::Win32::Foundation::LRESULT {
                unsafe { DefWindowProcW(hwnd, msg, w, l) }
            }
            let class = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(proc),
                lpszClassName: w!("RustyfilesPreviewTest"),
                ..Default::default()
            };
            unsafe { RegisterClassW(&class) };
            let parent = unsafe {
                CreateWindowExW(WINDOW_EX_STYLE(0), w!("RustyfilesPreviewTest"), w!("preview"), WS_OVERLAPPED, 0, 0, 320, 200, None, None, None, None).unwrap()
            };
            let preview: IPreviewHandler = handler.cast().unwrap();
            let rect = RECT { left: 0, top: 0, right: 300, bottom: 180 };
            unsafe { preview.SetWindow(parent, &rect).unwrap() };
            unsafe { preview.DoPreview().unwrap() };
            let ole: IOleWindow = handler.cast().unwrap();
            let child = unsafe { ole.GetWindow().unwrap() };
            let mut buf = [0u16; 256];
            let n = unsafe { GetWindowTextW(child, &mut buf) };
            let shown = String::from_utf16_lossy(&buf[..n as usize]);
            assert!(shown.contains("Hello"), "{shown}");
            unsafe { preview.Unload().unwrap() };
            unsafe { DestroyWindow(parent).unwrap() };
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
