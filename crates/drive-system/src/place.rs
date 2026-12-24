//! A name that is given in one step, and never over something that has it.

use std::io::{Error, Result};
use std::path::Path;

/// The real path of an entry, after every link. On Windows it has the form
/// that people know, without the prefix for long paths, when it can.
pub fn real(path: impl AsRef<Path>) -> Result<std::path::PathBuf> {
    let real = std::fs::canonicalize(path)?;
    #[cfg(windows)]
    if let Some(short) = crate::windows::without_prefix(&real) {
        return Ok(short);
    }
    Ok(real)
}

/// Gives `from` the name `to`. An entry that exists is the error
/// `AlreadyExists`. A file system can lack this; see [`unknown_here`].
pub fn rename_new(from: &Path, to: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        let (from, to) = (crate::disk::c_path(from)?, crate::disk::c_path(to)?);
        // SAFETY: both are NUL-terminated paths that live through the call.
        #[cfg(target_os = "linux")]
        let r = unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                from.as_ptr(),
                libc::AT_FDCWD,
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        // SAFETY: as above.
        #[cfg(target_os = "macos")]
        let r = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let r = {
            let _ = (from, to);
            return Err(std::io::ErrorKind::Unsupported.into());
        };
        match r {
            0 => Ok(()),
            _ => Err(Error::last_os_error()),
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};
        let (from, to) = (crate::windows::wide(from)?, crate::windows::wide(to)?);
        // SAFETY: both paths end with a zero and live through the call. It
        // replaces nothing without the flag for it.
        match unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } {
            0 => Err(Error::last_os_error()),
            _ => Ok(()),
        }
    }
}

/// The file system does not know this way; it may know another.
pub fn unknown_here(e: &Error) -> bool {
    #[cfg(unix)]
    {
        let lacks = [
            libc::EINVAL,
            libc::ENOSYS,
            libc::EOPNOTSUPP,
            libc::ENOTSUP,
            libc::EPERM,
            libc::EMLINK,
        ];
        e.raw_os_error().is_some_and(|c| lacks.contains(&c))
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{
            ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED,
            ERROR_TOO_MANY_LINKS,
        };
        e.raw_os_error().is_some_and(|c| {
            [
                ERROR_INVALID_FUNCTION,
                ERROR_NOT_SUPPORTED,
                ERROR_INVALID_PARAMETER,
                ERROR_TOO_MANY_LINKS,
            ]
            .contains(&(c as u32))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::tests::Folder;
    use std::fs;

    #[test]
    fn a_name_is_never_taken_from_another_file() {
        let f = Folder::new("place");
        let (a, b) = (f.0.join("a"), f.0.join("b"));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        let e = rename_new(&a, &b).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&b).unwrap(), b"b");
        rename_new(&a, &f.0.join("c")).unwrap();
        assert!(!a.exists());
        // Only another case of the same name is no other file.
        rename_new(&f.0.join("c"), &f.0.join("C")).unwrap();
    }
}
