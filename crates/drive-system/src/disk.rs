//! Disks and the identity of a file on them.

use std::io;
use std::path::Path;

/// What tells a file, and a state of it, from every other.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    /// The disk.
    pub device: u64,
    /// The file on it.
    pub number: u64,
    pub size: u64,
    pub modified_ns: i64,
    /// The last change of anything of it, which programs cannot set back.
    pub changed_ns: i64,
}

#[cfg(unix)]
pub(crate) fn c_path(path: &Path) -> io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)
}

/// Looks at the file at a path, through links.
pub fn identity(path: &Path) -> io::Result<Identity> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::metadata(path)?;
        Ok(Identity {
            device: m.dev(),
            number: m.ino(),
            size: m.size(),
            modified_ns: m.mtime() * 1_000_000_000 + m.mtime_nsec(),
            changed_ns: m.ctime() * 1_000_000_000 + m.ctime_nsec(),
        })
    }
    #[cfg(windows)]
    crate::windows::file::identity(path)
}

/// The bytes that this user can still write below a folder.
pub fn free(dir: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        let c = c_path(dir).ok()?;
        // SAFETY: statvfs writes into `st` for a valid NUL-terminated path.
        let (r, st) = unsafe {
            let mut st: libc::statvfs = std::mem::zeroed();
            (libc::statvfs(c.as_ptr(), &mut st), st)
        };
        #[allow(clippy::unnecessary_cast)] // The numbers are smaller on macOS.
        (r == 0).then(|| st.f_bavail as u64 * st.f_frsize as u64)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let dir = crate::windows::wide(dir).ok()?;
        let (mut free, none) = (0u64, std::ptr::null_mut());
        // SAFETY: the path ends with a zero and `free` lives here.
        let ok = unsafe { GetDiskFreeSpaceExW(dir.as_ptr(), &mut free, none, none) };
        (ok != 0).then_some(free)
    }
}

/// Whether a program serves the files here, as one of another drive does. It
/// can give a file a new identity at any time.
pub fn served_by_program(path: &Path) -> bool {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let Ok(c) = c_path(path) else {
            return false;
        };
        // SAFETY: statfs writes into `st` for a valid NUL-terminated path.
        let (r, st) = unsafe {
            let mut st: libc::statfs = std::mem::zeroed();
            (libc::statfs(c.as_ptr(), &mut st), st)
        };
        #[cfg(target_os = "linux")]
        return r == 0 && st.f_type == libc::FUSE_SUPER_MAGIC;
        #[cfg(target_os = "macos")]
        {
            let name = st.f_fstypename.map(|c| c as u8);
            r == 0 && name.windows(4).any(|w| w.eq_ignore_ascii_case(b"fuse"))
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = path;
        false
    }
}

/// Whether two places are on the same disk.
pub fn same(a: &Path, b: &Path) -> bool {
    match (identity(a), identity(b)) {
        (Ok(a), Ok(b)) => a.device == b.device,
        _ => false,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A folder of a test, which goes with it.
    pub(crate) struct Folder(pub PathBuf);

    impl Folder {
        pub(crate) fn new(name: &str) -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let name = format!("drive-system-{name}-{}-{n}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_file_keeps_its_identity_and_another_has_another() {
        let f = Folder::new("identity");
        let (a, b) = (f.0.join("a"), f.0.join("b"));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "bb").unwrap();
        let (was, other) = (identity(&a).unwrap(), identity(&b).unwrap());
        assert_ne!(was.number, other.number);
        assert_eq!((was.size, other.size), (1, 2));
        assert_ne!(was.modified_ns, 0);
        assert_eq!(identity(&a).unwrap(), was);
        let moved = f.0.join("c");
        fs::rename(&a, &moved).unwrap();
        let now = identity(&moved).unwrap();
        assert_eq!((now.device, now.number), (was.device, was.number));
        assert!(same(&moved, &b) && same(&f.0, &b));
        assert!(identity(&a).is_err());
        assert!(free(&f.0).unwrap() > 0);
        assert!(!served_by_program(&f.0));
    }
}
