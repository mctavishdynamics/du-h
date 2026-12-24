//! Files and folders that only this user can read. On Unix that is their
//! mode. On Windows it is an access list that names the user alone and takes
//! nothing over from the folder above.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;

/// Makes a folder and those above it that are missing.
pub fn dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut b = fs::DirBuilder::new();
        b.recursive(true).mode(0o700).create(path)
    }
    #[cfg(windows)]
    {
        if path.is_dir() {
            return Ok(());
        }
        if let Some(above) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            dir(above)?;
        }
        match crate::windows::access::create_dir(path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && path.is_dir() => Ok(()),
            r => r,
        }
    }
}

/// Takes a folder that exists away from everybody else.
pub fn close_to_others(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::metadata(path)?.permissions().mode() & 0o077 != 0 {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }
    #[cfg(windows)]
    crate::windows::access::only_me(path)
}

/// Takes a file that exists away from everybody else.
pub fn close_file(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
    }
    #[cfg(windows)]
    crate::windows::access::only_me(path)
}

/// Options that give a file which they make to this user alone. On Windows
/// the folder decides that; [`create_new`] does it for any folder.
pub fn options() -> OpenOptions {
    #[allow(unused_mut)]
    let mut o = OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o
}

/// Makes a new file for this user alone, in any folder. A file that exists
/// is an error.
pub fn create_new(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        options().write(true).create_new(true).open(path)
    }
    #[cfg(windows)]
    crate::windows::access::create_new(path)
}

/// Opens what another program left, for reading. A link and everything that
/// is no plain file are an error.
pub fn open_plain(path: &Path) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut o, libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(
        &mut o,
        windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
    );
    let file = o.open(path)?;
    match file.metadata()?.is_file() {
        true => Ok(file),
        false => Err(io::Error::other("it is no plain file")),
    }
}

/// Makes the entries of a folder durable, where the system needs to be told.
/// Windows writes them to the journal of the disk by itself.
pub fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(windows)]
    let _ = path;
    Ok(())
}

/// Writes a file through a synced one beside it, `tmp`, and a rename.
pub fn write(path: &Path, tmp: &Path, bytes: &[u8]) -> io::Result<()> {
    let written = (|| {
        let mut f = create_new(tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(tmp, path)
    })();
    if let Err(e) = written {
        if e.kind() != io::ErrorKind::AlreadyExists {
            let _ = fs::remove_file(tmp);
        }
        return Err(e);
    }
    path.parent().map_or(Ok(()), sync_dir)
}

/// Reading and writing at a place of a file, without its cursor. On Windows
/// the cursor moves, so nothing may count on it.
pub trait At {
    fn read_some_at(&self, buf: &mut [u8], at: u64) -> io::Result<usize>;
    fn read_all_at(&self, buf: &mut [u8], at: u64) -> io::Result<()>;
    fn write_full_at(&self, buf: &[u8], at: u64) -> io::Result<()>;
}

impl At for File {
    fn read_some_at(&self, buf: &mut [u8], at: u64) -> io::Result<usize> {
        #[cfg(unix)]
        return std::os::unix::fs::FileExt::read_at(self, buf, at);
        #[cfg(windows)]
        std::os::windows::fs::FileExt::seek_read(self, buf, at)
    }

    fn read_all_at(&self, mut buf: &mut [u8], mut at: u64) -> io::Result<()> {
        while !buf.is_empty() {
            match self.read_some_at(buf, at) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    buf = &mut buf[n..];
                    at += n as u64;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn write_full_at(&self, buf: &[u8], at: u64) -> io::Result<()> {
        #[cfg(unix)]
        return std::os::unix::fs::FileExt::write_all_at(self, buf, at);
        #[cfg(windows)]
        {
            let (mut buf, mut at) = (buf, at);
            while !buf.is_empty() {
                match std::os::windows::fs::FileExt::seek_write(self, buf, at) {
                    Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                    Ok(n) => {
                        buf = &buf[n..];
                        at += n as u64;
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        }
    }
}

/// At most `most` bytes of a file that another program left.
pub fn read_plain(path: &Path, most: u64) -> io::Result<Vec<u8>> {
    let file = open_plain(path)?;
    if file.metadata()?.len() > most {
        return Err(io::Error::other("it is too large"));
    }
    let mut bytes = Vec::new();
    file.take(most).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::tests::Folder;

    #[test]
    fn what_is_private_is_closed_to_others() {
        let f = Folder::new("private");
        let deep = f.0.join("a/b");
        dir(&deep).unwrap();
        dir(&deep).unwrap();
        let file = deep.join("key");
        write(&file, &deep.join("key.tmp"), b"one").unwrap();
        write(&file, &deep.join("key.tmp"), b"two").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"two");
        assert!(!deep.join("key.tmp").exists());
        assert!(create_new(&file).is_err(), "never over another file");
        // One that was open to everybody is closed.
        let open = f.0.join("open");
        fs::create_dir(&open).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&open, fs::Permissions::from_mode(0o755)).unwrap();
        }
        close_to_others(&open).unwrap();
        for p in [&f.0.join("a"), &deep, &file, &open] {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(p).unwrap().permissions().mode();
                assert_eq!(mode & 0o077, 0, "{}", p.display());
            }
            #[cfg(windows)]
            {
                let list = crate::windows::access::list(p).unwrap();
                // Wine keeps a mode in the place of a list.
                if crate::windows::is_wine() {
                    println!("wine: {list:?}");
                    continue;
                }
                assert!(list.protected, "{}", p.display());
                assert_eq!(list.who, [crate::windows::access::me().unwrap()]);
            }
        }
    }

    #[test]
    fn a_place_is_read_and_written_and_a_link_is_not_followed() {
        let f = Folder::new("at");
        let path = f.0.join("x");
        fs::write(&path, b"0123456789").unwrap();
        let file = options().read(true).write(true).open(&path).unwrap();
        file.write_full_at(b"ab", 4).unwrap();
        let mut four = [0; 4];
        file.read_all_at(&mut four, 3).unwrap();
        assert_eq!(&four, b"3ab6");
        assert!(file.read_all_at(&mut four, 8).is_err());
        assert_eq!(read_plain(&path, 10).unwrap(), b"0123ab6789");
        assert!(read_plain(&path, 9).is_err());
        assert!(open_plain(&f.0).is_err());
        let link = f.0.join("link");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&path, &link);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&path, &link);
        if made.is_ok() {
            assert!(open_plain(&link).is_err());
        }
    }
}
