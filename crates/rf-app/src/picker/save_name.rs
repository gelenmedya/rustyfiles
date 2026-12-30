//! The Save dialog returns a path. Only the calling program should create the file.

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum SaveName {
    Use(PathBuf),
    Ask(PathBuf),
}

// A broken link still owns its name. Access denied does not mean a name is free either.
fn taken(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub(super) fn check(target: PathBuf, automatic: bool) -> io::Result<SaveName> {
    if !taken(&target)? {
        Ok(SaveName::Use(target))
    } else if automatic {
        numbered(&target).map(SaveName::Use)
    } else {
        Ok(SaveName::Ask(target))
    }
}

pub(super) fn numbered(target: &Path) -> io::Result<PathBuf> {
    let name = target.file_name().and_then(|n| n.to_str()).ok_or(ErrorKind::InvalidInput)?;
    let (stem, ext) = rf_core::rename::split_ext(name, false);
    // Continue "photo (1).png" as "photo (2).png", not "photo (1) (1).png".
    let numbered = stem.strip_suffix(')').and_then(|s| s.rsplit_once(" (")).and_then(|(base, digits)| {
        let n = digits.parse::<u32>().ok()?;
        (!base.is_empty() && n.to_string() == digits).then(|| (format!("{base}{ext}"), n))
    });
    let (base, start) = numbered.unwrap_or_else(|| (name.to_owned(), 0));
    for offset in 1..=10_000 {
        let n = start.checked_add(offset).ok_or(ErrorKind::InvalidInput)?;
        let leaf = rf_core::organize::numbered_name(&base, n);
        rf_core::rename::validate(&leaf).map_err(|_| ErrorKind::InvalidInput)?;
        let candidate = target.with_file_name(leaf);
        if !taken(&candidate)? {
            return Ok(candidate);
        }
    }
    Err(ErrorKind::AlreadyExists.into())
}

#[cfg(test)]
mod tests {
    use super::{SaveName, check, numbered};
    use std::fs;
    use std::path::Path;

    #[test]
    fn keep_both_only_suggests_a_name_and_leaves_the_files_to_the_app() {
        let dir = std::env::temp_dir().join(format!("rf-save-name-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let photo = dir.join("photo.png");
        let first = dir.join("photo (1).png");
        let second = dir.join("photo (2).png");
        let third = dir.join("photo (3).png");
        for automatic in [false, true] {
            assert_eq!(check(photo.clone(), automatic).unwrap(), SaveName::Use(photo.clone()));
        }
        fs::write(&photo, b"original").unwrap();
        assert_eq!(check(photo.clone(), false).unwrap(), SaveName::Ask(photo.clone()));
        assert_eq!(check(photo.clone(), true).unwrap(), SaveName::Use(first.clone()));
        assert!(!first.exists());
        // Another program took the first name while the question was open.
        fs::write(&first, b"other").unwrap();
        assert_eq!(numbered(&photo).unwrap(), second);
        assert_eq!(numbered(&first).unwrap(), second);
        fs::create_dir(&second).unwrap();
        assert_eq!(check(photo.clone(), true).unwrap(), SaveName::Use(third.clone()));
        assert!(!third.exists());
        assert_eq!(fs::read(&photo).unwrap(), b"original");
        assert_eq!(fs::read(&first).unwrap(), b"other");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_number_goes_before_the_last_extension_or_after_an_extensionless_name() {
        for (name, expected) in [("report.v2.PDF", "report.v2 (1).PDF"), (".env", ".env (1)"), ("שלום", "שלום (1)"), ("📷.jpg", "📷 (1).jpg")] {
            assert_eq!(numbered(Path::new(name)).unwrap(), Path::new(expected));
        }
    }

    #[test]
    fn a_failed_name_check_never_allows_replacement() {
        assert!(check("bad\0name.txt".into(), true).is_err());
        assert!(numbered(Path::new("bad\0name.txt")).is_err());
    }
}
