//! Desktop clipboard integration on Linux (X11/Xwayland via `libxcb.so.1` and pure Wayland via `wl-clipboard`),
//! supporting file copy/cut (`x-special/gnome-copied-files`, `x-special/mate-copied-files`,
//! `application/x-kde-cutselection`, `text/uri-list`), PNG images (`image/png`, including X11 `INCR`),
//! and UTF-8 text (`UTF8_STRING`), while keeping non-blocking state for the UI thread.

use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::fileops::Transfer;

pub enum Content {
    Png(Vec<u8>),
    Rgba { w: u32, h: u32, rgba: Vec<u8> },
    Text(String),
}

#[derive(Clone)]
enum LocalPayload {
    None,
    Files(Vec<PathBuf>, Transfer),
    Image(Vec<u8>),
}

struct LocalState {
    epoch: u64,
    payload: LocalPayload,
}

static LOCAL: Mutex<LocalState> = Mutex::new(LocalState { epoch: 0, payload: LocalPayload::None });
static NEXT_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
static SEQUENCE: AtomicU32 = AtomicU32::new(1);
static EXT_HAS_FILES: AtomicBool = AtomicBool::new(false);
static EXT_HAS_CONTENT: AtomicBool = AtomicBool::new(false);

fn lock_local() -> std::sync::MutexGuard<'static, LocalState> {
    LOCAL.lock().unwrap_or_else(|p| p.into_inner())
}

fn next_epoch() -> u64 {
    NEXT_EPOCH.fetch_add(1, Ordering::Relaxed)
}

fn bump_sequence() -> u32 {
    let next = SEQUENCE.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    if next == 0 {
        SEQUENCE.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
    } else {
        next
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Pure URI / MIME helpers
// ---------------------------------------------------------------------------------------------------------------------

pub(crate) fn encode_file_uri(path: &Path) -> String {
    crate::fileactions::file_uri(path)
}

pub(crate) fn decode_file_uri(raw: &str) -> Option<PathBuf> {
    let s = raw.trim();
    if s.is_empty() || s.starts_with('#') {
        return None;
    }
    let rest = if s.len() >= 7 && s.as_bytes()[..7].eq_ignore_ascii_case(b"file://") {
        &s[7..]
    } else {
        return None;
    };
    let path_part = if let Some(after_local) = rest.strip_prefix("localhost/") {
        format!("/{after_local}")
    } else if rest.starts_with('/') {
        rest.to_string()
    } else {
        return None;
    };
    let bytes = percent_decode(path_part.as_bytes());
    if bytes.is_empty() || bytes.contains(&0) {
        return None;
    }
    Some(PathBuf::from(OsString::from_vec(bytes)))
}

fn percent_decode(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        if input[i] == b'%'
            && i + 2 < input.len()
            && let (Some(hi), Some(lo)) = (hex_val(input[i + 1]), hex_val(input[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(input[i]);
        i += 1;
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn encode_gnome_copied_files(paths: &[PathBuf], kind: Transfer) -> Vec<u8> {
    let head = match kind {
        Transfer::Copy => "copy",
        Transfer::Move => "cut",
    };
    let mut out = String::from(head);
    for p in paths {
        out.push('\n');
        out.push_str(&encode_file_uri(p));
    }
    out.into_bytes()
}

pub(crate) fn parse_gnome_copied_files(bytes: &[u8]) -> Option<(Vec<PathBuf>, Transfer)> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next()?;
    let kind = if first.eq_ignore_ascii_case("cut") {
        Transfer::Move
    } else if first.eq_ignore_ascii_case("copy") {
        Transfer::Copy
    } else {
        return None;
    };
    let paths: Vec<PathBuf> = lines.filter_map(decode_file_uri).collect();
    (!paths.is_empty()).then_some((paths, kind))
}

pub(crate) fn encode_uri_list(paths: &[PathBuf]) -> Vec<u8> {
    let mut out = String::new();
    for p in paths {
        out.push_str(&encode_file_uri(p));
        out.push_str("\r\n");
    }
    out.into_bytes()
}

pub(crate) fn parse_uri_list(bytes: &[u8], kde_cut: Option<&[u8]>) -> Option<(Vec<PathBuf>, Transfer)> {
    let text = std::str::from_utf8(bytes).ok()?;
    let paths: Vec<PathBuf> = text.lines().filter_map(decode_file_uri).collect();
    if paths.is_empty() {
        return None;
    }
    let is_cut = kde_cut.is_some_and(|b| b.first().copied() == Some(b'1'));
    Some((paths, if is_cut { Transfer::Move } else { Transfer::Copy }))
}

pub(crate) fn encode_plain_paths(paths: &[PathBuf]) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, p) in paths.iter().enumerate() {
        if i > 0 {
            out.push(b'\n');
        }
        out.extend_from_slice(p.as_os_str().as_bytes());
    }
    out
}

fn encode_rgba_png(w: u32, h: u32, rgba: &[u8]) -> anyhow::Result<Vec<u8>> {
    let expected = (w as usize).checked_mul(h as usize).and_then(|n| n.checked_mul(4));
    anyhow::ensure!(expected == Some(rgba.len()) && w > 0 && h > 0, "invalid picture size");
    let mut buf = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut buf, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut writer = enc.write_header()?;
        writer.write_image_data(rgba)?;
    }
    Ok(buf)
}

// ---------------------------------------------------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------------------------------------------------

pub fn sequence() -> u32 {
    backend::ensure_started();
    SEQUENCE.load(Ordering::Relaxed)
}

pub fn clear(owner: isize) -> anyhow::Result<()> {
    clear_with_sequence(owner).map(|_| ())
}

pub fn clear_with_sequence(_owner: isize) -> anyhow::Result<u32> {
    let ep = next_epoch();
    *lock_local() = LocalState { epoch: ep, payload: LocalPayload::None };
    EXT_HAS_FILES.store(false, Ordering::Relaxed);
    EXT_HAS_CONTENT.store(false, Ordering::Relaxed);
    let seq = bump_sequence();
    backend::clear(ep);
    Ok(seq)
}

pub fn set_files(_owner: isize, paths: &[PathBuf], kind: Transfer) -> anyhow::Result<()> {
    if paths.is_empty() {
        return clear(0);
    }
    let ep = next_epoch();
    *lock_local() = LocalState { epoch: ep, payload: LocalPayload::Files(paths.to_vec(), kind) };
    let _ = bump_sequence();
    backend::publish_files(ep, paths, kind);
    Ok(())
}

pub fn set_image(_owner: isize, w: u32, h: u32, rgba: &[u8], png_bytes: &[u8]) -> anyhow::Result<()> {
    let png_vec = if !png_bytes.is_empty() {
        png_bytes.to_vec()
    } else {
        encode_rgba_png(w, h, rgba)?
    };
    let ep = next_epoch();
    *lock_local() = LocalState { epoch: ep, payload: LocalPayload::Image(png_vec.clone()) };
    let _ = bump_sequence();
    backend::publish_image(ep, &png_vec);
    Ok(())
}

pub fn flush_on_exit() {
    backend::flush_on_exit();
}

pub fn has_files() -> bool {
    match &lock_local().payload {
        LocalPayload::Files(v, _) => !v.is_empty(),
        LocalPayload::Image(_) => false,
        LocalPayload::None => {
            backend::ensure_started();
            EXT_HAS_FILES.load(Ordering::Relaxed)
        }
    }
}

pub fn can_paste() -> bool {
    match &lock_local().payload {
        LocalPayload::Files(v, _) => !v.is_empty(),
        LocalPayload::Image(_) => true,
        LocalPayload::None => {
            backend::ensure_started();
            EXT_HAS_FILES.load(Ordering::Relaxed) || EXT_HAS_CONTENT.load(Ordering::Relaxed)
        }
    }
}

pub fn get_files(_owner: isize) -> anyhow::Result<Option<(Vec<PathBuf>, Transfer)>> {
    match lock_local().payload.clone() {
        LocalPayload::Files(v, kind) if !v.is_empty() => return Ok(Some((v, kind))),
        LocalPayload::Image(_) => return Ok(None),
        _ => {}
    }
    Ok(backend::fetch_files())
}

pub fn get_content(_owner: isize) -> anyhow::Result<Option<Content>> {
    match lock_local().payload.clone() {
        LocalPayload::Image(png_data) if !png_data.is_empty() => return Ok(Some(Content::Png(png_data))),
        LocalPayload::Files(_, _) => return Ok(None),
        _ => {}
    }
    Ok(backend::fetch_content())
}

// ---------------------------------------------------------------------------------------------------------------------
// Desktop backend (X11 via libxcb.so.1, pure-Wayland fallback via wl-clipboard)
// ---------------------------------------------------------------------------------------------------------------------

mod backend {
    use super::*;
    use std::process::{Command, Stdio};

    enum Backend {
        X11(x11::Handle),
        WaylandCli,
        InProcessOnly,
    }

    fn active() -> &'static Backend {
        static BACKEND: OnceLock<Backend> = OnceLock::new();
        BACKEND.get_or_init(|| {
            if std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
                && let Some(h) = x11::start()
            {
                return Backend::X11(h);
            }
            if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
                && crate::on_path("wl-copy")
                && crate::on_path("wl-paste")
            {
                return Backend::WaylandCli;
            }
            Backend::InProcessOnly
        })
    }

    pub fn ensure_started() {
        let _ = active();
    }

    pub fn publish_files(epoch: u64, paths: &[PathBuf], kind: Transfer) {
        match active() {
            Backend::X11(h) => h.publish(epoch),
            Backend::WaylandCli => {
                let data = encode_gnome_copied_files(paths, kind);
                wl_copy("x-special/gnome-copied-files", &data);
            }
            Backend::InProcessOnly => {}
        }
    }

    pub fn publish_image(epoch: u64, png_bytes: &[u8]) {
        match active() {
            Backend::X11(h) => h.publish(epoch),
            Backend::WaylandCli => wl_copy("image/png", png_bytes),
            Backend::InProcessOnly => {}
        }
    }

    pub fn clear(epoch: u64) {
        match active() {
            Backend::X11(h) => h.clear(epoch),
            Backend::WaylandCli => {
                let _ = Command::new("wl-copy").arg("--clear").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
            }
            Backend::InProcessOnly => {}
        }
    }

    pub fn flush_on_exit() {
        if let Backend::X11(h) = active() {
            h.flush_exit();
        }
    }

    pub fn fetch_files() -> Option<(Vec<PathBuf>, Transfer)> {
        match active() {
            Backend::X11(h) => h.fetch_files(),
            Backend::WaylandCli => {
                if let Some(b) = wl_paste("x-special/gnome-copied-files")
                    && let Some(res) = parse_gnome_copied_files(&b)
                {
                    return Some(res);
                }
                if let Some(b) = wl_paste("text/uri-list") {
                    let kde = wl_paste("application/x-kde-cutselection");
                    if let Some(res) = parse_uri_list(&b, kde.as_deref()) {
                        return Some(res);
                    }
                }
                None
            }
            Backend::InProcessOnly => None,
        }
    }

    pub fn fetch_content() -> Option<Content> {
        match active() {
            Backend::X11(h) => h.fetch_content(),
            Backend::WaylandCli => {
                if let Some(b) = wl_paste("text/plain;charset=utf-8").or_else(|| wl_paste("UTF8_STRING"))
                    && let Ok(s) = String::from_utf8(b)
                    && !s.trim().is_empty()
                {
                    return Some(Content::Text(s));
                }
                if let Some(b) = wl_paste("image/png")
                    && !b.is_empty()
                {
                    return Some(Content::Png(b));
                }
                None
            }
            Backend::InProcessOnly => None,
        }
    }

    fn wl_copy(mime: &str, bytes: &[u8]) {
        use std::io::Write;
        if let Ok(mut child) = Command::new("wl-copy")
            .args(["--type", mime])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(bytes);
            }
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }

    fn wl_paste(mime: &str) -> Option<Vec<u8>> {
        let out = Command::new("wl-paste")
            .args(["--no-newline", "--type", mime])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        (out.status.success() && !out.stdout.is_empty()).then_some(out.stdout)
    }
}

mod x11 {
    use super::*;
    use std::ffi::{CStr, c_char, c_int, c_void};
    use std::ptr::{null, null_mut};
    use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
    use std::time::{Duration, Instant};

    const XCB_CURRENT_TIME: u32 = 0;
    const XCB_PROP_MODE_REPLACE: u8 = 0;
    const XCB_WINDOW_CLASS_INPUT_ONLY: u16 = 2;
    const XCB_CW_EVENT_MASK: u32 = 2048;
    const XCB_EVENT_MASK_PROPERTY_CHANGE: u32 = 1 << 22;
    const XCB_PROPERTY_NEW_VALUE: u8 = 0;

    const XCB_ATOM_ATOM: u32 = 4;
    const XCB_ATOM_INTEGER: u32 = 19;
    const XCB_ATOM_STRING: u32 = 31;

    const XCB_PROPERTY_NOTIFY: u8 = 28;
    const XCB_SELECTION_CLEAR: u8 = 29;
    const XCB_SELECTION_REQUEST: u8 = 30;
    const XCB_SELECTION_NOTIFY: u8 = 31;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct VoidCookie {
        sequence: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct U32Cookie {
        sequence: u32,
    }

    #[repr(C)]
    struct ScreenIter {
        data: *const u32, // first u32 of xcb_screen_t is `root`
        rem: c_int,
        index: c_int,
    }

    #[repr(C)]
    struct InternAtomReply {
        response_type: u8,
        pad0: u8,
        sequence: u16,
        length: u32,
        atom: u32,
    }

    #[repr(C)]
    struct SelectionOwnerReply {
        response_type: u8,
        pad0: u8,
        sequence: u16,
        length: u32,
        owner: u32,
    }

    #[repr(C)]
    struct GetPropertyReply {
        response_type: u8,
        format: u8,
        sequence: u16,
        length: u32,
        prop_type: u32,
        bytes_after: u32,
        value_len: u32,
        pad0: [u8; 12],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct GenericEvent {
        response_type: u8,
        pad0: u8,
        sequence: u16,
        pad: [u32; 7],
        full_sequence: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct SelectionRequestEvent {
        response_type: u8,
        pad0: u8,
        sequence: u16,
        time: u32,
        owner: u32,
        requestor: u32,
        selection: u32,
        target: u32,
        property: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct SelectionNotifyEvent {
        response_type: u8,
        pad0: u8,
        sequence: u16,
        time: u32,
        requestor: u32,
        selection: u32,
        target: u32,
        property: u32,
        pad1: [u32; 2],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct SelectionClearEvent {
        response_type: u8,
        pad0: u8,
        sequence: u16,
        time: u32,
        owner: u32,
        selection: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct PropertyNotifyEvent {
        response_type: u8,
        pad0: u8,
        sequence: u16,
        window: u32,
        atom: u32,
        time: u32,
        state: u8,
        pad1: [u8; 3],
    }

    struct XcbLib {
        connect: unsafe extern "C" fn(*const c_char, *mut c_int) -> *mut c_void,
        connection_has_error: unsafe extern "C" fn(*mut c_void) -> c_int,
        disconnect: unsafe extern "C" fn(*mut c_void),
        get_file_descriptor: unsafe extern "C" fn(*mut c_void) -> c_int,
        get_setup: unsafe extern "C" fn(*mut c_void) -> *const c_void,
        setup_roots_iterator: unsafe extern "C" fn(*const c_void) -> ScreenIter,
        generate_id: unsafe extern "C" fn(*mut c_void) -> u32,
        create_window: unsafe extern "C" fn(
            *mut c_void,
            u8,
            u32,
            u32,
            i16,
            i16,
            u16,
            u16,
            u16,
            u16,
            u32,
            u32,
            *const u32,
        ) -> VoidCookie,
        intern_atom: unsafe extern "C" fn(*mut c_void, u8, u16, *const c_char) -> U32Cookie,
        intern_atom_reply: unsafe extern "C" fn(*mut c_void, U32Cookie, *mut *mut c_void) -> *mut InternAtomReply,
        set_selection_owner: unsafe extern "C" fn(*mut c_void, u32, u32, u32) -> VoidCookie,
        get_selection_owner: unsafe extern "C" fn(*mut c_void, u32) -> U32Cookie,
        get_selection_owner_reply:
            unsafe extern "C" fn(*mut c_void, U32Cookie, *mut *mut c_void) -> *mut SelectionOwnerReply,
        convert_selection: unsafe extern "C" fn(*mut c_void, u32, u32, u32, u32, u32) -> VoidCookie,
        change_property:
            unsafe extern "C" fn(*mut c_void, u8, u32, u32, u32, u8, u32, *const c_void) -> VoidCookie,
        delete_property: unsafe extern "C" fn(*mut c_void, u32, u32) -> VoidCookie,
        get_property: unsafe extern "C" fn(*mut c_void, u8, u32, u32, u32, u32, u32) -> U32Cookie,
        get_property_reply: unsafe extern "C" fn(*mut c_void, U32Cookie, *mut *mut c_void) -> *mut GetPropertyReply,
        get_property_value: unsafe extern "C" fn(*const GetPropertyReply) -> *const c_void,
        get_property_value_length: unsafe extern "C" fn(*const GetPropertyReply) -> c_int,
        send_event: unsafe extern "C" fn(*mut c_void, u8, u32, u32, *const c_char) -> VoidCookie,
        poll_for_event: unsafe extern "C" fn(*mut c_void) -> *mut GenericEvent,
        flush: unsafe extern "C" fn(*mut c_void) -> c_int,
    }

    unsafe impl Send for XcbLib {}
    unsafe impl Sync for XcbLib {}

    unsafe fn sym<T: Copy>(h: *mut c_void, name: &CStr) -> Option<T> {
        let p = unsafe { libc::dlsym(h, name.as_ptr()) };
        (!p.is_null()).then(|| unsafe { std::mem::transmute_copy(&p) })
    }

    fn xcb() -> Option<&'static XcbLib> {
        static LIB: OnceLock<Option<XcbLib>> = OnceLock::new();
        LIB.get_or_init(|| unsafe {
            let h = libc::dlopen(c"libxcb.so.1".as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
            if h.is_null() {
                return None;
            }
            Some(XcbLib {
                connect: sym(h, c"xcb_connect")?,
                connection_has_error: sym(h, c"xcb_connection_has_error")?,
                disconnect: sym(h, c"xcb_disconnect")?,
                get_file_descriptor: sym(h, c"xcb_get_file_descriptor")?,
                get_setup: sym(h, c"xcb_get_setup")?,
                setup_roots_iterator: sym(h, c"xcb_setup_roots_iterator")?,
                generate_id: sym(h, c"xcb_generate_id")?,
                create_window: sym(h, c"xcb_create_window")?,
                intern_atom: sym(h, c"xcb_intern_atom")?,
                intern_atom_reply: sym(h, c"xcb_intern_atom_reply")?,
                set_selection_owner: sym(h, c"xcb_set_selection_owner")?,
                get_selection_owner: sym(h, c"xcb_get_selection_owner")?,
                get_selection_owner_reply: sym(h, c"xcb_get_selection_owner_reply")?,
                convert_selection: sym(h, c"xcb_convert_selection")?,
                change_property: sym(h, c"xcb_change_property")?,
                delete_property: sym(h, c"xcb_delete_property")?,
                get_property: sym(h, c"xcb_get_property")?,
                get_property_reply: sym(h, c"xcb_get_property_reply")?,
                get_property_value: sym(h, c"xcb_get_property_value")?,
                get_property_value_length: sym(h, c"xcb_get_property_value_length")?,
                send_event: sym(h, c"xcb_send_event")?,
                poll_for_event: sym(h, c"xcb_poll_for_event")?,
                flush: sym(h, c"xcb_flush")?,
            })
        })
        .as_ref()
    }

    #[derive(Clone, Copy)]
    struct Atoms {
        clipboard: u32,
        clipboard_manager: u32,
        save_targets: u32,
        targets: u32,
        timestamp: u32,
        multiple: u32,
        incr: u32,
        gnome_files: u32,
        mate_files: u32,
        kde_cut: u32,
        uri_list: u32,
        utf8_string: u32,
        text_plain_utf8: u32,
        text: u32,
        image_png: u32,
        prop: u32,
    }

    enum Cmd {
        Publish(u64),
        Clear(u64),
        FetchFiles(SyncSender<Option<(Vec<PathBuf>, Transfer)>>),
        FetchContent(SyncSender<Option<Content>>),
        FlushExit(SyncSender<()>),
    }

    pub struct Handle {
        tx: Sender<Cmd>,
        wake_write_fd: c_int,
    }

    impl Handle {
        fn send(&self, cmd: Cmd) {
            if self.tx.send(cmd).is_ok() {
                unsafe {
                    let b = [1u8];
                    let _ = libc::write(self.wake_write_fd, b.as_ptr().cast(), 1);
                }
            }
        }

        pub fn publish(&self, epoch: u64) {
            self.send(Cmd::Publish(epoch));
        }

        pub fn clear(&self, epoch: u64) {
            self.send(Cmd::Clear(epoch));
        }

        pub fn fetch_files(&self) -> Option<(Vec<PathBuf>, Transfer)> {
            let (tx, rx) = mpsc::sync_channel(1);
            self.send(Cmd::FetchFiles(tx));
            rx.recv_timeout(Duration::from_millis(450)).ok().flatten()
        }

        pub fn fetch_content(&self) -> Option<Content> {
            let (tx, rx) = mpsc::sync_channel(1);
            self.send(Cmd::FetchContent(tx));
            rx.recv_timeout(Duration::from_millis(450)).ok().flatten()
        }

        pub fn flush_exit(&self) {
            let (tx, rx) = mpsc::sync_channel(1);
            self.send(Cmd::FlushExit(tx));
            let _ = rx.recv_timeout(Duration::from_millis(300));
        }
    }

    pub fn start() -> Option<Handle> {
        let lib = xcb()?;
        let mut fds = [0 as c_int; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
            return None;
        }
        let (read_fd, write_fd) = (fds[0], fds[1]);
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("rf-x11-clip".into())
            .spawn(move || worker_main(lib, read_fd, rx, ready_tx))
            .ok()?;
        if ready_rx.recv_timeout(Duration::from_millis(800)) == Ok(true) {
            Some(Handle { tx, wake_write_fd: write_fd })
        } else {
            unsafe {
                libc::close(write_fd);
            }
            None
        }
    }

    struct Worker {
        lib: &'static XcbLib,
        conn: *mut c_void,
        win: u32,
        atoms: Atoms,
        last_ext_owner: u32,
        owns_clipboard: bool,
        owned_gen: u64,
    }

    impl Worker {
        unsafe fn intern(lib: &XcbLib, conn: *mut c_void, name: &str) -> Option<u32> {
            let cookie = unsafe { (lib.intern_atom)(conn, 0, name.len() as u16, name.as_ptr().cast()) };
            let reply = unsafe { (lib.intern_atom_reply)(conn, cookie, null_mut()) };
            if reply.is_null() {
                return None;
            }
            let atom = unsafe { (*reply).atom };
            unsafe { libc::free(reply.cast()) };
            (atom != 0).then_some(atom)
        }

        fn owner_of(&self, selection: u32) -> u32 {
            unsafe {
                let cookie = (self.lib.get_selection_owner)(self.conn, selection);
                let reply = (self.lib.get_selection_owner_reply)(self.conn, cookie, null_mut());
                if reply.is_null() {
                    return 0;
                }
                let owner = (*reply).owner;
                libc::free(reply.cast());
                owner
            }
        }

        fn take_ownership(&mut self, epoch: u64) {
            if lock_local().epoch > epoch {
                return;
            }
            unsafe {
                (self.lib.set_selection_owner)(self.conn, self.win, self.atoms.clipboard, XCB_CURRENT_TIME);
                (self.lib.flush)(self.conn);
            }
            self.owns_clipboard = true;
            self.owned_gen = epoch;
            self.last_ext_owner = self.win;
        }

        fn clear_ownership(&mut self, epoch: u64) {
            if lock_local().epoch > epoch {
                return;
            }
            unsafe {
                // Claim and immediately release so an external app's stale cut/copy is cleared too.
                (self.lib.set_selection_owner)(self.conn, self.win, self.atoms.clipboard, XCB_CURRENT_TIME);
                (self.lib.set_selection_owner)(self.conn, 0, self.atoms.clipboard, XCB_CURRENT_TIME);
                (self.lib.flush)(self.conn);
            }
            self.owns_clipboard = false;
            self.owned_gen = epoch;
            self.last_ext_owner = 0;
        }

        fn supported_targets(&self, payload: &LocalPayload) -> Vec<u32> {
            let a = &self.atoms;
            let mut v = vec![a.targets, a.timestamp, a.save_targets, a.multiple];
            match payload {
                LocalPayload::Files(_, _) => {
                    v.extend([
                        a.gnome_files,
                        a.mate_files,
                        a.kde_cut,
                        a.uri_list,
                        a.utf8_string,
                        a.text_plain_utf8,
                        a.text,
                        XCB_ATOM_STRING,
                    ]);
                }
                LocalPayload::Image(_) => {
                    v.push(a.image_png);
                }
                LocalPayload::None => {}
            }
            v
        }

        fn write_target_property(&self, requestor: u32, property: u32, target: u32, payload: &LocalPayload) -> bool {
            let a = &self.atoms;
            unsafe {
                if target == a.targets {
                    let targets = self.supported_targets(payload);
                    if targets.len() <= 4 {
                        return false;
                    }
                    (self.lib.change_property)(
                        self.conn,
                        XCB_PROP_MODE_REPLACE,
                        requestor,
                        property,
                        XCB_ATOM_ATOM,
                        32,
                        targets.len() as u32,
                        targets.as_ptr().cast(),
                    );
                    return true;
                }
                if target == a.timestamp {
                    let ts: u32 = 1;
                    (self.lib.change_property)(
                        self.conn,
                        XCB_PROP_MODE_REPLACE,
                        requestor,
                        property,
                        XCB_ATOM_INTEGER,
                        32,
                        1,
                        (&ts as *const u32).cast(),
                    );
                    return true;
                }
                if target == a.save_targets {
                    (self.lib.change_property)(
                        self.conn,
                        XCB_PROP_MODE_REPLACE,
                        requestor,
                        property,
                        XCB_ATOM_ATOM,
                        32,
                        0,
                        null(),
                    );
                    return true;
                }
                match payload {
                    LocalPayload::Files(paths, kind) => {
                        let bytes = if target == a.gnome_files || target == a.mate_files {
                            encode_gnome_copied_files(paths, *kind)
                        } else if target == a.uri_list {
                            encode_uri_list(paths)
                        } else if target == a.kde_cut {
                            vec![if *kind == Transfer::Move { b'1' } else { b'0' }]
                        } else if target == a.utf8_string
                            || target == a.text_plain_utf8
                            || target == a.text
                            || target == XCB_ATOM_STRING
                        {
                            encode_plain_paths(paths)
                        } else {
                            return false;
                        };
                        let prop_type = if target == a.text { a.utf8_string } else { target };
                        (self.lib.change_property)(
                            self.conn,
                            XCB_PROP_MODE_REPLACE,
                            requestor,
                            property,
                            prop_type,
                            8,
                            bytes.len() as u32,
                            bytes.as_ptr().cast(),
                        );
                        true
                    }
                    LocalPayload::Image(png_bytes) if target == a.image_png => {
                        (self.lib.change_property)(
                            self.conn,
                            XCB_PROP_MODE_REPLACE,
                            requestor,
                            property,
                            a.image_png,
                            8,
                            png_bytes.len() as u32,
                            png_bytes.as_ptr().cast(),
                        );
                        true
                    }
                    _ => false,
                }
            }
        }

        fn handle_selection_request(&self, req: SelectionRequestEvent) {
            let payload = lock_local().payload.clone();
            let dest_prop = if req.property == 0 { req.target } else { req.property };
            let ok = if req.selection != self.atoms.clipboard {
                false
            } else if req.target == self.atoms.multiple && req.property != 0 {
                self.fulfill_multiple(req.requestor, req.property, &payload)
            } else {
                self.write_target_property(req.requestor, dest_prop, req.target, &payload)
            };
            let notify = SelectionNotifyEvent {
                response_type: XCB_SELECTION_NOTIFY,
                pad0: 0,
                sequence: 0,
                time: req.time,
                requestor: req.requestor,
                selection: req.selection,
                target: req.target,
                property: if ok { dest_prop } else { 0 },
                pad1: [0; 2],
            };
            unsafe {
                (self.lib.send_event)(self.conn, 0, req.requestor, 0, (&notify as *const SelectionNotifyEvent).cast());
                (self.lib.flush)(self.conn);
            }
        }

        fn fulfill_multiple(&self, requestor: u32, property: u32, payload: &LocalPayload) -> bool {
            let Some((_, format, raw)) = self.read_property(requestor, property, false) else {
                return false;
            };
            if format != 32 || raw.len() % 8 != 0 {
                return false;
            }
            let mut pairs: Vec<u32> = raw
                .chunks_exact(4)
                .map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
                .collect();
            for pair in pairs.chunks_exact_mut(2) {
                let (target, prop) = (pair[0], pair[1]);
                if prop == 0 || !self.write_target_property(requestor, prop, target, payload) {
                    pair[1] = 0;
                }
            }
            unsafe {
                (self.lib.change_property)(
                    self.conn,
                    XCB_PROP_MODE_REPLACE,
                    requestor,
                    property,
                    XCB_ATOM_ATOM,
                    32,
                    pairs.len() as u32,
                    pairs.as_ptr().cast(),
                );
            }
            true
        }

        fn read_property(&self, window: u32, property: u32, delete: bool) -> Option<(u32, u8, Vec<u8>)> {
            unsafe {
                let cookie = (self.lib.get_property)(
                    self.conn,
                    u8::from(delete),
                    window,
                    property,
                    0, // XCB_GET_PROPERTY_TYPE_ANY
                    0,
                    16 * 1024 * 1024, // up to 64 MiB
                );
                let reply = (self.lib.get_property_reply)(self.conn, cookie, null_mut());
                if reply.is_null() {
                    return None;
                }
                let prop_type = (*reply).prop_type;
                let format = (*reply).format;
                let len = (self.lib.get_property_value_length)(reply).max(0) as usize;
                let ptr = (self.lib.get_property_value)(reply) as *const u8;
                let bytes = if len == 0 || ptr.is_null() {
                    Vec::new()
                } else {
                    std::slice::from_raw_parts(ptr, len).to_vec()
                };
                libc::free(reply.cast());
                Some((prop_type, format, bytes))
            }
        }

        fn handle_event(&mut self, ev: GenericEvent) {
            match ev.response_type & 0x7f {
                XCB_SELECTION_REQUEST => {
                    let req: SelectionRequestEvent = unsafe { std::mem::transmute_copy(&ev) };
                    self.handle_selection_request(req);
                }
                XCB_SELECTION_CLEAR => {
                    let clr: SelectionClearEvent = unsafe { std::mem::transmute_copy(&ev) };
                    if clr.selection == self.atoms.clipboard {
                        let mut local = lock_local();
                        if self.owns_clipboard && local.epoch == self.owned_gen {
                            self.owns_clipboard = false;
                            if !matches!(local.payload, LocalPayload::None) {
                                local.payload = LocalPayload::None;
                                drop(local);
                                let _ = bump_sequence();
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        fn poll_event(&self) -> Option<GenericEvent> {
            unsafe {
                let ptr = (self.lib.poll_for_event)(self.conn);
                if ptr.is_null() {
                    return None;
                }
                let ev = *ptr;
                libc::free(ptr.cast());
                Some(ev)
            }
        }

        fn wait_fd(&self, fd: c_int, max_wait: Duration) {
            let ms = max_wait.as_millis().min(500) as c_int;
            let mut pfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
            unsafe {
                let _ = libc::poll(&mut pfd, 1, ms.max(1));
            }
        }

        fn convert_target(&mut self, target: u32, timeout: Duration) -> Option<(u32, u8, Vec<u8>)> {
            let owner = self.owner_of(self.atoms.clipboard);
            if owner == 0 || owner == self.win {
                return None;
            }
            unsafe {
                (self.lib.delete_property)(self.conn, self.win, self.atoms.prop);
                (self.lib.convert_selection)(
                    self.conn,
                    self.win,
                    self.atoms.clipboard,
                    target,
                    self.atoms.prop,
                    XCB_CURRENT_TIME,
                );
                (self.lib.flush)(self.conn);
            }
            let fd = unsafe { (self.lib.get_file_descriptor)(self.conn) };
            let deadline = Instant::now() + timeout;
            let mut notify_prop = None;
            while notify_prop.is_none() {
                while let Some(ev) = self.poll_event() {
                    if (ev.response_type & 0x7f) == XCB_SELECTION_NOTIFY {
                        let sn: SelectionNotifyEvent = unsafe { std::mem::transmute_copy(&ev) };
                        if sn.selection == self.atoms.clipboard && sn.target == target {
                            notify_prop = Some(sn.property);
                            break;
                        }
                    }
                    self.handle_event(ev);
                }
                if notify_prop.is_some() {
                    break;
                }
                let now = Instant::now();
                if now >= deadline {
                    return None;
                }
                self.wait_fd(fd, deadline - now);
            }
            let prop = notify_prop?;
            if prop == 0 {
                return None;
            }
            let (prop_type, format, bytes) = self.read_property(self.win, prop, true)?;
            if prop_type != self.atoms.incr {
                return Some((prop_type, format, bytes));
            }
            // ICCCM INCR transfer (used by screenshots and large clipboards > ~256 KiB).
            let mut out = Vec::new();
            let incr_deadline = Instant::now() + Duration::from_millis(800);
            loop {
                let mut saw_new_value = false;
                while let Some(ev) = self.poll_event() {
                    if (ev.response_type & 0x7f) == XCB_PROPERTY_NOTIFY {
                        let pn: PropertyNotifyEvent = unsafe { std::mem::transmute_copy(&ev) };
                        if pn.window == self.win && pn.atom == prop && pn.state == XCB_PROPERTY_NEW_VALUE {
                            saw_new_value = true;
                            break;
                        }
                    } else {
                        self.handle_event(ev);
                    }
                }
                if saw_new_value {
                    let Some((chunk_type, chunk_fmt, chunk)) = self.read_property(self.win, prop, true) else {
                        return None;
                    };
                    if chunk.is_empty() {
                        return Some((chunk_type, chunk_fmt, out));
                    }
                    if out.len() + chunk.len() > 64 * 1024 * 1024 {
                        return None;
                    }
                    out.extend_from_slice(&chunk);
                    continue;
                }
                let now = Instant::now();
                if now >= incr_deadline {
                    return None;
                }
                self.wait_fd(fd, incr_deadline - now);
            }
        }

        fn refresh_external_targets(&mut self) {
            let owner = self.owner_of(self.atoms.clipboard);
            if owner == self.win {
                self.last_ext_owner = self.win;
                return;
            }
            if owner == 0 {
                let was_some = EXT_HAS_FILES.swap(false, Ordering::Relaxed)
                    | EXT_HAS_CONTENT.swap(false, Ordering::Relaxed);
                if self.last_ext_owner != 0 || was_some {
                    self.last_ext_owner = 0;
                    let _ = bump_sequence();
                }
                return;
            }
            let owner_changed = owner != self.last_ext_owner;
            self.last_ext_owner = owner;
            let (mut has_files, mut has_content) = (false, false);
            if let Some((_, format, raw)) = self.convert_target(self.atoms.targets, Duration::from_millis(120))
                && format == 32
            {
                let a = &self.atoms;
                for chunk in raw.chunks_exact(4) {
                    let atom = u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                    if atom == a.gnome_files || atom == a.mate_files || atom == a.uri_list {
                        has_files = true;
                    } else if atom == a.image_png
                        || atom == a.utf8_string
                        || atom == a.text_plain_utf8
                        || atom == a.text
                        || atom == XCB_ATOM_STRING
                    {
                        has_content = true;
                    }
                }
            }
            let prev_files = EXT_HAS_FILES.swap(has_files, Ordering::Relaxed);
            let prev_content = EXT_HAS_CONTENT.swap(has_content, Ordering::Relaxed);
            if owner_changed || prev_files != has_files || prev_content != has_content {
                let _ = bump_sequence();
            }
        }

        fn fetch_files_impl(&mut self) -> Option<(Vec<PathBuf>, Transfer)> {
            let a = self.atoms;
            for target in [a.gnome_files, a.mate_files] {
                if let Some((_, _, bytes)) = self.convert_target(target, Duration::from_millis(200))
                    && let Some(parsed) = parse_gnome_copied_files(&bytes)
                {
                    EXT_HAS_FILES.store(true, Ordering::Relaxed);
                    return Some(parsed);
                }
            }
            if let Some((_, _, bytes)) = self.convert_target(a.uri_list, Duration::from_millis(200)) {
                let kde = self.convert_target(a.kde_cut, Duration::from_millis(80)).map(|(_, _, b)| b);
                if let Some(parsed) = parse_uri_list(&bytes, kde.as_deref()) {
                    EXT_HAS_FILES.store(true, Ordering::Relaxed);
                    return Some(parsed);
                }
            }
            None
        }

        fn fetch_content_impl(&mut self) -> Option<Content> {
            let a = self.atoms;
            for target in [a.utf8_string, a.text_plain_utf8, a.text, XCB_ATOM_STRING] {
                if let Some((_, _, bytes)) = self.convert_target(target, Duration::from_millis(180)) {
                    let s = String::from_utf8_lossy(&bytes).into_owned();
                    if !s.trim().is_empty() {
                        return Some(Content::Text(s));
                    }
                }
            }
            if let Some((_, _, bytes)) = self.convert_target(a.image_png, Duration::from_millis(300))
                && !bytes.is_empty()
            {
                return Some(Content::Png(bytes));
            }
            None
        }

        fn flush_to_manager(&mut self) {
            if !self.owns_clipboard || matches!(lock_local().payload, LocalPayload::None) {
                return;
            }
            if self.owner_of(self.atoms.clipboard_manager) == 0 {
                return;
            }
            unsafe {
                (self.lib.delete_property)(self.conn, self.win, self.atoms.prop);
                (self.lib.convert_selection)(
                    self.conn,
                    self.win,
                    self.atoms.clipboard_manager,
                    self.atoms.save_targets,
                    0,
                    XCB_CURRENT_TIME,
                );
                (self.lib.flush)(self.conn);
            }
            let fd = unsafe { (self.lib.get_file_descriptor)(self.conn) };
            let deadline = Instant::now() + Duration::from_millis(220);
            loop {
                while let Some(ev) = self.poll_event() {
                    if (ev.response_type & 0x7f) == XCB_SELECTION_NOTIFY {
                        let sn: SelectionNotifyEvent = unsafe { std::mem::transmute_copy(&ev) };
                        if sn.selection == self.atoms.clipboard_manager && sn.target == self.atoms.save_targets {
                            return;
                        }
                    }
                    self.handle_event(ev);
                }
                let now = Instant::now();
                if now >= deadline {
                    return;
                }
                self.wait_fd(fd, deadline - now);
            }
        }
    }

    fn worker_main(lib: &'static XcbLib, read_fd: c_int, rx: Receiver<Cmd>, ready: SyncSender<bool>) {
        let conn = unsafe { (lib.connect)(null(), null_mut()) };
        if conn.is_null() || unsafe { (lib.connection_has_error)(conn) } != 0 {
            if !conn.is_null() {
                unsafe { (lib.disconnect)(conn) };
            }
            unsafe { libc::close(read_fd) };
            let _ = ready.send(false);
            return;
        }
        let setup = unsafe { (lib.get_setup)(conn) };
        let iter = unsafe { (lib.setup_roots_iterator)(setup) };
        if iter.rem <= 0 || iter.data.is_null() {
            unsafe {
                (lib.disconnect)(conn);
                libc::close(read_fd);
            }
            let _ = ready.send(false);
            return;
        }
        let root = unsafe { *iter.data };
        let win = unsafe { (lib.generate_id)(conn) };
        let mask_val = [XCB_EVENT_MASK_PROPERTY_CHANGE];
        unsafe {
            (lib.create_window)(
                conn,
                0,
                win,
                root,
                0,
                0,
                1,
                1,
                0,
                XCB_WINDOW_CLASS_INPUT_ONLY,
                0,
                XCB_CW_EVENT_MASK,
                mask_val.as_ptr(),
            );
            (lib.flush)(conn);
        }

        let intern = |s: &str| unsafe { Worker::intern(lib, conn, s) };
        let Some(atoms) = (|| -> Option<Atoms> {
            Some(Atoms {
                clipboard: intern("CLIPBOARD")?,
                clipboard_manager: intern("CLIPBOARD_MANAGER")?,
                save_targets: intern("SAVE_TARGETS")?,
                targets: intern("TARGETS")?,
                timestamp: intern("TIMESTAMP")?,
                multiple: intern("MULTIPLE")?,
                incr: intern("INCR")?,
                gnome_files: intern("x-special/gnome-copied-files")?,
                mate_files: intern("x-special/mate-copied-files")?,
                kde_cut: intern("application/x-kde-cutselection")?,
                uri_list: intern("text/uri-list")?,
                utf8_string: intern("UTF8_STRING")?,
                text_plain_utf8: intern("text/plain;charset=utf-8")?,
                text: intern("TEXT")?,
                image_png: intern("image/png")?,
                prop: intern("RF_CLIPBOARD_DATA")?,
            })
        })() else {
            unsafe {
                (lib.disconnect)(conn);
                libc::close(read_fd);
            }
            let _ = ready.send(false);
            return;
        };

        let mut worker = Worker {
            lib,
            conn,
            win,
            atoms,
            last_ext_owner: 0,
            owns_clipboard: false,
            owned_gen: 0,
        };
        worker.refresh_external_targets();
        let _ = ready.send(true);

        let xcb_fd = unsafe { (lib.get_file_descriptor)(conn) };
        let mut last_probe = Instant::now();
        loop {
            while let Some(ev) = worker.poll_event() {
                worker.handle_event(ev);
            }
            if unsafe { (lib.connection_has_error)(conn) } != 0 {
                break;
            }
            let mut disconnected = false;
            loop {
                match rx.try_recv() {
                    Ok(Cmd::Publish(epoch)) => worker.take_ownership(epoch),
                    Ok(Cmd::Clear(epoch)) => worker.clear_ownership(epoch),
                    Ok(Cmd::FetchFiles(reply)) => {
                        let _ = reply.send(worker.fetch_files_impl());
                    }
                    Ok(Cmd::FetchContent(reply)) => {
                        let _ = reply.send(worker.fetch_content_impl());
                    }
                    Ok(Cmd::FlushExit(reply)) => {
                        worker.flush_to_manager();
                        let _ = reply.send(());
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
            if disconnected {
                break;
            }
            if !worker.owns_clipboard && last_probe.elapsed() >= Duration::from_millis(450) {
                worker.refresh_external_targets();
                last_probe = Instant::now();
            }

            let timeout_ms: c_int = if worker.owns_clipboard { -1 } else { 500 };
            let mut pfds = [
                libc::pollfd { fd: xcb_fd, events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: read_fd, events: libc::POLLIN, revents: 0 },
            ];
            let rc = unsafe { libc::poll(pfds.as_mut_ptr(), 2, timeout_ms) };
            if rc > 0 && (pfds[1].revents & libc::POLLIN) != 0 {
                let mut drain = [0u8; 64];
                while unsafe { libc::read(read_fd, drain.as_mut_ptr().cast(), drain.len()) } > 0 {}
            }
        }
        unsafe {
            (lib.disconnect)(conn);
            libc::close(read_fd);
        }
    }

    #[cfg(test)]
    pub(crate) fn independent_handle_for_test() -> Option<Handle> {
        start()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static CLIP_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn files_put_on_the_clipboard_come_back_with_how_they_go() {
        let _g = CLIP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let before = sequence();
        set_files(0, &[PathBuf::from("/a"), PathBuf::from("/b c")], Transfer::Move).unwrap();
        assert!(sequence() != before && has_files() && can_paste());
        assert_eq!(get_files(0).unwrap(), Some((vec![PathBuf::from("/a"), PathBuf::from("/b c")], Transfer::Move)));
        set_files(0, &[], Transfer::Copy).unwrap();
        assert!(!has_files(), "nothing copied is an empty clipboard");
        set_files(0, &[PathBuf::from("/a")], Transfer::Copy).unwrap();
        clear(0).unwrap();
        assert_eq!(get_files(0).unwrap(), None);
    }

    #[test]
    fn gnome_and_kde_uri_formats_preserve_spaces_unicode_and_cut_vs_copy() {
        let paths = vec![PathBuf::from("/home/jorge/Mis Documentos/foto 1.png"), PathBuf::from("/tmp/göl #2.txt")];
        let gnome_cut = encode_gnome_copied_files(&paths, Transfer::Move);
        assert_eq!(parse_gnome_copied_files(&gnome_cut), Some((paths.clone(), Transfer::Move)));

        let gnome_copy = encode_gnome_copied_files(&paths, Transfer::Copy);
        assert_eq!(parse_gnome_copied_files(&gnome_copy), Some((paths.clone(), Transfer::Copy)));

        let uris = encode_uri_list(&paths);
        assert_eq!(parse_uri_list(&uris, None), Some((paths.clone(), Transfer::Copy)));
        assert_eq!(parse_uri_list(&uris, Some(b"1")), Some((paths.clone(), Transfer::Move)));
        assert_eq!(parse_uri_list(b"# comment\r\nfile://localhost/tmp/a%20b\r\n", Some(b"0")), Some((vec![PathBuf::from("/tmp/a b")], Transfer::Copy)));
    }

    #[test]
    fn images_round_trip_and_x11_peer_reads_published_files() {
        let _g = CLIP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let rgba = vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255];
        set_image(0, 2, 2, &rgba, &[]).unwrap();
        assert!(!has_files() && can_paste());
        match get_content(0).unwrap() {
            Some(Content::Png(png_bytes)) => assert!(png_bytes.starts_with(b"\x89PNG"), "valid PNG header"),
            _ => panic!("expected PNG content from clipboard"),
        }

        // When X11 is active on this machine, verify an independent X11 client reads our published files over XCB selections!
        if std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
            && let Some(peer) = x11::independent_handle_for_test()
        {
            let expected = vec![PathBuf::from("/tmp/rf-x11-test-1.txt"), PathBuf::from("/tmp/rf x11 test 2.txt")];
            set_files(0, &expected, Transfer::Move).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(40));
            let fetched = peer.fetch_files();
            assert_eq!(fetched, Some((expected, Transfer::Move)));
        }
        clear(0).unwrap();
    }
}
