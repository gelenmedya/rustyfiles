//! Pure-Rust client for the local ADB server (`127.0.0.1:5037`): smart-socket framing,
//! `SYNC v2` (`STA2`, `LIS2`, falling back to `STAT` / `LIST` on older Android builds),
//! `RECV` downloads written atomically through a temporary `.part` file, and `shell:`
//! (`shell,v2,raw:` with `v1` fallback) with strict POSIX single-quoting (issue 1677).
//!
//! Nothing here starts `adb` or reads settings: callers pass the server's `SocketAddr`
//! (`DEFAULT_ADDR` in production, an ephemeral `127.0.0.1:0` port in unit tests), and
//! every network call uses bounded connect/read/write timeouts off the UI thread.

use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::entry::{Entry, EntryKind, attrs};

/// Default address of the local ADB server.
pub const DEFAULT_ADDR: SocketAddr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 5037));

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const IO_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;

const S_IFMT: u32 = 0o170000;
const S_IFDIR: u32 = 0o040000;
const S_IFLNK: u32 = 0o120000;

static PART_SEQ: AtomicU64 = AtomicU64::new(1);

/// True when `p` is an `adb://` location (including the bare `adb://` device list).
/// Byte-safe: never slices inside a multi-byte UTF-8 character (`C:\Öğrenci`).
pub fn is_adb(p: &Path) -> bool {
    p.to_str().is_some_and(is_adb_str)
}

/// True when `s` starts with `adb://` (any ASCII letter case).
pub fn is_adb_str(s: &str) -> bool {
    s.as_bytes().get(..6).is_some_and(|b| b.eq_ignore_ascii_case(b"adb://"))
}

/// What an `adb://` address points to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdbTarget {
    /// `adb://`: the list of connected Android devices.
    Devices,
    /// `adb://<serial>/path` on a specific device (`adb://<serial>` defaults to `/sdcard`).
    Path {
        serial: String,
        /// Canonical POSIX path on the device: always starts with `/`, no trailing `/` except `"/"`.
        path: String,
    },
}

impl AdbTarget {
    pub fn parse(url: &str) -> Option<AdbTarget> {
        if !is_adb_str(url) || url.chars().any(char::is_control) {
            return None;
        }
        let rest = url[6..].replace('\\', "/");
        if rest.is_empty() {
            return Some(AdbTarget::Devices);
        }
        let (serial, raw_path) = match rest.find('/') {
            Some(i) => (&rest[..i], Some(&rest[i..])),
            None => (rest.as_str(), None),
        };
        if serial.is_empty() {
            return None;
        }
        let path = match raw_path {
            None => "/sdcard".to_string(),
            Some(p) => clean_device_path(p),
        };
        Some(AdbTarget::Path { serial: serial.to_string(), path })
    }
}

fn clean_device_path(raw: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    if parts.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", parts.join("/"))
    }
}

/// Normalises an `adb://` location for `Location::cleaned`: backslashes added by `Path::join`
/// become slashes, `.` and `..` resolve inside the device path, and a bare `adb://<serial>`
/// expands to `adb://<serial>/sdcard` while `adb://<serial>/` stays at the device root `/`.
pub fn clean_adb_url(s: &str) -> Option<String> {
    match AdbTarget::parse(s)? {
        AdbTarget::Devices => Some("adb://".to_string()),
        AdbTarget::Path { serial, path } => {
            if path == "/" {
                Some(format!("adb://{serial}/"))
            } else {
                Some(format!("adb://{serial}{path}"))
            }
        }
    }
}

/// Parent of an `adb://` location for the Up button:
/// `adb://SER/a/b` -> `Some(Some("adb://SER/a"))`,
/// `adb://SER/sdcard` -> `Some(Some("adb://SER/"))`,
/// `adb://SER/` -> `Some(Some("adb://"))`,
/// `adb://` -> `Some(None)` (goes to `Location::Home`).
/// Returns `None` when `s` is not an `adb://` address.
pub fn adb_parent_url(s: &str) -> Option<Option<String>> {
    if !is_adb_str(s) {
        return None;
    }
    let Some(target) = AdbTarget::parse(s) else {
        return Some(None);
    };
    match target {
        AdbTarget::Devices => Some(None),
        AdbTarget::Path { serial, path } => {
            // Bare `adb://SER` (before cleaning) parses as `/sdcard`, whose parent is device root `/`;
            // if someone passed `adb://SER/` (`path == "/"`), its parent is the device list `adb://`.
            if path == "/" {
                return Some(Some("adb://".to_string()));
            }
            let parent = match path.rsplit_once('/') {
                Some(("", _)) | None => "/",
                Some((head, _)) => head,
            };
            if parent == "/" {
                Some(Some(format!("adb://{serial}/")))
            } else {
                Some(Some(format!("adb://{serial}{parent}")))
            }
        }
    }
}

/// Quotes a single argument for Android's POSIX `/system/bin/sh` (`shell:`): wrapped in `'...'`
/// with every `'` turned into `'\''`, so spaces, `"`, `$VAR`, `$(...)`, backticks, glob stars,
/// semicolons and newlines are never interpreted by the shell. NUL bytes are refused because a
/// C command line truncates at `\0` (issue 1677).
pub fn shell_quote(arg: &str) -> io::Result<String> {
    if arg.contains('\0') {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "ADB shell argument cannot contain a NUL byte"));
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('\'');
    for ch in arg.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    Ok(out)
}

/// One device reported by `host:devices-l`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdbDevice {
    pub serial: String,
    /// `"device"`, `"unauthorized"`, `"offline"`, `"bootloader"`, `"recovery"`, ...
    pub state: String,
    pub model: Option<String>,
    pub device: Option<String>,
}

impl AdbDevice {
    pub fn is_online(&self) -> bool {
        self.state == "device"
    }

    /// Friendly label for listings: `"LM_V450 (LMV450VM6221ccc0)"` when the model is known.
    pub fn display_label(&self) -> String {
        match self.model.as_deref().filter(|m| !m.is_empty()) {
            Some(m) => format!("{} ({})", m.replace('_', " "), self.serial),
            None => self.serial.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Features {
    pub stat_v2: bool,
    pub ls_v2: bool,
    pub shell_v2: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, Copy)]
struct SyncStat {
    error: u32,
    mode: u32,
    size: u64,
    mtime: i64,
}

impl SyncStat {
    fn is_dir(self) -> bool {
        (self.mode & S_IFMT) == S_IFDIR
    }
    fn is_symlink(self) -> bool {
        (self.mode & S_IFMT) == S_IFLNK
    }
}

fn connect(addr: SocketAddr) -> io::Result<TcpStream> {
    let stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)?;
    let _ = stream.set_nodelay(true);
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    Ok(stream)
}

fn map_adb_fail(msg: &str) -> io::Error {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("unauthorized") {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Allow USB debugging on the Android device (device unauthorized)",
        )
    } else if lower.contains("offline") {
        io::Error::new(io::ErrorKind::NotConnected, "The Android device is offline")
    } else if lower.contains("not found") {
        io::Error::new(io::ErrorKind::NotFound, msg.to_string())
    } else {
        io::Error::other(msg.to_string())
    }
}

fn map_android_errno(errno: u32, path: &str) -> io::Error {
    let (kind, why) = match errno {
        1 | 13 => (io::ErrorKind::PermissionDenied, "Permission denied"),
        2 => (io::ErrorKind::NotFound, "No such file or directory"),
        17 => (io::ErrorKind::AlreadyExists, "File exists"),
        20 => (io::ErrorKind::InvalidInput, "Not a directory"),
        21 => (io::ErrorKind::InvalidInput, "Is a directory"),
        28 => (io::ErrorKind::StorageFull, "No space left on device"),
        30 => (io::ErrorKind::PermissionDenied, "Read-only file system"),
        _ => (io::ErrorKind::Other, "Device error"),
    };
    if errno == 0 || matches!(errno, 1 | 2 | 13 | 17 | 20 | 21 | 28 | 30) {
        io::Error::new(kind, format!("{path}: {why}"))
    } else {
        io::Error::new(kind, format!("{path}: {why} (errno {errno})"))
    }
}

fn send_request(stream: &mut TcpStream, cmd: &str) -> io::Result<()> {
    if cmd.len() > 0xFFFF {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "ADB request is too long"));
    }
    let header = format!("{:04x}", cmd.len());
    stream.write_all(header.as_bytes())?;
    stream.write_all(cmd.as_bytes())?;
    stream.flush()?;

    let mut status = [0u8; 4];
    stream.read_exact(&mut status).map_err(lost_on_eof)?;
    match &status {
        b"OKAY" => Ok(()),
        b"FAIL" => {
            let msg = String::from_utf8_lossy(&read_hex_frame(stream)?).into_owned();
            Err(map_adb_fail(msg.trim()))
        }
        other => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unexpected ADB status: {:?}", String::from_utf8_lossy(other)),
        )),
    }
}

fn read_hex_frame(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut hex = [0u8; 4];
    stream.read_exact(&mut hex).map_err(lost_on_eof)?;
    let s = std::str::from_utf8(&hex)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid ADB frame length"))?;
    let len = usize::from_str_radix(s, 16)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid ADB hex length"))?;
    if len > MAX_FRAME_LEN {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "ADB frame exceeds limit"));
    }
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf).map_err(lost_on_eof)?;
    Ok(buf)
}

fn lost_on_eof(e: io::Error) -> io::Error {
    if e.kind() == io::ErrorKind::UnexpectedEof {
        io::Error::new(
            io::ErrorKind::ConnectionAborted,
            "Connection to the Android device was lost before the operation finished",
        )
    } else {
        e
    }
}

/// Parses `host:devices-l` text into structured device entries.
pub fn parse_devices_l(text: &str) -> Vec<AdbDevice> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut tokens = line.split_whitespace();
        let (Some(serial), Some(state)) = (tokens.next(), tokens.next()) else { continue };
        let mut model = None;
        let mut device = None;
        for tok in tokens {
            if let Some(v) = tok.strip_prefix("model:") {
                model = Some(v.to_string());
            } else if let Some(v) = tok.strip_prefix("device:") {
                device = Some(v.to_string());
            }
        }
        out.push(AdbDevice { serial: serial.to_string(), state: state.to_string(), model, device });
    }
    out
}

/// Lists all devices known to the ADB server at `addr`.
pub fn list_devices(addr: SocketAddr) -> io::Result<Vec<AdbDevice>> {
    let mut stream = connect(addr)?;
    send_request(&mut stream, "host:devices-l")?;
    let payload = read_hex_frame(&mut stream)?;
    Ok(parse_devices_l(&String::from_utf8_lossy(&payload)))
}

/// Queries the features negotiated between the ADB server and `serial`.
pub fn device_features(addr: SocketAddr, serial: &str) -> io::Result<Features> {
    let mut stream = connect(addr)?;
    send_request(&mut stream, &format!("host-serial:{serial}:features"))?;
    let payload = read_hex_frame(&mut stream)?;
    let text = String::from_utf8_lossy(&payload);
    let mut f = Features::default();
    for item in text.split(',') {
        match item.trim() {
            "stat_v2" => f.stat_v2 = true,
            "ls_v2" => f.ls_v2 = true,
            "shell_v2" => f.shell_v2 = true,
            _ => {}
        }
    }
    Ok(f)
}

/// Runs a POSIX shell command on `serial` and returns its exit code, stdout and stderr.
/// Uses `shell,v2,raw:` when supported so stdout/stderr and the exit status arrive framed;
/// falls back to plain `shell:` with an exit-status trailer on older Android releases.
pub fn run_shell(addr: SocketAddr, serial: &str, has_shell_v2: bool, command: &str) -> io::Result<ShellOutput> {
    if command.contains('\0') {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "ADB shell command cannot contain NUL"));
    }
    let mut stream = connect(addr)?;
    send_request(&mut stream, &format!("host:transport:{serial}"))?;
    if has_shell_v2 {
        send_request(&mut stream, &format!("shell,v2,raw:{command}"))?;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        loop {
            let mut hdr = [0u8; 5];
            stream.read_exact(&mut hdr).map_err(lost_on_eof)?;
            let id = hdr[0];
            let len = u32::from_le_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
            if len > MAX_FRAME_LEN {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "ADB shell_v2 packet exceeds limit"));
            }
            let mut buf = vec![0u8; len];
            stream.read_exact(&mut buf).map_err(lost_on_eof)?;
            match id {
                1 => stdout.extend_from_slice(&buf),
                2 => stderr.extend_from_slice(&buf),
                3 => {
                    let code = buf.first().copied().map_or(1, i32::from);
                    return Ok(ShellOutput {
                        exit_code: code,
                        stdout: String::from_utf8_lossy(&stdout).into_owned(),
                        stderr: String::from_utf8_lossy(&stderr).into_owned(),
                    });
                }
                _ => {}
            }
        }
    } else {
        const MARK: &str = "__RF_ADB_EXIT__:";
        // Use POSIX/mksh builtin `echo` (not `printf`, which older Android builds without Toybox lack).
        let wrapped = format!("{command}\n__rf_rc=$?\necho\necho {MARK}$__rf_rc");
        send_request(&mut stream, &format!("shell:{wrapped}"))?;
        let mut raw = Vec::new();
        stream.take(MAX_FRAME_LEN as u64).read_to_end(&mut raw)?;
        let text = String::from_utf8_lossy(&raw);
        let Some(pos) = text.rfind(MARK) else {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "Connection to the Android device was lost before the shell command finished",
            ));
        };
        let after = &text[pos + MARK.len()..];
        let code_str = after.lines().next().unwrap_or("").trim();
        let code: i32 = code_str.parse().map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "invalid exit status from ADB shell")
        })?;
        let out = text[..pos].trim_end_matches(['\r', '\n']).to_string();
        Ok(ShellOutput { exit_code: code, stdout: out, stderr: String::new() })
    }
}

struct SyncSession {
    stream: TcpStream,
    features: Features,
}

impl SyncSession {
    fn open(addr: SocketAddr, serial: &str, features: Features) -> io::Result<Self> {
        let mut stream = connect(addr)?;
        send_request(&mut stream, &format!("host:transport:{serial}"))?;
        send_request(&mut stream, "sync:")?;
        Ok(Self { stream, features })
    }

    fn send_cmd(&mut self, id: &[u8; 4], path: &str) -> io::Result<()> {
        let bytes = path.as_bytes();
        let len = u32::try_from(bytes.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "ADB sync path is too long"))?;
        self.stream.write_all(id)?;
        self.stream.write_all(&len.to_le_bytes())?;
        self.stream.write_all(bytes)?;
        self.stream.flush()
    }

    fn read_sync_fail(&mut self) -> io::Result<io::Error> {
        let mut len_bytes = [0u8; 4];
        self.stream.read_exact(&mut len_bytes).map_err(lost_on_eof)?;
        let len = u32::from_le_bytes(len_bytes) as usize;
        if len > MAX_FRAME_LEN {
            return Ok(io::Error::new(io::ErrorKind::InvalidData, "ADB sync FAIL message too large"));
        }
        let mut buf = vec![0u8; len];
        self.stream.read_exact(&mut buf).map_err(lost_on_eof)?;
        Ok(io::Error::other(String::from_utf8_lossy(&buf).into_owned()))
    }

    /// `stat(path)` on the device (follows symlinks on `STA2`, falls back to `STAT` v1).
    fn stat(&mut self, path: &str) -> io::Result<SyncStat> {
        if self.features.stat_v2 {
            self.send_cmd(b"STA2", path)?;
            let mut tag = [0u8; 4];
            self.stream.read_exact(&mut tag).map_err(lost_on_eof)?;
            if &tag == b"FAIL" {
                return Err(self.read_sync_fail()?);
            }
            if &tag != b"STA2" {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "unexpected ADB STA2 tag"));
            }
            let mut body = [0u8; 68];
            self.stream.read_exact(&mut body).map_err(lost_on_eof)?;
            Ok(parse_stat_v2(&body))
        } else {
            self.send_cmd(b"STAT", path)?;
            let mut tag = [0u8; 4];
            self.stream.read_exact(&mut tag).map_err(lost_on_eof)?;
            if &tag == b"FAIL" {
                return Err(self.read_sync_fail()?);
            }
            if &tag != b"STAT" {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "unexpected ADB STAT tag"));
            }
            let mut body = [0u8; 12];
            self.stream.read_exact(&mut body).map_err(lost_on_eof)?;
            let mode = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            let size = u64::from(u32::from_le_bytes([body[4], body[5], body[6], body[7]]));
            let mtime = i64::from(u32::from_le_bytes([body[8], body[9], body[10], body[11]]));
            let error = if mode == 0 && size == 0 && mtime == 0 { 2 } else { 0 };
            Ok(SyncStat { error, mode, size, mtime })
        }
    }

    fn quit(mut self) {
        let _ = self.stream.write_all(b"QUIT\0\0\0\0");
        let _ = self.stream.flush();
    }
}

fn parse_stat_v2(body: &[u8; 68]) -> SyncStat {
    let error = u32::from_le_bytes(body[0..4].try_into().unwrap());
    let mode = u32::from_le_bytes(body[20..24].try_into().unwrap());
    let size = u64::from_le_bytes(body[36..44].try_into().unwrap());
    let mtime = i64::from_le_bytes(body[52..60].try_into().unwrap());
    SyncStat { error, mode, size, mtime }
}

struct RawDent {
    name: String,
    stat: SyncStat,
}

fn join_posix(dir: &str, name: &str) -> String {
    if dir == "/" { format!("/{name}") } else { format!("{dir}/{name}") }
}

/// Lists the directory `path` on `serial` through `ADB SYNC` (`LIS2` 64-bit, or `LIST` v1).
///
/// `LIS2` returns `DONE` with zero entries when `opendir` fails (`ENOENT`, `EACCES`, `ENOTDIR`),
/// and reports symlinks (`sdcard -> /storage/self/primary`) via `lstat` (`S_IFLNK`). So we:
/// 1. `STA2` `path` first to fail fast on missing paths or non-directories;
/// 2. Resolve any `S_IFLNK` child via `STA2` on the same open `sync:` stream so symlinked folders
///    like `/sdcard` open as directories and wear Explorer's link arrow;
/// 3. When `LIS2` yields zero raw entries (not even `.`), check `[ -r path ]` so unreadable
///    folders like `/data` report `Permission denied` instead of looking empty.
pub fn list_dir(addr: SocketAddr, serial: &str, path: &str) -> io::Result<Vec<Entry>> {
    let features = device_features(addr, serial)?;
    let mut sync = SyncSession::open(addr, serial, features)?;

    let dir_stat = sync.stat(path)?;
    if dir_stat.error != 0 {
        return Err(map_android_errno(dir_stat.error, path));
    }
    // SYNC v1 (`STAT`) calls `lstat()`, so symlinked folders like `/sdcard` report `S_IFLNK`;
    // `LIST` follows symlinks (`opendir`), so only reject non-symlinks up front on v1.
    if !dir_stat.is_dir() && (features.stat_v2 || !dir_stat.is_symlink()) {
        return Err(map_android_errno(20, path));
    }

    let mut raw_count: usize = 0;
    let mut items: Vec<RawDent> = Vec::new();
    if features.ls_v2 {
        sync.send_cmd(b"LIS2", path)?;
        loop {
            let mut tag = [0u8; 4];
            sync.stream.read_exact(&mut tag).map_err(lost_on_eof)?;
            match &tag {
                b"DONE" => {
                    let mut pad = [0u8; 72];
                    sync.stream.read_exact(&mut pad).map_err(lost_on_eof)?;
                    break;
                }
                b"DNT2" => {
                    let mut hdr = [0u8; 72];
                    sync.stream.read_exact(&mut hdr).map_err(lost_on_eof)?;
                    let stat_bytes: &[u8; 68] = hdr[0..68].try_into().unwrap();
                    let stat = parse_stat_v2(stat_bytes);
                    let namelen = u32::from_le_bytes(hdr[68..72].try_into().unwrap()) as usize;
                    if namelen > MAX_FRAME_LEN {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "ADB DNT2 name exceeds limit"));
                    }
                    let mut name_buf = vec![0u8; namelen];
                    sync.stream.read_exact(&mut name_buf).map_err(lost_on_eof)?;
                    raw_count += 1;
                    let name = String::from_utf8_lossy(&name_buf).into_owned();
                    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) {
                        continue;
                    }
                    items.push(RawDent { name, stat });
                }
                b"FAIL" => return Err(sync.read_sync_fail()?),
                _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "unexpected ADB LIS2 tag")),
            }
        }
    } else {
        sync.send_cmd(b"LIST", path)?;
        loop {
            let mut tag = [0u8; 4];
            sync.stream.read_exact(&mut tag).map_err(lost_on_eof)?;
            match &tag {
                b"DONE" => {
                    let mut pad = [0u8; 16];
                    sync.stream.read_exact(&mut pad).map_err(lost_on_eof)?;
                    break;
                }
                b"DENT" => {
                    let mut hdr = [0u8; 16];
                    sync.stream.read_exact(&mut hdr).map_err(lost_on_eof)?;
                    let mode = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
                    let size = u64::from(u32::from_le_bytes(hdr[4..8].try_into().unwrap()));
                    let mtime = i64::from(u32::from_le_bytes(hdr[8..12].try_into().unwrap()));
                    let namelen = u32::from_le_bytes(hdr[12..16].try_into().unwrap()) as usize;
                    if namelen > MAX_FRAME_LEN {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "ADB DENT name exceeds limit"));
                    }
                    let mut name_buf = vec![0u8; namelen];
                    sync.stream.read_exact(&mut name_buf).map_err(lost_on_eof)?;
                    raw_count += 1;
                    let name = String::from_utf8_lossy(&name_buf).into_owned();
                    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) {
                        continue;
                    }
                    items.push(RawDent { name, stat: SyncStat { error: 0, mode, size, mtime } });
                }
                b"FAIL" => return Err(sync.read_sync_fail()?),
                _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "unexpected ADB LIST tag")),
            }
        }
    }

    let mut entries = Vec::with_capacity(items.len());
    for item in items {
        let is_link = item.stat.is_symlink();
        let resolved = if is_link && features.stat_v2 {
            match sync.stat(&join_posix(path, &item.name)) {
                Ok(target) if target.error == 0 => target,
                _ => item.stat,
            }
        } else {
            item.stat
        };
        let is_dir = resolved.is_dir();
        let mut entry_attrs = if is_dir { attrs::DIRECTORY } else { 0 };
        if item.name.starts_with('.') {
            entry_attrs |= attrs::HIDDEN;
        }
        if is_link {
            entry_attrs |= attrs::REPARSE_POINT;
        }
        if resolved.mode != 0 && (resolved.mode & 0o222) == 0 {
            entry_attrs |= attrs::READONLY;
        }
        let modified_ms = resolved.mtime.max(0).saturating_mul(1000);
        let size = if is_dir { 0 } else { resolved.size };
        let mut entry = Entry::new(
            &item.name,
            if is_dir { EntryKind::Dir } else { EntryKind::File },
            size,
            modified_ms,
            0,
            entry_attrs,
        );
        entry.link = is_link;
        entries.push(entry);
    }
    sync.quit();

    if raw_count == 0 {
        if !features.stat_v2 && dir_stat.is_symlink() {
            let is_dir = format!("[ -d {} ]", shell_quote(path)?);
            let out = run_shell(addr, serial, features.shell_v2, &is_dir)?;
            if out.exit_code != 0 {
                return Err(map_android_errno(20, path));
            }
        }
        let check = format!("[ -r {} ]", shell_quote(path)?);
        let out = run_shell(addr, serial, features.shell_v2, &check)?;
        if out.exit_code != 0 {
            return Err(map_android_errno(13, path));
        }
    }

    Ok(entries)
}

struct PartGuard {
    path: PathBuf,
    committed: bool,
}

impl PartGuard {
    fn new(dest: &Path) -> io::Result<Self> {
        let parent = dest.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;
        let leaf = dest.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
        let seq = PART_SEQ.fetch_add(1, Ordering::Relaxed);
        let part_name = format!(".{leaf}.rf-part-{}-{seq}", std::process::id());
        Ok(Self { path: parent.join(part_name), committed: false })
    }

    fn commit(mut self, dest: &Path) -> io::Result<()> {
        fs::rename(&self.path, dest)?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for PartGuard {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Downloads a single file `remote_path` from `serial` to `dest` via `ADB SYNC RECV`.
///
/// Writes into a sibling `.rf-part-*` file and renames it into `dest` only after the device sends
/// the closing `DONE` frame, so unplugging the phone mid-copy ends with `ConnectionAborted` and
/// never leaves a half-written file at `dest` (issue 1677).
pub fn download_file(addr: SocketAddr, serial: &str, remote_path: &str, dest: &Path) -> io::Result<u64> {
    let features = device_features(addr, serial)?;
    let mut sync = SyncSession::open(addr, serial, features)?;

    let st = sync.stat(remote_path)?;
    if st.error != 0 {
        return Err(map_android_errno(st.error, remote_path));
    }
    if st.is_dir() {
        return Err(map_android_errno(21, remote_path));
    }

    let guard = PartGuard::new(dest)?;
    let mut writer = BufWriter::with_capacity(64 * 1024, File::create(&guard.path)?);
    sync.send_cmd(b"RECV", remote_path)?;

    let mut written: u64 = 0;
    let mut chunk = Vec::new();
    loop {
        let mut hdr = [0u8; 8];
        sync.stream.read_exact(&mut hdr).map_err(lost_on_eof)?;
        let tag = &hdr[0..4];
        let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
        match tag {
            b"DATA" => {
                if len > MAX_FRAME_LEN {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "ADB RECV chunk exceeds limit"));
                }
                chunk.resize(len, 0);
                sync.stream.read_exact(&mut chunk).map_err(lost_on_eof)?;
                writer.write_all(&chunk)?;
                written += len as u64;
            }
            b"DONE" => {
                writer.flush()?;
                let file = writer.into_inner().map_err(|e| e.into_error())?;
                drop(file);
                sync.quit();
                guard.commit(dest)?;
                return Ok(written);
            }
            b"FAIL" => {
                if len > MAX_FRAME_LEN {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "ADB RECV FAIL message exceeds limit"));
                }
                let mut msg = vec![0u8; len];
                sync.stream.read_exact(&mut msg).map_err(lost_on_eof)?;
                return Err(io::Error::other(format!("{remote_path}: {}", String::from_utf8_lossy(&msg))));
            }
            _ => {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "unexpected ADB RECV tag"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    fn read_smart_cmd(s: &mut TcpStream) -> String {
        let mut hex = [0u8; 4];
        s.read_exact(&mut hex).unwrap();
        let n = usize::from_str_radix(std::str::from_utf8(&hex).unwrap(), 16).unwrap();
        let mut buf = vec![0u8; n];
        s.read_exact(&mut buf).unwrap();
        String::from_utf8(buf).unwrap()
    }

    fn write_okay_payload(s: &mut TcpStream, body: &str) {
        s.write_all(b"OKAY").unwrap();
        s.write_all(format!("{:04x}", body.len()).as_bytes()).unwrap();
        s.write_all(body.as_bytes()).unwrap();
        s.flush().unwrap();
    }

    fn read_sync_req(s: &mut TcpStream) -> ([u8; 4], String) {
        let mut hdr = [0u8; 8];
        s.read_exact(&mut hdr).unwrap();
        let id: [u8; 4] = hdr[0..4].try_into().unwrap();
        let len = u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as usize;
        let mut path = vec![0u8; len];
        s.read_exact(&mut path).unwrap();
        (id, String::from_utf8(path).unwrap())
    }

    fn pack_stat_v2(error: u32, mode: u32, size: u64, mtime: i64) -> [u8; 68] {
        let mut b = [0u8; 68];
        b[0..4].copy_from_slice(&error.to_le_bytes());
        b[20..24].copy_from_slice(&mode.to_le_bytes());
        b[36..44].copy_from_slice(&size.to_le_bytes());
        b[52..60].copy_from_slice(&mtime.to_le_bytes());
        b
    }

    fn write_dnt2(s: &mut TcpStream, name: &str, mode: u32, size: u64, mtime: i64) {
        s.write_all(b"DNT2").unwrap();
        s.write_all(&pack_stat_v2(0, mode, size, mtime)).unwrap();
        s.write_all(&(name.len() as u32).to_le_bytes()).unwrap();
        s.write_all(name.as_bytes()).unwrap();
    }

    #[test]
    fn url_parsing_cleaning_and_parent_steps() {
        assert!(is_adb(Path::new("adb://")));
        assert!(is_adb(Path::new("ADB://LMV450/sdcard")));
        assert!(!is_adb(Path::new("ftp://host/x")));
        assert!(!is_adb(Path::new(r"C:\Öğrenci")));
        assert!(!is_adb(Path::new("adb:/broken")));

        assert_eq!(AdbTarget::parse("adb://"), Some(AdbTarget::Devices));
        assert_eq!(
            AdbTarget::parse("adb://SER123"),
            Some(AdbTarget::Path { serial: "SER123".into(), path: "/sdcard".into() })
        );
        assert_eq!(
            AdbTarget::parse("adb://192.168.1.9:5555/"),
            Some(AdbTarget::Path { serial: "192.168.1.9:5555".into(), path: "/".into() })
        );
        assert_eq!(
            AdbTarget::parse(r"adb://SER123\sdcard\DCIM\..\Download\"),
            Some(AdbTarget::Path { serial: "SER123".into(), path: "/sdcard/Download".into() })
        );
        assert_eq!(AdbTarget::parse("adb:///sdcard"), None);
        assert_eq!(AdbTarget::parse("adb://SER\0bad/sdcard"), None);

        assert_eq!(clean_adb_url("adb://SER"), Some("adb://SER/sdcard".into()));
        assert_eq!(clean_adb_url("adb://SER/"), Some("adb://SER/".into()));
        assert_eq!(clean_adb_url(r"adb://SER/sdcard\DCIM"), Some("adb://SER/sdcard/DCIM".into()));
        assert_eq!(clean_adb_url(&Path::new("adb://").join("SER1").to_string_lossy()), Some("adb://SER1/sdcard".into()));
        assert_eq!(clean_adb_url(&Path::new("adb://SER1/").join("sdcard").to_string_lossy()), Some("adb://SER1/sdcard".into()));

        assert_eq!(adb_parent_url("adb://SER/sdcard/DCIM"), Some(Some("adb://SER/sdcard".into())));
        assert_eq!(adb_parent_url("adb://SER/sdcard"), Some(Some("adb://SER/".into())));
        assert_eq!(adb_parent_url("adb://SER/"), Some(Some("adb://".into())));
        assert_eq!(adb_parent_url("adb://"), Some(None));
    }

    #[test]
    fn shell_quote_handles_quotes_spaces_dollars_and_metacharacters() {
        assert_eq!(shell_quote("").unwrap(), "''");
        assert_eq!(shell_quote("plain.jpg").unwrap(), "'plain.jpg'");
        assert_eq!(
            shell_quote("My Photo's $HOME $(rm -rf /) `id` \"2026\" ; | & \n").unwrap(),
            r#"'My Photo'\''s $HOME $(rm -rf /) `id` "2026" ; | & 
'"#
        );
        assert_eq!(shell_quote("'''").unwrap(), r"''\'''\'''\'''");
        assert!(shell_quote("bad\0name").is_err(), "NUL bytes must be rejected");
    }

    #[test]
    fn devices_l_parses_models_and_states() {
        let sample = "\
LMV450VM6221ccc0       device product:lineage_flashlmdd model:LM_V450 device:flashlmdd transport_id:3
emulator-5554          unauthorized transport_id:4
";
        let devs = parse_devices_l(sample);
        assert_eq!(devs.len(), 2);
        assert!(devs[0].is_online());
        assert_eq!(devs[0].display_label(), "LM V450 (LMV450VM6221ccc0)");
        assert!(!devs[1].is_online());
        assert_eq!(devs[1].display_label(), "emulator-5554");
    }

    #[test]
    fn mock_sync_v2_lists_64bit_sizes_dot_files_and_resolves_symlinks() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            // Connection 1: features
            let (mut s1, _) = listener.accept().unwrap();
            assert_eq!(read_smart_cmd(&mut s1), "host-serial:SER1:features");
            write_okay_payload(&mut s1, "shell_v2,stat_v2,ls_v2");

            // Connection 2: transport + sync: STA2 /, LIS2 /, STA2 /sdcard, STA2 /broken, QUIT
            let (mut s2, _) = listener.accept().unwrap();
            assert_eq!(read_smart_cmd(&mut s2), "host:transport:SER1");
            s2.write_all(b"OKAY").unwrap();
            assert_eq!(read_smart_cmd(&mut s2), "sync:");
            s2.write_all(b"OKAY").unwrap();

            assert_eq!(read_sync_req(&mut s2), (*b"STA2", "/".into()));
            s2.write_all(b"STA2").unwrap();
            s2.write_all(&pack_stat_v2(0, 0o040755, 4096, 1_700_000_000)).unwrap();

            assert_eq!(read_sync_req(&mut s2), (*b"LIS2", "/".into()));
            write_dnt2(&mut s2, ".", 0o040755, 4096, 1_700_000_000);
            write_dnt2(&mut s2, "..", 0o040755, 4096, 1_700_000_000);
            // > 4 GiB 64-bit video file
            write_dnt2(&mut s2, "movie_4k.mp4", 0o100644, 5_368_709_120, 1_700_000_123);
            // dot file
            write_dnt2(&mut s2, ".nomedia", 0o100444, 0, 1_700_000_050);
            // symlink to directory (/sdcard -> /storage/self/primary)
            write_dnt2(&mut s2, "sdcard", 0o120644, 21, 1_230_768_000);
            // dangling symlink
            write_dnt2(&mut s2, "broken_link", 0o120644, 10, 1_230_768_000);
            s2.write_all(b"DONE").unwrap();
            s2.write_all(&[0u8; 72]).unwrap();
            s2.flush().unwrap();

            assert_eq!(read_sync_req(&mut s2), (*b"STA2", "/sdcard".into()));
            s2.write_all(b"STA2").unwrap();
            s2.write_all(&pack_stat_v2(0, 0o042770, 3452, 1_700_555_000)).unwrap();

            assert_eq!(read_sync_req(&mut s2), (*b"STA2", "/broken_link".into()));
            s2.write_all(b"STA2").unwrap();
            s2.write_all(&pack_stat_v2(2, 0, 0, 0)).unwrap(); // ENOENT

            let (quit, _) = read_sync_req(&mut s2);
            assert_eq!(&quit, b"QUIT");
        });

        let entries = list_dir(addr, "SER1", "/").unwrap();
        server.join().unwrap();

        assert_eq!(entries.len(), 4, "`.` and `..` must be filtered out");
        let movie = entries.iter().find(|e| &*e.name == "movie_4k.mp4").unwrap();
        assert!(!movie.is_dir());
        assert_eq!(movie.size, 5_368_709_120);
        assert_eq!(movie.modified_ms, 1_700_000_123_000);
        assert_eq!(&*movie.ext, "mp4");

        let dot = entries.iter().find(|e| &*e.name == ".nomedia").unwrap();
        assert!(dot.is_hidden());
        assert_ne!(dot.attrs & attrs::READONLY, 0);

        let sdcard = entries.iter().find(|e| &*e.name == "sdcard").unwrap();
        assert!(sdcard.is_dir(), "symlink to directory must open as Dir");
        assert!(sdcard.link && sdcard.is_symlink());
        assert_eq!(sdcard.modified_ms, 1_700_555_000_000);

        let broken = entries.iter().find(|e| &*e.name == "broken_link").unwrap();
        assert!(!broken.is_dir(), "dangling symlink falls back without failing the listing");
        assert!(broken.link);
    }

    #[test]
    fn mock_unreadable_dir_reports_permission_denied_instead_of_empty_list() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            // 1. features
            let (mut s1, _) = listener.accept().unwrap();
            assert_eq!(read_smart_cmd(&mut s1), "host-serial:SER1:features");
            write_okay_payload(&mut s1, "shell_v2,stat_v2,ls_v2");

            // 2. sync: STA2 /data succeeds (0o40771), LIS2 /data sends immediate DONE (opendir EACCES)
            let (mut s2, _) = listener.accept().unwrap();
            assert_eq!(read_smart_cmd(&mut s2), "host:transport:SER1");
            s2.write_all(b"OKAY").unwrap();
            assert_eq!(read_smart_cmd(&mut s2), "sync:");
            s2.write_all(b"OKAY").unwrap();
            assert_eq!(read_sync_req(&mut s2), (*b"STA2", "/data".into()));
            s2.write_all(b"STA2").unwrap();
            s2.write_all(&pack_stat_v2(0, 0o040771, 4096, 1_700_000_000)).unwrap();
            assert_eq!(read_sync_req(&mut s2), (*b"LIS2", "/data".into()));
            s2.write_all(b"DONE").unwrap();
            s2.write_all(&[0u8; 72]).unwrap();
            let _ = read_sync_req(&mut s2);

            // 3. shell_v2 readability check: `[ -r '/data' ]` -> exit 1
            let (mut s3, _) = listener.accept().unwrap();
            assert_eq!(read_smart_cmd(&mut s3), "host:transport:SER1");
            s3.write_all(b"OKAY").unwrap();
            assert_eq!(read_smart_cmd(&mut s3), "shell,v2,raw:[ -r '/data' ]");
            s3.write_all(b"OKAY").unwrap();
            s3.write_all(&[3, 1, 0, 0, 0, 1]).unwrap(); // EXIT 1
        });

        let err = list_dir(addr, "SER1", "/data").unwrap_err();
        server.join().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn mock_sync_v1_fallback_works_without_v2_features() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut s1, _) = listener.accept().unwrap();
            assert_eq!(read_smart_cmd(&mut s1), "host-serial:OLD:features");
            write_okay_payload(&mut s1, "cmd");

            let (mut s2, _) = listener.accept().unwrap();
            assert_eq!(read_smart_cmd(&mut s2), "host:transport:OLD");
            s2.write_all(b"OKAY").unwrap();
            assert_eq!(read_smart_cmd(&mut s2), "sync:");
            s2.write_all(b"OKAY").unwrap();

            assert_eq!(read_sync_req(&mut s2), (*b"STAT", "/sdcard".into()));
            s2.write_all(b"STAT").unwrap();
            s2.write_all(&0o040770u32.to_le_bytes()).unwrap();
            s2.write_all(&0u32.to_le_bytes()).unwrap();
            s2.write_all(&1_600_000_000u32.to_le_bytes()).unwrap();

            assert_eq!(read_sync_req(&mut s2), (*b"LIST", "/sdcard".into()));
            s2.write_all(b"DENT").unwrap();
            s2.write_all(&0o100660u32.to_le_bytes()).unwrap();
            s2.write_all(&1234u32.to_le_bytes()).unwrap();
            s2.write_all(&1_600_000_010u32.to_le_bytes()).unwrap();
            s2.write_all(&9u32.to_le_bytes()).unwrap();
            s2.write_all(b"notes.txt").unwrap();
            s2.write_all(b"DONE").unwrap();
            s2.write_all(&[0u8; 16]).unwrap();
            let _ = read_sync_req(&mut s2);
        });

        let entries = list_dir(addr, "OLD", "/sdcard").unwrap();
        server.join().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(&*entries[0].name, "notes.txt");
        assert_eq!(entries[0].size, 1234);
    }

    #[test]
    fn mock_sync_v1_follows_symlinked_sdcard_and_rejects_symlink_to_file() {
        // Part A: Android < 8 (`STAT` uses `lstat`) reports `S_IFLNK` for `/sdcard`; `LIST` follows it.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut s1, _) = listener.accept().unwrap();
            assert_eq!(read_smart_cmd(&mut s1), "host-serial:OLD:features");
            write_okay_payload(&mut s1, "cmd");

            let (mut s2, _) = listener.accept().unwrap();
            assert_eq!(read_smart_cmd(&mut s2), "host:transport:OLD");
            s2.write_all(b"OKAY").unwrap();
            assert_eq!(read_smart_cmd(&mut s2), "sync:");
            s2.write_all(b"OKAY").unwrap();

            assert_eq!(read_sync_req(&mut s2), (*b"STAT", "/sdcard".into()));
            s2.write_all(b"STAT").unwrap();
            s2.write_all(&0o120777u32.to_le_bytes()).unwrap(); // S_IFLNK
            s2.write_all(&21u32.to_le_bytes()).unwrap();
            s2.write_all(&1_600_000_000u32.to_le_bytes()).unwrap();

            assert_eq!(read_sync_req(&mut s2), (*b"LIST", "/sdcard".into()));
            s2.write_all(b"DENT").unwrap();
            s2.write_all(&0o040770u32.to_le_bytes()).unwrap();
            s2.write_all(&0u32.to_le_bytes()).unwrap();
            s2.write_all(&1_600_000_010u32.to_le_bytes()).unwrap();
            s2.write_all(&4u32.to_le_bytes()).unwrap();
            s2.write_all(b"DCIM").unwrap();
            s2.write_all(b"DONE").unwrap();
            s2.write_all(&[0u8; 16]).unwrap();
            let _ = read_sync_req(&mut s2);
        });

        let entries = list_dir(addr, "OLD", "/sdcard").unwrap();
        server.join().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(&*entries[0].name, "DCIM");
        assert!(entries[0].is_dir());

        // Part B: symlink pointing to a regular file yields empty LIST and fails `[ -d ... ]` with ENOTDIR.
        let listener2 = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let server2 = thread::spawn(move || {
            let (mut s1, _) = listener2.accept().unwrap();
            let _ = read_smart_cmd(&mut s1);
            write_okay_payload(&mut s1, "cmd");

            let (mut s2, _) = listener2.accept().unwrap();
            let _ = read_smart_cmd(&mut s2);
            s2.write_all(b"OKAY").unwrap();
            let _ = read_smart_cmd(&mut s2);
            s2.write_all(b"OKAY").unwrap();

            assert_eq!(read_sync_req(&mut s2), (*b"STAT", "/sdcard/link_file".into()));
            s2.write_all(b"STAT").unwrap();
            s2.write_all(&0o120777u32.to_le_bytes()).unwrap();
            s2.write_all(&10u32.to_le_bytes()).unwrap();
            s2.write_all(&1_600_000_000u32.to_le_bytes()).unwrap();

            assert_eq!(read_sync_req(&mut s2), (*b"LIST", "/sdcard/link_file".into()));
            s2.write_all(b"DONE").unwrap();
            s2.write_all(&[0u8; 16]).unwrap();
            let _ = read_sync_req(&mut s2);

            let (mut s3, _) = listener2.accept().unwrap();
            let _ = read_smart_cmd(&mut s3);
            s3.write_all(b"OKAY").unwrap();
            let cmd = read_smart_cmd(&mut s3);
            assert!(cmd.starts_with("shell:[ -d '/sdcard/link_file' ]\n"), "got {cmd}");
            s3.write_all(b"OKAY").unwrap();
            s3.write_all(b"\n__RF_ADB_EXIT__:1\n").unwrap();
        });

        let err = list_dir(addr2, "OLD", "/sdcard/link_file").unwrap_err();
        server2.join().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn mock_shell_v1_uses_echo_and_captures_stdout_and_exit_code() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            assert_eq!(read_smart_cmd(&mut s), "host:transport:OLD");
            s.write_all(b"OKAY").unwrap();
            let cmd = read_smart_cmd(&mut s);
            assert!(cmd.starts_with("shell:echo hi\n__rf_rc=$?\necho\necho __RF_ADB_EXIT__:$__rf_rc"), "got {cmd}");
            s.write_all(b"OKAY").unwrap();
            s.write_all(b"hi\r\n\r\n__RF_ADB_EXIT__:42\r\n").unwrap();
        });

        let out = run_shell(addr, "OLD", false, "echo hi").unwrap();
        server.join().unwrap();
        assert_eq!(out.exit_code, 42);
        assert_eq!(out.stdout, "hi");
    }

    #[test]
    fn mock_download_succeeds_and_unplug_mid_copy_leaves_no_half_written_file() {
        let dir = std::env::temp_dir().join(format!("rf-adb-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // Part A: complete multi-chunk download
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server_ok = thread::spawn(move || {
            let (mut s1, _) = listener.accept().unwrap();
            let _ = read_smart_cmd(&mut s1);
            write_okay_payload(&mut s1, "stat_v2");

            let (mut s2, _) = listener.accept().unwrap();
            let _ = read_smart_cmd(&mut s2);
            s2.write_all(b"OKAY").unwrap();
            let _ = read_smart_cmd(&mut s2);
            s2.write_all(b"OKAY").unwrap();

            assert_eq!(read_sync_req(&mut s2), (*b"STA2", "/sdcard/hello.txt".into()));
            s2.write_all(b"STA2").unwrap();
            s2.write_all(&pack_stat_v2(0, 0o100644, 11, 1_700_000_000)).unwrap();

            assert_eq!(read_sync_req(&mut s2), (*b"RECV", "/sdcard/hello.txt".into()));
            s2.write_all(b"DATA").unwrap();
            s2.write_all(&6u32.to_le_bytes()).unwrap();
            s2.write_all(b"hello ").unwrap();
            s2.write_all(b"DATA").unwrap();
            s2.write_all(&5u32.to_le_bytes()).unwrap();
            s2.write_all(b"world").unwrap();
            s2.write_all(b"DONE").unwrap();
            s2.write_all(&0u32.to_le_bytes()).unwrap();
            let _ = read_sync_req(&mut s2);
        });

        let ok_dest = dir.join("hello.txt");
        let n = download_file(addr, "SER1", "/sdcard/hello.txt", &ok_dest).unwrap();
        server_ok.join().unwrap();
        assert_eq!(n, 11);
        assert_eq!(fs::read_to_string(&ok_dest).unwrap(), "hello world");

        // Part B: phone unplugged mid-copy (socket drops after first DATA chunk, before DONE)
        let listener2 = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let server_drop = thread::spawn(move || {
            let (mut s1, _) = listener2.accept().unwrap();
            let _ = read_smart_cmd(&mut s1);
            write_okay_payload(&mut s1, "stat_v2");

            let (mut s2, _) = listener2.accept().unwrap();
            let _ = read_smart_cmd(&mut s2);
            s2.write_all(b"OKAY").unwrap();
            let _ = read_smart_cmd(&mut s2);
            s2.write_all(b"OKAY").unwrap();

            assert_eq!(read_sync_req(&mut s2), (*b"STA2", "/sdcard/big.bin".into()));
            s2.write_all(b"STA2").unwrap();
            s2.write_all(&pack_stat_v2(0, 0o100644, 1_000_000, 1_700_000_000)).unwrap();

            assert_eq!(read_sync_req(&mut s2), (*b"RECV", "/sdcard/big.bin".into()));
            s2.write_all(b"DATA").unwrap();
            s2.write_all(&1024u32.to_le_bytes()).unwrap();
            s2.write_all(&[0xAB; 1024]).unwrap();
            s2.flush().unwrap();
            // Simulate USB cable pulled: close socket without sending DONE!
        });

        let bad_dest = dir.join("big.bin");
        let err = download_file(addr2, "SER1", "/sdcard/big.bin", &bad_dest).unwrap_err();
        server_drop.join().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::ConnectionAborted);
        assert!(!bad_dest.exists(), "a half-written file must never appear at dest");
        let leftover: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n != "hello.txt")
            .collect();
        assert!(leftover.is_empty(), "temporary .part file must be cleaned up: {leftover:?}");

        let _ = fs::remove_dir_all(&dir);
    }
}
