//! Files below an opened folder. Every step starts from a handle and takes
//! one plain name, and no link of any kind is ever followed, so that no
//! name and no link of anybody leads out of the folder.

use std::fs::File;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::Path;
use std::ptr::null;

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FileDispositionInformation, FileLinkInformation, FileRenameInformation,
    FileRenameInformationEx, NtCreateFile, NtSetInformationFile, FILE_CREATE, FILE_DIRECTORY_FILE,
    FILE_LINK_INFORMATION, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_FOR_BACKUP_INTENT,
    FILE_OPEN_REPARSE_POINT, FILE_OVERWRITE_IF, FILE_RENAME_INFORMATION,
    FILE_RENAME_POSIX_SEMANTICS, FILE_RENAME_REPLACE_IF_EXISTS, FILE_SYNCHRONOUS_IO_NONALERT,
};
use windows_sys::Win32::Foundation::{
    RtlNtStatusToDosError, ERROR_NO_MORE_FILES, NTSTATUS, OBJ_CASE_INSENSITIVE,
    STATUS_DELETE_PENDING, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo, GetFileInformationByHandleEx,
    GetVolumeInformationByHandleW, DELETE, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_ID_BOTH_DIR_INFO,
    FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_TRAVERSE, FILE_WRITE_ATTRIBUTES, SYNCHRONIZE,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

const ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

/// Why Windows cannot hold a file of this name, if it cannot.
pub fn name_problem(name: &str) -> Option<&'static str> {
    let bad = |c: char| c < ' ' || r#"<>:"/\|?*"#.contains(c);
    if name.is_empty() || name.contains(bad) {
        return Some("its name has a character that Windows does not allow");
    }
    if name.ends_with(['.', ' ']) {
        return Some("its name ends with a dot or a space, which Windows does not allow");
    }
    if name.encode_utf16().count() > 255 {
        return Some("its name is too long for Windows");
    }
    let stem = name.split('.').next().unwrap_or("").trim_end();
    let stem = stem.to_ascii_uppercase();
    let numbered = |s: &str| {
        s.strip_prefix("COM")
            .or(s.strip_prefix("LPT"))
            .is_some_and(|n| {
                let mut c = n.chars();
                matches!(c.next(), Some('0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'))
                    && c.next().is_none()
            })
    };
    let devices = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];
    if devices.contains(&stem.as_str()) || numbered(&stem) {
        return Some("its name is the one of a device of Windows");
    }
    None
}

fn status(s: NTSTATUS) -> io::Result<()> {
    if s >= 0 {
        return Ok(());
    }
    // It goes with the last program that has it open.
    if s == STATUS_DELETE_PENDING {
        return Err(io::ErrorKind::NotFound.into());
    }
    // SAFETY: it only looks up a number.
    Err(io::Error::from_raw_os_error(
        unsafe { RtlNtStatusToDosError(s) } as i32,
    ))
}

/// A folder that is open.
pub struct Dir(File);

impl Dir {
    /// Opens a folder by its path. One that is a link is an error.
    pub fn open(path: &Path) -> io::Result<Self> {
        use std::os::windows::fs::OpenOptionsExt;
        let f = std::fs::OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE)
            .share_mode(ALL)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        Self::of(f)
    }

    fn of(f: File) -> io::Result<Self> {
        let m = f.metadata()?;
        // A link to a folder is no folder for the library.
        if !m.is_dir() || is_link(&f)? {
            return Err(io::Error::other("it is a link or a special file"));
        }
        Ok(Self(f))
    }

    pub fn file(&self) -> &File {
        &self.0
    }

    fn at(&self, name: &str, access: u32, share: u32, how: u32, what: u32) -> io::Result<File> {
        if let Some(why) = name_problem(name) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, why));
        }
        let mut name: Vec<u16> = name.encode_utf16().collect();
        let bytes = size_of_val(&name[..]) as u16;
        let name = UNICODE_STRING {
            Length: bytes,
            MaximumLength: bytes,
            Buffer: name.as_mut_ptr(),
        };
        let object = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: self.0.as_raw_handle(),
            ObjectName: &name,
            Attributes: OBJ_CASE_INSENSITIVE,
            SecurityDescriptor: null(),
            SecurityQualityOfService: null(),
        };
        let what = what
            | FILE_OPEN_REPARSE_POINT
            | FILE_SYNCHRONOUS_IO_NONALERT
            | FILE_OPEN_FOR_BACKUP_INTENT;
        let mut h = std::ptr::null_mut();
        // SAFETY: the name and the attributes live through the call, and the
        // file owns the new handle.
        unsafe {
            let mut io: IO_STATUS_BLOCK = std::mem::zeroed();
            let usual = FILE_ATTRIBUTE_NORMAL;
            let access = access | SYNCHRONIZE | FILE_READ_ATTRIBUTES;
            let s = NtCreateFile(
                &mut h,
                access,
                &object,
                &mut io,
                null(),
                usual,
                share,
                how,
                what,
                null(),
                0,
            );
            status(s)?;
            Ok(File::from_raw_handle(h))
        }
    }

    /// The entry itself, for a look at what it is.
    pub fn look(&self, name: &str) -> io::Result<File> {
        self.at(name, 0, ALL, FILE_OPEN, 0)
    }

    pub fn dir(&self, name: &str) -> io::Result<Self> {
        let access = FILE_LIST_DIRECTORY | FILE_TRAVERSE;
        Self::of(self.at(name, access, ALL, FILE_OPEN, 0)?)
    }

    /// Makes a folder. One that exists is an error.
    pub fn mkdir(&self, name: &str) -> io::Result<()> {
        self.at(
            name,
            FILE_LIST_DIRECTORY,
            ALL,
            FILE_CREATE,
            FILE_DIRECTORY_FILE,
        )?;
        Ok(())
    }

    /// Opens a file for reading. A link is an error.
    pub fn read(&self, name: &str) -> io::Result<File> {
        plain(self.at(
            name,
            FILE_GENERIC_READ,
            ALL,
            FILE_OPEN,
            FILE_NON_DIRECTORY_FILE,
        )?)
    }

    /// Whether no program has the file open for writing: Windows lets nobody
    /// share it with one who forbids that.
    pub fn unwritten(&self, name: &str) -> io::Result<bool> {
        self.lets(name, FILE_GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_DELETE)
    }

    /// Whether every program that has the file open lets others move it.
    pub fn replaceable(&self, name: &str) -> io::Result<bool> {
        self.lets(name, DELETE, ALL)
    }

    fn lets(&self, name: &str, access: u32, share: u32) -> io::Result<bool> {
        use windows_sys::Win32::Foundation::{ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION};
        match self.at(name, access, share, FILE_OPEN, FILE_NON_DIRECTORY_FILE) {
            Ok(f) => plain(f).map(|_| true),
            Err(e) => {
                let busy = [ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION];
                match e.raw_os_error().is_some_and(|c| busy.contains(&(c as u32))) {
                    true => Ok(false),
                    false => Err(e),
                }
            }
        }
    }

    /// Makes a file for writing: a new one, or in the place of the contents
    /// that it has.
    pub fn write(&self, name: &str, new: bool) -> io::Result<File> {
        let how = if new { FILE_CREATE } else { FILE_OVERWRITE_IF };
        let access = FILE_GENERIC_WRITE | FILE_WRITE_ATTRIBUTES;
        plain(self.at(name, access, ALL, how, FILE_NON_DIRECTORY_FILE)?)
    }

    /// Moves an entry to another folder or name, and over nothing.
    pub fn rename(&self, name: &str, to: &Dir, new: &str) -> io::Result<()> {
        let f = self.at(name, DELETE, ALL, FILE_OPEN, 0)?;
        set_name(&f, to, new, FileRenameInformation, 0)
    }

    /// Moves a file over another one in one step, with whoever reads the old
    /// one. A program that does not let go of it makes this fail.
    pub fn replace(&self, name: &str, to: &Dir, new: &str) -> io::Result<()> {
        let f = self.at(name, DELETE, ALL, FILE_OPEN, FILE_NON_DIRECTORY_FILE)?;
        let how = FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS;
        set_name(&f, to, new, FileRenameInformationEx, how)
    }

    /// Gives a file one more name, where the disk can do that.
    pub fn link(&self, name: &str, to: &Dir, new: &str) -> io::Result<()> {
        let f = self.at(
            name,
            FILE_WRITE_ATTRIBUTES,
            ALL,
            FILE_OPEN,
            FILE_NON_DIRECTORY_FILE,
        )?;
        set_name(&f, to, new, FileLinkInformation, 0)
    }

    /// Removes one file name.
    pub fn remove(&self, name: &str) -> io::Result<()> {
        let f = self.at(name, DELETE, ALL, FILE_OPEN, FILE_NON_DIRECTORY_FILE)?;
        let gone = true;
        // SAFETY: the structure of this class is the one byte.
        status(unsafe {
            let mut io: IO_STATUS_BLOCK = std::mem::zeroed();
            let at = (&raw const gone).cast();
            NtSetInformationFile(
                f.as_raw_handle(),
                &mut io,
                at,
                1,
                FileDispositionInformation,
            )
        })
    }

    /// The names of the entries. One that is no valid text comes as an error
    /// with what can be shown of it.
    pub fn names(&self) -> io::Result<Vec<Result<String, String>>> {
        let mut out = Vec::new();
        let mut buf = vec![0u64; 8 << 10];
        let mut class = FileIdBothDirectoryRestartInfo;
        loop {
            // SAFETY: the buffer is aligned and as long as the call is told,
            // and each entry says where the next one is.
            unsafe {
                let (at, size) = (buf.as_mut_ptr().cast(), size_of_val(&buf[..]) as u32);
                if GetFileInformationByHandleEx(self.0.as_raw_handle(), class, at, size) == 0 {
                    let e = io::Error::last_os_error();
                    if e.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                        return Ok(out);
                    }
                    return Err(e);
                }
                class = FileIdBothDirectoryInfo;
                let mut at = buf.as_ptr().cast::<u8>();
                loop {
                    let e = at.cast::<FILE_ID_BOTH_DIR_INFO>();
                    let len = (*e).FileNameLength as usize / 2;
                    let name = std::slice::from_raw_parts((&raw const (*e).FileName).cast(), len);
                    if name != [u16::from(b'.')] && name != [u16::from(b'.'); 2] {
                        let shown = |_| String::from_utf16_lossy(name);
                        out.push(String::from_utf16(name).map_err(shown));
                    }
                    match (*e).NextEntryOffset as usize {
                        0 => break,
                        n => at = at.add(n),
                    }
                }
            }
        }
    }

    /// The number and the kind of the volume.
    pub fn volume(&self) -> io::Result<String> {
        let (mut serial, mut kind) = (0u32, [0u16; 64]);
        let none = std::ptr::null_mut;
        // SAFETY: the name of the kind is as long as the call is told.
        super::done(unsafe {
            GetVolumeInformationByHandleW(
                self.0.as_raw_handle(),
                none(),
                0,
                &mut serial,
                none().cast(),
                none().cast(),
                kind.as_mut_ptr(),
                kind.len() as u32,
            )
        })?;
        Ok(format!("{serial:08x} {}", super::from_wide(&kind)))
    }
}

/// Whether an open entry is a link, a mounted disk or another reparse point.
pub fn is_link(f: &File) -> io::Result<bool> {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    Ok(f.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
}

fn plain(f: File) -> io::Result<File> {
    match f.metadata()?.is_file() && !is_link(&f)? {
        true => Ok(f),
        false => Err(io::Error::other("it is a link or a special file")),
    }
}

/// The structures for a new name and for one more name are the same.
fn set_name(f: &File, to: &Dir, new: &str, class: i32, flags: u32) -> io::Result<()> {
    const { assert!(size_of::<FILE_RENAME_INFORMATION>() == size_of::<FILE_LINK_INFORMATION>()) };
    if let Some(why) = name_problem(new) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, why));
    }
    let new: Vec<u16> = new.encode_utf16().collect();
    let head = std::mem::offset_of!(FILE_RENAME_INFORMATION, FileName);
    let size = head + size_of_val(&new[..]);
    let mut buf = vec![0u64; size.max(size_of::<FILE_RENAME_INFORMATION>()).div_ceil(8)];
    // SAFETY: the buffer is aligned and holds the structure and the name.
    status(unsafe {
        let i = buf.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
        (*i).Anonymous.Flags = flags;
        (*i).RootDirectory = to.0.as_raw_handle();
        (*i).FileNameLength = size_of_val(&new[..]) as u32;
        let at = buf.as_mut_ptr().cast::<u8>().add(head).cast::<u16>();
        std::ptr::copy_nonoverlapping(new.as_ptr(), at, new.len());
        let mut io: IO_STATUS_BLOCK = std::mem::zeroed();
        let len = size_of_val(&buf[..]) as u32;
        NtSetInformationFile(f.as_raw_handle(), &mut io, buf.as_ptr().cast(), len, class)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::tests::Folder;
    use std::fs;
    use std::io::{Read, Write};

    #[test]
    fn names_that_windows_cannot_hold_are_known() {
        for bad in [
            "",
            "a:b",
            "a\\b",
            "a/b",
            "..",
            ".",
            "x.",
            "x ",
            "CON",
            "con.txt",
            "NUL.tar.gz",
            "com1",
            "LPT\u{b9}",
            "a\u{1}",
            "q?",
            "aux .txt",
        ] {
            assert!(name_problem(bad).is_some(), "{bad:?}");
        }
        for good in [
            "a", ".x", "con1", "COM", "COM10", "console", "a b", "\u{e9}",
        ] {
            assert_eq!(name_problem(good), None, "{good:?}");
        }
    }

    #[test]
    fn entries_are_moved_and_never_over_another() {
        let f = Folder::new("at");
        let d = Dir::open(&f.0).unwrap();
        d.mkdir("sub").unwrap();
        assert_eq!(
            d.mkdir("sub").unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        let sub = d.dir("sub").unwrap();
        d.write("a", true).unwrap().write_all(b"a").unwrap();
        assert!(d.write("a", true).is_err());
        sub.write("b", true).unwrap().write_all(b"b").unwrap();
        let e = d.rename("a", &sub, "b").unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists, "{e:?}");
        let old = crate::windows::file::of(&d.look("a").unwrap()).unwrap();
        d.rename("a", &sub, "A long name").unwrap();
        let new = crate::windows::file::of(&sub.look("A long name").unwrap()).unwrap();
        assert_eq!((new.device, new.number), (old.device, old.number));
        assert_eq!(d.look("a").unwrap_err().kind(), io::ErrorKind::NotFound);
        let mut names: Vec<_> = sub
            .names()
            .unwrap()
            .into_iter()
            .map(Result::unwrap)
            .collect();
        names.sort();
        assert_eq!(names, ["A long name", "b"]);
        // One step: whoever has the old file keeps it, under its other name.
        sub.link("b", &d, "kept").unwrap();
        sub.replace("A long name", &sub, "b").unwrap();
        let mut text = String::new();
        sub.read("b").unwrap().read_to_string(&mut text).unwrap();
        d.read("kept").unwrap().read_to_string(&mut text).unwrap();
        assert_eq!(text, "ab");
        d.remove("kept").unwrap();
        assert!(d.read("kept").is_err() && d.read("sub").is_err());
        assert!(!d.volume().unwrap().is_empty());
        // A folder with an open file in it may not move; without, it does.
        drop(sub);
        d.rename("sub", &d, "other").unwrap();
        assert!(d.dir("sub").is_err() && d.dir("other").is_ok());
    }

    #[test]
    fn a_writer_is_noticed_and_a_link_is_not_followed() {
        let f = Folder::new("writer");
        let d = Dir::open(&f.0).unwrap();
        let mut w = d.write("a", true).unwrap();
        w.write_all(b"x").unwrap();
        assert!(!d.unwritten("a").unwrap());
        drop(w);
        assert!(d.unwritten("a").unwrap());
        d.mkdir("real").unwrap();
        let (real, link) = (f.0.join("real"), f.0.join("link"));
        if std::os::windows::fs::symlink_dir(&real, &link).is_ok() {
            assert!(is_link(&d.look("link").unwrap()).unwrap());
            assert!(d.dir("link").is_err());
            assert!(Dir::open(&link).is_err());
        }
        if std::os::windows::fs::symlink_file(f.0.join("a"), f.0.join("la")).is_ok() {
            assert!(d.read("la").is_err() && d.write("la", false).is_err());
            assert_eq!(fs::read(f.0.join("a")).unwrap(), b"x");
        }
    }
}
