//! The last step of a download: a finished file gets its final name, and
//! nothing that has this name already is ever replaced.

use std::fs;
use std::io::{ErrorKind, Result};
use std::path::Path;

use drive_system::place::{rename_new, unknown_here as refused};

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
    #[cfg(unix)]
    use std::io::Error;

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

    #[cfg(unix)]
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
