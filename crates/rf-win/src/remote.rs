//! Remote folder facade (`ftp://`, `sftp://`, and `adb://`): picks the protocol by its
//! address so the app checks one place instead of duplicating protocol branches (issue 1677).

use std::io;
use std::path::{Path, PathBuf};

use rf_core::Entry;

use crate::{adb, ftp, sftp};

/// An address not on this PC's disks (`ftp://`, `sftp://`, `adb://`), whose items Windows' own
/// file calls cannot reach directly.
pub fn is_remote(p: &Path) -> bool {
    ftp::is_ftp(p) || sftp::is_sftp(p) || adb::is_adb(p)
}

fn read_only_adb() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        crate::tr::tr("Copying and changing files over ADB come in a later version."),
    )
}

fn read_only_sftp() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        crate::tr::tr("Opening, copying and changing files on an SFTP server come in a later version."),
    )
}

/// Lists a remote folder.
pub fn list(url: &str) -> io::Result<Vec<Entry>> {
    if adb::is_adb_str(url) {
        adb::list(url)
    } else if sftp::is_sftp(Path::new(url)) {
        sftp::list(url)
    } else {
        ftp::list(url)
    }
}

/// Downloads the file `url` to `dest`.
pub fn download(url: &str, dest: &Path) -> io::Result<()> {
    if adb::is_adb_str(url) {
        adb::download(url, dest)
    } else if sftp::is_sftp(Path::new(url)) {
        Err(read_only_sftp())
    } else {
        ftp::download(url, dest)
    }
}

/// Downloads `url` into `dest_dir` under its own name.
pub fn download_into(url: &str, is_dir: bool, dest_dir: &Path) -> io::Result<PathBuf> {
    if adb::is_adb_str(url) {
        Err(read_only_adb())
    } else if sftp::is_sftp(Path::new(url)) {
        Err(read_only_sftp())
    } else {
        ftp::download_into(url, is_dir, dest_dir)
    }
}

/// Deletes `url`: a file, or a folder with all it holds.
pub fn delete(url: &str, is_dir: bool) -> io::Result<()> {
    if adb::is_adb_str(url) {
        Err(read_only_adb())
    } else if sftp::is_sftp(Path::new(url)) {
        Err(read_only_sftp())
    } else {
        ftp::delete(url, is_dir)
    }
}

/// Renames `url` to `new_name` in the same folder.
pub fn rename(url: &str, new_name: &str) -> io::Result<()> {
    if adb::is_adb_str(url) {
        Err(read_only_adb())
    } else if sftp::is_sftp(Path::new(url)) {
        Err(read_only_sftp())
    } else {
        ftp::rename(url, new_name)
    }
}

/// Makes the folder `name` inside `dir_url`.
pub fn make_dir(dir_url: &str, name: &str) -> io::Result<()> {
    if adb::is_adb_str(dir_url) {
        Err(read_only_adb())
    } else if sftp::is_sftp(Path::new(dir_url)) {
        Err(read_only_sftp())
    } else {
        ftp::make_dir(dir_url, name)
    }
}

/// Uploads a local file into the remote folder `dir_url`.
pub fn upload(local: &Path, dir_url: &str) -> io::Result<()> {
    if adb::is_adb_str(dir_url) {
        Err(read_only_adb())
    } else if sftp::is_sftp(Path::new(dir_url)) {
        Err(read_only_sftp())
    } else {
        ftp::upload(local, dir_url)
    }
}

/// Uploads a local file or folder, with all it holds, into `dir_url`.
pub fn upload_tree(local: &Path, dir_url: &str) -> io::Result<()> {
    if adb::is_adb_str(dir_url) {
        Err(read_only_adb())
    } else if sftp::is_sftp(Path::new(dir_url)) {
        Err(read_only_sftp())
    } else {
        ftp::upload_tree(local, dir_url)
    }
}
