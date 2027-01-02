use super::*;
use std::ffi::c_void;
use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

type Handle = *mut c_void;

struct Module(HMODULE);
impl Drop for Module {
    fn drop(&mut self) { unsafe { let _ = FreeLibrary(self.0); } }
}

struct Reader {
    handle: Handle,
    delete: unsafe extern "system" fn(Handle),
    get: unsafe extern "system" fn(Handle, i32, usize, *const u16, i32, i32) -> *const u16,
    _module: Module,
}

impl Drop for Reader {
    fn drop(&mut self) { unsafe { (self.delete)(self.handle); } }
}

fn wide_string(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}

impl Reader {
    fn open(path: &Path) -> Option<Self> {
        let dll = std::env::current_exe().ok()?.with_file_name("MediaInfo.dll");
        // Only load the bundled DLL and its dependencies from the app directory or System32.
        unsafe {
            let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32;
            let raw = LoadLibraryExW(PCWSTR(wide_string(dll.as_os_str()).as_ptr()), None, flags).ok()?;
            let module = Module(raw);
            macro_rules! symbol {
                ($name:literal, $ty:ty) => {{
                    let ptr = GetProcAddress(raw, PCSTR(concat!("MediaInfo_", $name, "\0").as_ptr()))?;
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(ptr)
                }};
            }
            let new = symbol!("New", unsafe extern "system" fn() -> Handle);
            let open = symbol!("Open", unsafe extern "system" fn(Handle, *const u16) -> usize);
            let delete = symbol!("Delete", unsafe extern "system" fn(Handle));
            let get = symbol!("Get", unsafe extern "system" fn(Handle, i32, usize, *const u16, i32, i32) -> *const u16);
            let handle = new();
            if handle.is_null() { return None; }
            let reader = Self { handle, delete, get, _module: module };
            (open(handle, wide_string(path.as_os_str()).as_ptr()) != 0).then_some(reader)
        }
    }

    fn field(&self, stream: i32, key: &str) -> String {
        let key = wide_string(std::ffi::OsStr::new(key));
        // MediaInfo owns the returned UTF-16 string until the next call on this handle.
        unsafe {
            let ptr = (self.get)(self.handle, stream, 0, key.as_ptr(), 1, 0);
            if ptr.is_null() { return String::new(); }
            let mut len = 0;
            while len < 256 && *ptr.add(len) != 0 { len += 1; }
            String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
        }
    }
}

pub(super) fn fill(path: &Path, v: &mut Video) -> bool {
    // A stalled NAS read keeps its slot until the DLL returns. Never queue more work behind it.
    use std::sync::atomic::AtomicUsize;
    static ACTIVE: AtomicUsize = AtomicUsize::new(0);
    struct Slot;
    impl Drop for Slot {
        fn drop(&mut self) { ACTIVE.fetch_sub(1, Ordering::Relaxed); }
    }
    if ACTIVE.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| (n < 2).then_some(n + 1)).is_err() {
        return false;
    }
    let slot = Slot;
    let path = path.to_owned();
    let mut result = v.clone();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    if std::thread::Builder::new().spawn(move || {
        let _slot = slot;
        let opened = read_fields(&path, &mut result);
        let _ = tx.send((result, opened));
    }).is_err() { return false; }
    let Ok((result, opened)) = rx.recv_timeout(Duration::from_secs(5)) else { return false };
    *v = result;
    opened
}

fn read_fields(path: &Path, v: &mut Video) -> bool {
    let Some(reader) = Reader::open(path) else { return false };
    let id = codec(&reader.field(1, "CodecID"));
    let format = codec(&reader.field(1, "Format"));
    v.codec = if id == "WMV3" || format.is_empty() || format == "VC-1" && !id.is_empty() { id } else { format };
    if v.width == 0 { v.width = reader.field(1, "Width").parse().unwrap_or_default(); }
    if v.height == 0 { v.height = reader.field(1, "Height").parse().unwrap_or_default(); }
    if v.millis == 0 { v.millis = reader.field(0, "Duration").parse::<f64>().unwrap_or_default() as u64; }
    if v.fps == 0 { v.fps = (reader.field(1, "FrameRate").parse::<f64>().unwrap_or_default() * 1000.).round() as u32; }
    if v.bitrate == 0 { v.bitrate = reader.field(0, "OverallBitRate").parse().unwrap_or_default(); }
    true
}
