//! Windows side of `adb://` browsing (issue 1677): holds the off-by-default Settings switch
//! and optional `adb.exe` path, starts the local ADB server on demand (`adb start-server`,
//! `CREATE_NO_WINDOW`) only when the switch is on and `127.0.0.1:5037` refuses the connection,
//! and maps device/folder listings to `rf_core::Entry`.
//!
//! Blocking: never call on the UI thread.

use std::io;
use std::net::SocketAddr;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rf_core::adb::{self as core_adb, AdbTarget, DEFAULT_ADDR};
use rf_core::entry::{Entry, EntryKind, attrs};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const START_TIMEOUT: Duration = Duration::from_secs(10);

/// Off by default (`PRIVACY.md`, issue 1677): while false, nothing connects to `127.0.0.1:5037`
/// or runs `adb`.
static ENABLED: AtomicBool = AtomicBool::new(false);
static PROGRAM: Mutex<String> = Mutex::new(String::new());
static OPEN_SEQ: AtomicU64 = AtomicU64::new(1);

/// Synchronised from `Settings::apply_side_effects`.
pub fn configure(enabled: bool, program: &str) {
    ENABLED.store(enabled, Ordering::Relaxed);
    *PROGRAM.lock().unwrap_or_else(|e| e.into_inner()) = program.trim().trim_matches('"').to_string();
}

pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

fn chosen_program() -> String {
    let p = PROGRAM.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if p.is_empty() { "adb".to_string() } else { p }
}

pub fn is_adb(p: &Path) -> bool {
    core_adb::is_adb(p)
}

pub fn is_adb_str(s: &str) -> bool {
    core_adb::is_adb_str(s)
}

fn disabled_err() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        crate::tr::tr("ADB browsing is off. Turn it on in Settings › Advanced › Developer tools."),
    )
}

fn start_adb_server(program: &str) -> io::Result<()> {
    let mut child = Command::new(program)
        .arg("start-server")
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    crate::tr::tr("Could not connect to the ADB server on 127.0.0.1:5037, and adb was not found. Start adb or choose adb.exe in Settings › Advanced › Developer tools."),
                )
            } else {
                io::Error::new(e.kind(), format!("adb start-server: {e}"))
            }
        })?;

    let began = Instant::now();
    loop {
        match child.try_wait()? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => {
                return Err(io::Error::other(format!("adb start-server exited with {status}")));
            }
            None if began.elapsed() >= START_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::new(io::ErrorKind::TimedOut, "adb start-server timed out"));
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

fn with_server<T>(
    enabled: bool,
    addr: SocketAddr,
    allow_autostart: bool,
    mut op: impl FnMut(SocketAddr) -> io::Result<T>,
) -> io::Result<T> {
    if !enabled {
        return Err(disabled_err());
    }
    match op(addr) {
        Err(e) if allow_autostart && e.kind() == io::ErrorKind::ConnectionRefused => {
            start_adb_server(&chosen_program())?;
            op(addr)
        }
        other => other,
    }
}

fn list_at(enabled: bool, addr: SocketAddr, allow_autostart: bool, url: &str) -> io::Result<Vec<Entry>> {
    if !enabled {
        return Err(disabled_err());
    }
    let target = AdbTarget::parse(url)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, crate::tr::tr("invalid ADB address")))?;
    with_server(enabled, addr, allow_autostart, |a| match &target {
        AdbTarget::Devices => {
            let devices = core_adb::list_devices(a)?;
            let mut online = Vec::new();
            let mut unauthorized = None;
            let mut offline = None;
            for d in devices {
                if d.is_online() {
                    let mut e = Entry::new(&d.serial, EntryKind::Dir, 0, 0, 0, attrs::DIRECTORY);
                    let label = d.display_label();
                    if label != d.serial {
                        e.label = Some(label.into());
                    }
                    online.push(e);
                } else if d.state == "unauthorized" && unauthorized.is_none() {
                    unauthorized = Some(d.serial);
                } else if offline.is_none() {
                    offline = Some((d.serial, d.state));
                }
            }
            if online.is_empty() {
                if let Some(s) = unauthorized {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        crate::tr::tr("Allow USB debugging on the Android device ({serial} is unauthorized)").replace("{serial}", &s),
                    ));
                }
                if let Some((s, st)) = offline {
                    return Err(io::Error::new(
                        io::ErrorKind::NotConnected,
                        format!("{s}: {st}"),
                    ));
                }
            }
            Ok(online)
        }
        AdbTarget::Path { serial, path } => core_adb::list_dir(a, serial, path),
    })
}

fn download_at(enabled: bool, addr: SocketAddr, allow_autostart: bool, url: &str, dest: &Path) -> io::Result<()> {
    if !enabled {
        return Err(disabled_err());
    }
    let Some(AdbTarget::Path { serial, path }) = AdbTarget::parse(url) else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, crate::tr::tr("invalid ADB address")));
    };
    with_server(enabled, addr, allow_autostart, |a| {
        core_adb::download_file(a, &serial, &path, dest).map(|_| ())
    })
}

/// Lists an `adb://` folder (or `adb://` connected devices). Refuses without touching the
/// network or starting `adb` when the Settings switch is off.
pub fn list(url: &str) -> io::Result<Vec<Entry>> {
    list_at(is_enabled(), DEFAULT_ADDR, true, url)
}

/// Downloads an `adb://<serial>/path` file to `dest`. Refuses without touching the network or
/// starting `adb` when the Settings switch is off.
pub fn download(url: &str, dest: &Path) -> io::Result<()> {
    download_at(is_enabled(), DEFAULT_ADDR, true, url, dest)
}

/// Turns an Android file name into a safe Windows leaf name for `%TEMP%\rustyfiles-adb` when
/// opening a file, keeping its extension intact even if the name has `:` (`12:30:00.png`) or
/// matches a reserved DOS device (`CON.txt`).
pub fn safe_temp_name(raw: &str) -> String {
    let trimmed = raw.trim_matches(['/', '\\']);
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return "adb-item".to_string();
    }
    let mut clean: String = trimmed
        .chars()
        .map(|c| {
            if c.is_control() || r#"<>:"/\|?*"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    if clean.ends_with(['.', ' ']) {
        clean.pop();
        clean.push('_');
    }
    let stem = clean.split('.').next().unwrap_or(&clean).trim_end_matches(' ');
    if matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    ) {
        clean.insert(0, '_');
    }
    clean
}

/// Returns a unique temporary destination under `%TEMP%\rustyfiles-adb\<pid>-<seq>\<safe_temp_name>`
/// for opening a file from an Android device, so two files with the same leaf name (or one locked
/// open in a viewer) never collide or fail `fs::rename` (issue 1677).
pub fn temp_open_path(raw: &str) -> io::Result<PathBuf> {
    let seq = OPEN_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir()
        .join("rustyfiles-adb")
        .join(format!("{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join(safe_temp_name(raw)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn while_off_nothing_connects_or_starts_adb() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let accepts = Arc::new(AtomicUsize::new(0));

        let err1 = list_at(false, addr, true, "adb://").unwrap_err();
        assert_eq!(err1.kind(), io::ErrorKind::PermissionDenied);

        let dest = std::env::temp_dir().join("rf-adb-off-test.txt");
        let err2 = download_at(false, addr, true, "adb://SER/sdcard/a.txt", &dest).unwrap_err();
        assert_eq!(err2.kind(), io::ErrorKind::PermissionDenied);

        if listener.accept().is_ok() {
            accepts.fetch_add(1, Ordering::SeqCst);
        }
        assert_eq!(accepts.load(Ordering::SeqCst), 0, "must never connect while the ADB switch is off");
        assert!(!dest.exists());
    }

    #[test]
    fn safe_temp_name_handles_android_timestamps_and_windows_reserved_names() {
        assert_eq!(safe_temp_name("IMG_20261210.jpg"), "IMG_20261210.jpg");
        assert_eq!(safe_temp_name("Screenshot_12:30:00.png"), "Screenshot_12_30_00.png");
        assert_eq!(safe_temp_name("CON.txt"), "_CON.txt");
        assert_eq!(safe_temp_name("CON .txt"), "_CON .txt");
        assert_eq!(safe_temp_name("aux   .log"), "_aux   .log");
        assert_eq!(safe_temp_name("nul"), "_nul");
        assert_eq!(safe_temp_name("trailing."), "trailing_");
        assert_eq!(safe_temp_name(".."), "adb-item");
        assert_eq!(safe_temp_name(""), "adb-item");

        let a = temp_open_path("doc.pdf").unwrap();
        let b = temp_open_path("doc.pdf").unwrap();
        assert_ne!(a, b, "each open gets its own subfolder so locked/same-named files never collide");
        assert_eq!(a.file_name().and_then(|n| n.to_str()), Some("doc.pdf"));
        assert_eq!(b.file_name().and_then(|n| n.to_str()), Some("doc.pdf"));
        let _ = std::fs::remove_dir_all(a.parent().unwrap());
        let _ = std::fs::remove_dir_all(b.parent().unwrap());
    }

    /// Read-only live device check when `RF_ADB_TEST=1` is set and an Android phone is attached.
    #[test]
    fn live_device() {
        if std::env::var_os("RF_ADB_TEST").is_none() {
            return;
        }
        let devices = list_at(true, DEFAULT_ADDR, false, "adb://").expect("adb:// list");
        assert!(!devices.is_empty(), "expected at least one online Android device");
        let serial = devices[0].name.to_string();
        eprintln!("device: {} (label={:?})", serial, devices[0].label);

        let root = list_at(true, DEFAULT_ADDR, false, &format!("adb://{serial}/")).expect("root list");
        let sdcard_link = root.iter().find(|e| &*e.name == "sdcard").expect("/sdcard in root");
        assert!(sdcard_link.is_dir(), "/sdcard symlink must resolve to Dir");

        let sdcard = list_at(true, DEFAULT_ADDR, false, &format!("adb://{serial}")).expect("/sdcard list");
        eprintln!("/sdcard has {} entries", sdcard.len());
        assert!(!sdcard.is_empty());

        // Unreadable folder (/data) must report PermissionDenied, not an empty folder
        let data_err = list_at(true, DEFAULT_ADDR, false, &format!("adb://{serial}/data")).unwrap_err();
        assert_eq!(data_err.kind(), io::ErrorKind::PermissionDenied, "expected PermissionDenied on /data, got {data_err:?}");

        // Missing folder must report NotFound
        let missing_err = list_at(true, DEFAULT_ADDR, false, &format!("adb://{serial}/sdcard/__rf_no_such_dir_1677__")).unwrap_err();
        assert_eq!(missing_err.kind(), io::ErrorKind::NotFound, "expected NotFound, got {missing_err:?}");

        // Read-only download of `/system/build.prop` (or the first small file in `/sdcard/Download`) into `%TEMP%`
        let dest = std::env::temp_dir().join(format!("rf-adb-live-{}.tmp", std::process::id()));
        let _ = std::fs::remove_file(&dest);
        if download_at(true, DEFAULT_ADDR, false, &format!("adb://{serial}/system/build.prop"), &dest).is_ok() {
            let len = std::fs::metadata(&dest).unwrap().len();
            eprintln!("downloaded /system/build.prop ({len} bytes)");
            assert!(len > 0);
            let _ = std::fs::remove_file(&dest);
        } else if let Ok(dl) = list_at(true, DEFAULT_ADDR, false, &format!("adb://{serial}/sdcard/Download"))
            && let Some(f) = dl.iter().find(|e| !e.is_dir() && e.size > 0 && e.size <= 4 * 1024 * 1024)
        {
            download_at(true, DEFAULT_ADDR, false, &format!("adb://{serial}/sdcard/Download/{}", f.name), &dest).expect("live download");
            let len = std::fs::metadata(&dest).unwrap().len();
            eprintln!("downloaded /sdcard/Download/{} ({len} bytes)", f.name);
            assert_eq!(len, f.size);
            let _ = std::fs::remove_file(&dest);
        }
    }
}
