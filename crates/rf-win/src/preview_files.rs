//! Local sources and private output files for preview add-ons. All operations
//! here run off the UI thread, including the last drop of a session directory.

use std::fs::{self, File};
use std::io::Read;
use std::os::windows::{fs::{MetadataExt, OpenOptionsExt}, io::AsRawHandle};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
use windows::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, GetFileInformationByHandle};

pub fn random_hex(bytes: usize) -> Option<String> {
    let mut buf = vec![0; bytes];
    unsafe { BCryptGenRandom(None, &mut buf, BCRYPT_USE_SYSTEM_PREFERRED_RNG).ok().ok()?; }
    Some(buf.iter().map(|b| format!("{b:02x}")).collect())
}

#[derive(PartialEq)]
pub struct Version {
    length: u64,
    modified: SystemTime,
    volume: u32,
    index: u64,
}

fn local_name(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        && path.is_absolute() && path.to_str().is_some_and(|s| !s[2..].contains(':'))
        && !path.components().any(|c| c == Component::ParentDir)
}

/// Recheck the identity after rendering, even if the name stayed the same.
pub fn local(path: &Path) -> Option<Version> {
    use rf_core::attrs::{OFFLINE, RECALL_ON_DATA_ACCESS, RECALL_ON_OPEN, REPARSE_POINT};
    if !local_name(path) || crate::localized::is_network(path) { return None; }
    for p in path.ancestors().skip(1).collect::<Vec<_>>().into_iter().rev() {
        if fs::symlink_metadata(p).ok()?.file_attributes() & REPARSE_POINT != 0 { return None; }
    }
    let m = fs::symlink_metadata(path).ok()?;
    if !m.is_file() || m.file_attributes() & (REPARSE_POINT | OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0 {
        return None;
    }
    let file = File::open(path).ok()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info).ok()?; }
    Some(Version {
        length: m.len(), modified: m.modified().ok()?, volume: info.dwVolumeSerialNumber,
        index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    })
}

/// The add-on and the host share only a fresh directory protected by the user's ACL.
pub struct SessionDir {
    path: PathBuf,
    _lease: File,
}

fn plain_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && m.file_attributes() & rf_core::attrs::REPARSE_POINT == 0)
}

fn discard(path: &Path) {
    if !plain_dir(path) { return; }
    // Keep the lock files until the last picture is gone, even if cleanup is interrupted.
    if let Err(e) = fs::remove_dir_all(path.join("assets")) && e.kind() != std::io::ErrorKind::NotFound { return; }
    let _ = fs::remove_dir_all(path);
}

// Allow deletion while held, but no other reader or writer. This also closes
// the gap between creating the host's lease and locking it (#5968).
fn lease(path: &Path, create: bool) -> Option<File> {
    let file = File::options().read(true).write(true).create_new(create)
        .share_mode(FILE_SHARE_DELETE.0).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0).open(path).ok()?;
    let m = file.metadata().ok()?;
    (m.is_file() && m.len() == 0 && m.file_attributes() & rf_core::attrs::REPARSE_POINT == 0).then_some(file)
}

fn abandoned(path: &Path) -> Option<Vec<File>> {
    let mut locks = Vec::new();
    let mut host = false;
    for entry in fs::read_dir(path).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name();
        let name = name.to_str()?;
        if name == "assets" && plain_dir(&entry.path()) { continue; }
        if name == ".client" {
            host = true;
        } else if !name.starts_with('.') || !name.ends_with(".lock") {
            return None;
        }
        locks.push(lease(&entry.path(), false)?);
    }
    // Older sessions have only a provider lock. Give a starting provider
    // time to acquire it. Age alone never identifies an abandoned session.
    if !host && (locks.is_empty() || fs::symlink_metadata(path).ok()?.modified().ok()?.elapsed().ok()? < Duration::from_secs(60)) {
        return None;
    }
    Some(locks)
}

pub fn clean_sessions(root: &Path) {
    if !plain_dir(root) { return; }
    let Ok(entries) = fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.len() != 32 || !name.bytes().all(|b| b.is_ascii_hexdigit()) { continue; }
        let path = entry.path();
        if plain_dir(&path) && let Some(_locks) = abandoned(&path) {
            discard(&path);
        }
    }
}

impl Drop for SessionDir {
    fn drop(&mut self) { discard(&self.path); }
}

fn private_cache_dir(parent: &Path, session: &str) -> Option<PathBuf> {
    use crate::wide::wide;
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
    use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows::Win32::Storage::FileSystem::{CreateDirectoryW, GetVolumeInformationW, GetVolumePathNameW};
    use windows::Win32::System::SystemServices::FILE_PERSISTENT_ACLS;
    use windows::core::PCWSTR;

    let mut volume = [0u16; 261];
    let mut flags = 0;
    unsafe {
        GetVolumePathNameW(PCWSTR(wide(parent).as_ptr()), &mut volume).ok()?;
        GetVolumeInformationW(PCWSTR(volume.as_ptr()), None, None, None, Some(&mut flags), None).ok()?;
    }
    if flags & FILE_PERSISTENT_ACLS == 0 { return None; }
    let sid = crate::dock::startuser::current_sid()?;
    let access = wide(format!("D:P(A;OICI;FA;;;{sid})"));
    let path = parent.join(session);
    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(PCWSTR(access.as_ptr()), SDDL_REVISION_1, &mut sd, None).ok()?;
        let attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        let created = CreateDirectoryW(PCWSTR(wide(&path).as_ptr()), Some(&attrs));
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        created.ok()?;
    }
    Some(path)
}

pub fn asset_name(relative: &str) -> bool {
    relative.len() <= 512 && relative.starts_with("assets/") && relative.split('/').all(|s| {
        !s.is_empty() && !s.starts_with('.') && !s.ends_with('.')
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
    })
}

impl SessionDir {
    pub fn create(root: &Path) -> Option<Self> {
        fs::create_dir_all(root).ok()?;
        if !plain_dir(root) { return None; }
        let path = private_cache_dir(root, &random_hex(16)?)?;
        let Some(lock) = lease(&path.join(".client"), true) else {
            let _ = fs::remove_dir(&path);
            return None;
        };
        Some(Self { path, _lease: lock })
    }

    pub fn path(&self) -> &Path { &self.path }

    /// Check the opened handle as well as the components. A provider may
    /// replace a file between the metadata lookup and the open.
    pub fn read(&self, relative: &str, limit: u64) -> Option<Vec<u8>> {
        if !asset_name(relative) { return None; }
        let dir = self.path();
        let mut path = dir.to_path_buf();
        if fs::symlink_metadata(dir).ok()?.file_attributes() & rf_core::attrs::REPARSE_POINT != 0 { return None; }
        for component in relative.split('/') {
            path.push(component);
            if fs::symlink_metadata(&path).ok()?.file_attributes() & rf_core::attrs::REPARSE_POINT != 0 { return None; }
        }
        use windows::Win32::Storage::FileSystem::{GetFinalPathNameByHandleW, FILE_NAME_NORMALIZED};
        let expected = dir.canonicalize().ok()?.join(relative);
        let file = File::open(path).ok()?;
        let handle = HANDLE(file.as_raw_handle());
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        let mut name = vec![0u16; 32768];
        let len = unsafe {
            GetFileInformationByHandle(handle, &mut info).ok()?;
            GetFinalPathNameByHandleW(handle, &mut name, FILE_NAME_NORMALIZED) as usize
        };
        if info.nNumberOfLinks != 1 || len == 0 || len >= name.len()
            || Path::new(&String::from_utf16(&name[..len]).ok()?) != expected { return None; }
        let metadata = file.metadata().ok()?;
        if !metadata.is_file() || metadata.len() > limit { return None; }
        let mut bytes = Vec::new();
        file.take(limit.checked_add(1)?).read_to_end(&mut bytes).ok()?;
        (bytes.len() as u64 == metadata.len()).then_some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_clears_abandoned_pictures_but_keeps_other_sessions() {
        let root = std::env::temp_dir().join(random_hex(16).unwrap());
        let live = SessionDir::create(&root).unwrap();
        let picture = |dir: &Path| {
            fs::create_dir_all(dir.join("assets")).unwrap();
            fs::write(dir.join("assets/preview.jpg"), b"ok").unwrap();
        };
        picture(live.path());
        let stale = root.join(random_hex(16).unwrap());
        picture(&stale);
        fs::write(stale.join(".client"), b"").unwrap();
        let unknown = root.join(random_hex(16).unwrap());
        picture(&unknown);
        let unrelated = root.join("other");
        picture(&unrelated);
        fs::write(unrelated.join(".client"), b"").unwrap();

        clean_sessions(&root);
        assert!(!stale.exists());
        assert_eq!(live.read("assets/preview.jpg", 2).unwrap(), b"ok");
        assert!(unknown.join("assets/preview.jpg").exists());
        assert!(unrelated.join("assets/preview.jpg").exists());
        drop(live);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_provider_can_outlive_the_host() {
        use windows::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
        let root = std::env::temp_dir().join(random_hex(16).unwrap());
        let dir = root.join(random_hex(16).unwrap());
        fs::create_dir_all(dir.join("assets")).unwrap();
        let lock = File::create(dir.join(".provider.lock")).unwrap();
        lock.try_lock().unwrap();
        fs::write(dir.join(".client"), b"").unwrap();
        clean_sessions(&root);
        assert!(dir.join("assets").exists());

        // Before the host kept its own lease, only the provider held a lock.
        fs::remove_file(dir.join(".client")).unwrap();
        drop(lock);
        clean_sessions(&root);
        assert!(dir.exists());
        File::options().write(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0).open(&dir).unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(120)).unwrap();
        clean_sessions(&root);
        assert!(!dir.exists());
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn only_absolute_drive_paths_without_streams_are_candidates() {
        assert!(local_name(Path::new(r"C:\files\drawing.abc")));
        for path in [r"file.abc", r"C:relative.abc", r"\\host\share\file.abc", r"\\?\C:\file.abc", r"C:\file:stream.abc", r"C:\..\file.abc"] {
            assert!(!local_name(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn preview_files_reject_links_traversal_and_oversized_results() {
        let tmp = std::env::temp_dir();
        let dir = SessionDir::create(&tmp).unwrap();
        let assets = dir.path().join("assets");
        fs::create_dir(&assets).unwrap();
        let file = assets.join("preview.jpg");
        fs::write(&file, b"ok").unwrap();
        assert_eq!(dir.read("assets/preview.jpg", 2).unwrap(), b"ok");
        assert!(dir.read("assets/preview.jpg", 1).is_none());
        assert!(dir.read("assets/../assets/preview.jpg", 10).is_none());
        fs::hard_link(&file, assets.join("other.jpg")).unwrap();
        assert!(dir.read("assets/preview.jpg", 10).is_none());
        let path = dir.path().to_owned();
        drop(dir);
        assert!(!path.exists());
    }
}
