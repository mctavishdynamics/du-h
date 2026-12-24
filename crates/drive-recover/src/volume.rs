//! What a volume needs from its system: the free space, an opening that
//! follows no link, a name that is given without replacing anything, and the
//! time of a file.

use std::fs;
use std::io;
use std::path::Path;
use std::time::SystemTime;

/// The bytes that this user can still write below `path`.
#[cfg(unix)]
pub fn free_space(path: &Path) -> Option<u64> {
    let s = rustix::fs::statvfs(path).ok()?;
    #[allow(clippy::useless_conversion)] // The numbers are smaller on macOS.
    u64::from(s.f_bavail).checked_mul(u64::from(s.f_frsize))
}

#[cfg(windows)]
pub fn free_space(path: &Path) -> Option<u64> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let path = wide(path).ok()?;
    let mut free = 0u64;
    let none = std::ptr::null_mut();
    // SAFETY: the path ends with a zero and `free` lives through the call.
    let ok = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, none, none) };
    (ok != 0).then_some(free)
}

#[cfg(not(any(unix, windows)))]
pub fn free_space(_: &Path) -> Option<u64> {
    None
}

/// Opens a part of a file for writing, and never through a link.
pub(crate) fn open_partial(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let no_follow = rustix::fs::OFlags::NOFOLLOW.bits();
        options.mode(0o600).custom_flags(no_follow as i32);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    // Windows opens the link itself where Unix refuses.
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("it is a link or a special file"));
    }
    Ok(file)
}

/// Sets the time of the last change of a file or a folder.
pub(crate) fn set_modified(path: &Path, time: SystemTime) -> io::Result<()> {
    #[cfg(not(windows))]
    let file = fs::File::open(path)?;
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_WRITE_ATTRIBUTES,
        };
        // A folder opens only with the first flag, and the right to read is
        // not the right to set a time.
        fs::OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?
    };
    file.set_times(fs::FileTimes::new().set_modified(time))
}

/// Gives a file its final name on a volume without hard links. An entry
/// that exists is an error.
pub(crate) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
        let (from, to) = (wide(from)?, wide(to)?);
        // SAFETY: both paths end with a zero. Without a flag it replaces nothing.
        match unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        }
    }
    #[cfg(not(windows))]
    {
        if fs::symlink_metadata(to).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} exists", to.display()),
            ));
        }
        fs::rename(from, to)
    }
}

/// A path for a call of the system, also when it is long.
#[cfg(windows)]
fn wide(path: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let path = std::path::absolute(path)?;
    let text: Vec<u16> = path.as_os_str().encode_wide().collect();
    let slash = u16::from(b'\\');
    let head: &str = match () {
        _ if text.starts_with(&[slash, slash, u16::from(b'?'), slash]) => "",
        _ if text.starts_with(&[slash, slash]) => r"\\?\UNC",
        _ => r"\\?\",
    };
    let rest = if head.ends_with('C') {
        &text[1..]
    } else {
        &text[..]
    };
    Ok(head
        .encode_utf16()
        .chain(rest.iter().copied())
        .chain([0])
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_is_never_opened_through_a_link_and_a_name_never_taken() {
        let dir = tempfile_dir();
        let (a, b) = (dir.join("a"), dir.join("b"));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        let taken = rename_new(&a, &b).unwrap_err();
        assert_eq!(taken.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&b).unwrap(), b"b");
        rename_new(&a, &dir.join("c")).unwrap();
        assert!(!a.exists());
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&b, &a);
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&b, &a);
        // Windows lets only some people make a link.
        if linked.is_ok() {
            assert!(open_partial(&a).is_err());
            assert_eq!(fs::read(&b).unwrap(), b"b");
        }
        assert!(free_space(&dir).unwrap() > 0);
        let then = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        for p in [&b, &dir] {
            set_modified(p, then).unwrap();
            assert_eq!(fs::metadata(p).unwrap().modified().unwrap(), then);
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    fn tempfile_dir() -> std::path::PathBuf {
        let name = format!("drive-volume-{}", drive_archive::Id::random().hex());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).unwrap();
        dir
    }
}
