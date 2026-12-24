//! Local sources and private output files for preview add-ons. All operations
//! here run off the UI thread, including the last drop of a session directory.

use std::fs::{self, File};
use std::io::Read;
use std::os::windows::{fs::MetadataExt, io::AsRawHandle};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
use windows::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};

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
pub struct SessionDir(PathBuf);

impl Drop for SessionDir {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.0).is_ok_and(|m| m.is_dir() && m.file_attributes() & rf_core::attrs::REPARSE_POINT == 0) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

fn private_cache_dir(parent: &Path, session: &str) -> Option<SessionDir> {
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
    Some(SessionDir(path))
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
        if fs::symlink_metadata(root).ok()?.file_attributes() & rf_core::attrs::REPARSE_POINT != 0 { return None; }
        private_cache_dir(root, &random_hex(16)?)
    }

    pub fn path(&self) -> &Path { &self.0 }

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
