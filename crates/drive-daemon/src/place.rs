//! The last step of a download: a finished file gets its final name, and
//! nothing that has this name already is ever replaced.

use std::fs;
use std::io::{Error, ErrorKind, Result};
use std::path::Path;

/// Gives `from` the name `to` in the same folder. An entry that exists is
/// the error `AlreadyExists`.
pub fn put_in_place(from: &Path, to: &Path) -> Result<()> {
    let mut last = ErrorKind::Unsupported.into();
    for way in WAYS {
        match way(from, to) {
            Err(e) if refused(&e) => last = e,
            other => return other,
        }
    }
    Err(last)
}

type Way = fn(&Path, &Path) -> Result<()>;

/// The first is one step of the file system. Several file systems lack it:
/// most of those have hard links, and FAT and its like have neither.
const WAYS: &[Way] = &[rename_new, link, reserve];

/// The file system does not know this way; it may know another.
fn refused(e: &Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP | libc::EPERM | libc::EMLINK)
    )
}

fn rename_new(from: &Path, to: &Path) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(Error::other);
    let (from, to) = (c(from)?, c(to)?);
    // SAFETY: both are NUL-terminated paths that live through the call.
    let r = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if r == 0 {
        Ok(())
    } else {
        Err(Error::last_os_error())
    }
}

fn link(from: &Path, to: &Path) -> Result<()> {
    fs::hard_link(from, to)?;
    fs::remove_file(from)
}

/// Takes the name with an empty file that only this call can have made, then
/// puts the finished file over it.
fn reserve(from: &Path, to: &Path) -> Result<()> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)?;
    fs::rename(from, to).inspect_err(|_| {
        let _ = fs::remove_file(to);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_way_moves_the_file_and_replaces_nothing() {
        let dir = std::env::temp_dir().join(format!("drive-place-{}", drive_archive::Id::random()));
        fs::create_dir_all(&dir).unwrap();
        for (i, way) in WAYS.iter().enumerate() {
            let (from, to) = (dir.join("partial"), dir.join(format!("final-{i}")));
            fs::write(&from, "new").unwrap();
            way(&from, &to).unwrap();
            assert_eq!(fs::read(&to).unwrap(), b"new", "way {i}");
            assert!(!from.exists(), "way {i}");
            fs::write(&from, "other").unwrap();
            let e = way(&from, &to).unwrap_err();
            assert_eq!(e.kind(), ErrorKind::AlreadyExists, "way {i}");
            assert_eq!(fs::read(&to).unwrap(), b"new", "way {i}");
            assert!(from.exists(), "way {i}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_way_that_the_file_system_lacks_is_passed_over() {
        for code in [libc::EINVAL, libc::ENOSYS, libc::EPERM, libc::EOPNOTSUPP] {
            assert!(refused(&Error::from_raw_os_error(code)));
        }
        for code in [libc::EEXIST, libc::ENOSPC, libc::EACCES, libc::EROFS] {
            assert!(!refused(&Error::from_raw_os_error(code)));
        }
    }
}
