//! Fiu reads the same list here as it does for a paste in Explorer (issues 3930 and 615).
//! Its shell extension writes it in crates/shell/src/request.rs in reiterstahl/fiu.

use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::fileops::Transfer;
use crate::runcmd::{Found, Started};

/// Fiu installs for the current user. Never start a program from that writable folder with administrator rights.
/// If Windows cannot tell us, leave it alone too.
pub fn installed() -> Option<PathBuf> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token = HANDLE::default();
    let mut elevation = TOKEN_ELEVATION::default();
    let mut size = 0;
    // SAFETY: the buffer has the size of the requested record. The token is ours and closed on either result.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let read = GetTokenInformation(token, TokenElevation, Some((&raw mut elevation).cast()), size_of::<TOKEN_ELEVATION>() as u32, &mut size);
        let _ = CloseHandle(token);
        read.ok()?;
    }
    if elevation.TokenIsElevated != 0 {
        return None;
    }
    let exe = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"Programs\Fiu\fiuw.exe");
    (exe.is_absolute() && exe.is_file()).then_some(exe)
}

pub fn hand_over(exe: &Path, kind: Transfer, sources: &[PathBuf], dest: &Path, lists: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(crate::teracopy::takes(sources, dest), "not plain paths");
    let here = crate::teracopy::new_list_dir(lists, "fiu")?;
    // Fiu deletes request-*.txt once read. An unread list goes with the other old drops.
    let list = here.join("request-rustyfiles.txt");
    std::fs::File::create_new(&list)?.write_all(&request(sources, dest))?;
    let args = arguments(kind, &list);
    match crate::runcmd::start(&Found { exe: exe.to_path_buf(), args }, exe.parent().unwrap_or(dest)) {
        Started::Failed(why) => {
            let _ = std::fs::remove_file(list);
            anyhow::bail!(why)
        }
        Started::Yes | Started::Pending | Started::Declined => Ok(()),
    }
}

fn arguments(kind: Transfer, list: &Path) -> String {
    // Fiu stops reading arguments at --list, so --move has to come first.
    let action = if kind == Transfer::Move { "--move " } else { "" };
    format!("{action}--list \"{}\"", list.display())
}

/// UTF-16LE, destination first, a zero between paths and none at the end (it would mean another file).
fn request(sources: &[PathBuf], dest: &Path) -> Vec<u8> {
    let folder = dest.as_os_str().encode_wide();
    let files = sources.iter().flat_map(|s| std::iter::once(0).chain(s.as_os_str().encode_wide()));
    folder.chain(files).flat_map(u16::to_le_bytes).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_move_puts_the_flag_before_the_list() {
        let list = Path::new(r"C:\two words\request-rustyfiles.txt");
        assert_eq!(arguments(Transfer::Copy, list), r#"--list "C:\two words\request-rustyfiles.txt""#);
        assert_eq!(arguments(Transfer::Move, list), r#"--move --list "C:\two words\request-rustyfiles.txt""#);
    }

    #[test]
    fn the_folder_and_each_file_arrive_as_written() {
        let files = [PathBuf::from(r"C:\çağrı & 100%.txt"), PathBuf::from(r"C:\日本\📷.jpg")];
        let bytes = request(&files, Path::new(r"D:\"));
        let expected = "D:\\\0C:\\çağrı & 100%.txt\0C:\\日本\\📷.jpg";
        assert_eq!(bytes, expected.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>());
    }
}
