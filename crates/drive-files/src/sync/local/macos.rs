//! The local side of a synchronization on macOS. The path of every step is
//! walked from the opened folder, one name at a time, over no symbolic link
//! and into no other file system, so that no name and no link of anybody
//! leads outside.
//!
//! Everything but the module `disk` also builds on Linux, where the tests of
//! the synchronization run it with `--cfg drive_sync_walk`.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};

use rustix::fs::{self as rfs, AtFlags, FileType, Mode, OFlags, RenameFlags};
use rustix::io::Errno;

use super::{join, split, Local, Scan, Stat, BESIDE, MARKER, REMOVED};
use crate::sync::ignore::Ignore;

pub struct Root {
    fd: OwnedFd,
    pub path: PathBuf,
}

fn nanos(seconds: i64, more: i64) -> i64 {
    seconds.saturating_mul(1_000_000_000).saturating_add(more)
}

// The fields have other types on each system.
#[allow(clippy::unnecessary_cast)]
fn of(s: &rfs::Stat) -> Stat {
    #[cfg(target_os = "macos")]
    let born_ns = nanos(s.st_birthtime as i64, s.st_birthtime_nsec as i64);
    #[cfg(not(target_os = "macos"))]
    let born_ns = 0;
    Stat {
        ino: s.st_ino as u64,
        born_ns,
        size: s.st_size as u64,
        mtime_ns: nanos(s.st_mtime as i64, s.st_mtime_nsec as i64),
        ctime_ns: nanos(s.st_ctime as i64, s.st_ctime_nsec as i64),
    }
}

fn looked(dir: impl AsFd, name: &str) -> io::Result<(Option<bool>, Stat)> {
    let s = rfs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
    let dir = match FileType::from_raw_mode(s.st_mode) {
        FileType::Directory => Some(true),
        FileType::RegularFile => Some(false),
        _ => None,
    };
    Ok((dir, of(&s)))
}

const FOLDER: OFlags = OFlags::DIRECTORY
    .union(OFlags::RDONLY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

impl Root {
    pub fn open(path: &Path) -> io::Result<Self> {
        let fd = rfs::open(path, FOLDER, Mode::empty())?;
        disk::fits(&fd)?;
        Ok(Self {
            fd,
            path: path.into(),
        })
    }

    /// What makes this folder this one: its inode and its file system.
    pub fn identity(&self) -> io::Result<(Stat, String)> {
        Ok((of(&rfs::fstat(&self.fd)?), disk::name(&self.fd)?))
    }

    fn dir(&self, rel: &str) -> io::Result<OwnedFd> {
        let mut now = self.fd.try_clone()?;
        let dev = rfs::fstat(&now)?.st_dev;
        // An opened folder has one place of reading, also in its copies.
        now = rfs::openat(&now, ".", FOLDER, Mode::empty())?;
        for name in rel.split('/').filter(|_| !rel.is_empty()) {
            if matches!(name, "" | "." | "..") {
                return Err(io::Error::other("this is not the name of an entry"));
            }
            now = rfs::openat(&now, name, FOLDER, Mode::empty())?;
            if rfs::fstat(&now)?.st_dev != dev {
                return Err(Errno::XDEV.into());
            }
        }
        Ok(now)
    }

    /// The entry at a place, or nothing. A link or a special file is an error.
    pub fn look(&self, rel: &str) -> io::Result<Option<Local>> {
        let (above, name) = split(rel);
        match self.dir(above).and_then(|d| looked(&d, name)) {
            Ok((Some(dir), stat)) => Ok(Some(Local { dir, stat })),
            Ok((None, _)) => Err(io::Error::other("it is a link or a special file")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Everything below `top`, without following anything.
    pub fn scan(&self, top: &str, ignore: &Ignore) -> io::Result<Scan> {
        let mut out = Scan::default();
        let mut todo = vec![top.to_string()];
        while let Some(rel) = todo.pop() {
            let read = self.dir(&rel).and_then(|d| {
                let names: Vec<_> = rfs::Dir::read_from(&d)?.collect::<Result<_, _>>()?;
                Ok((d, names))
            });
            let (dir, names) = match read {
                Ok(r) => r,
                Err(e) if rel == top => return Err(e),
                // It went since its folder was read.
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    out.items.remove(&rel);
                    continue;
                }
                Err(e) => {
                    let mounted = e.raw_os_error() == Some(Errno::XDEV.raw_os_error());
                    let why = match mounted {
                        true => "another file system is mounted here".into(),
                        false => format!("it cannot be read: {e}"),
                    };
                    out.blind |= !mounted;
                    out.items.remove(&rel);
                    out.covered.insert(rel.clone());
                    out.notes.push((rel, why));
                    continue;
                }
            };
            for e in names {
                let raw = e.file_name().to_bytes();
                if raw == b"." || raw == b".." {
                    continue;
                }
                let Ok(name) = std::str::from_utf8(raw) else {
                    let shown = join(&rel, &String::from_utf8_lossy(raw));
                    out.notes.push((shown, "its name is not valid text".into()));
                    continue;
                };
                let path = join(&rel, name);
                let (dir, stat) = match looked(&dir, name) {
                    Ok(l) => l,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e),
                };
                if ignore.covers(&path) {
                    out.ignored.insert(stat.identity());
                    continue;
                }
                let Some(dir) = dir else {
                    let why = "links and special files are not synchronized";
                    out.covered.insert(path.clone());
                    out.notes.push((path, why.into()));
                    continue;
                };
                if dir {
                    todo.push(path.clone());
                }
                out.items.insert(path, Local { dir, stat });
            }
        }
        Ok(out)
    }

    pub fn read(&self, rel: &str) -> io::Result<File> {
        let (above, name) = split(rel);
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        Ok(rfs::openat(self.dir(above)?, name, flags, Mode::empty())?.into())
    }

    /// Whether nobody has the file open for writing. macOS tells which other
    /// programs of this person have it open and not simply what for, so one
    /// that only reads counts too, and the file waits until it is closed.
    pub fn unwritten(&self, rel: &str) -> io::Result<bool> {
        Ok(!disk::open_elsewhere(&self.read(rel)?)?)
    }

    /// Whether every program that has the file open lets go of its name.
    pub fn replaceable(&self, _: &str) -> io::Result<bool> {
        Ok(true)
    }

    /// The digest of a file and what it was during the whole reading, or
    /// nothing when it changed meanwhile.
    pub fn digest(&self, rel: &str) -> io::Result<Option<([u8; 32], Stat)>> {
        let mut f = self.read(rel)?;
        let before = of(&rfs::fstat(&f)?);
        let mut hash = blake3::Hasher::new();
        let mut buf = vec![0; 1 << 20];
        loop {
            match f.read(&mut buf)? {
                0 => break,
                n => hash.update(&buf[..n]),
            };
        }
        let after = of(&rfs::fstat(&f)?);
        let now = self.look(rel)?.map(|l| l.stat);
        Ok((before == after && now == Some(after)).then(|| (*hash.finalize().as_bytes(), after)))
    }

    pub fn mkdir(&self, rel: &str) -> io::Result<()> {
        let (above, name) = split(rel);
        let d = self.dir(above)?;
        rfs::mkdirat(&d, name, Mode::from_raw_mode(0o777))?;
        Ok(rfs::fsync(&d)?)
    }

    /// Moves an entry. It never replaces another one.
    pub fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        self.renamed(from, to, RenameFlags::NOREPLACE)
    }

    /// Lets a file and its new version `a` change their places in one step.
    pub fn exchange(&self, a: &str, b: &str) -> io::Result<()> {
        match self.renamed(a, b, RenameFlags::EXCHANGE) {
            // File systems without the exchange: a moment without a file.
            Err(e)
                if e.raw_os_error() == Some(Errno::INVAL.raw_os_error())
                    || e.raw_os_error() == Some(Errno::NOTSUP.raw_os_error()) =>
            {
                let was = format!("{a}-old");
                self.rename(b, &was)?;
                self.rename(a, b)?;
                self.rename(&was, a)
            }
            r => r,
        }
    }

    /// Gives `to` the mode of `from`.
    pub fn like(&self, from: &str, to: &str) -> io::Result<()> {
        let mode = self.read(from)?.metadata()?.permissions();
        self.read(to)?.set_permissions(mode)
    }

    /// Why this system cannot hold a name that the vault can.
    pub fn name_problem(_: &str) -> Option<&'static str> {
        None
    }

    fn renamed(&self, from: &str, to: &str, how: RenameFlags) -> io::Result<()> {
        let ((a, x), (b, y)) = (split(from), split(to));
        let (a, b) = (self.dir(a)?, self.dir(b)?);
        rfs::renameat_with(&a, x, &b, y, how)?;
        rfs::fsync(&a)?;
        Ok(rfs::fsync(&b)?)
    }

    /// A new file in the private folder beside, for a download.
    pub fn part(&self, name: &str) -> io::Result<File> {
        self.private(BESIDE)?;
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW;
        let mode = Mode::from_raw_mode(0o666);
        Ok(rfs::openat(self.dir(BESIDE)?, name, flags | OFlags::CLOEXEC, mode)?.into())
    }

    fn private(&self, name: &str) -> io::Result<()> {
        match rfs::mkdirat(&self.fd, name, Mode::from_raw_mode(0o700)) {
            Ok(()) | Err(Errno::EXIST) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// Removes a file that this program made beside.
    pub fn drop_part(&self, name: &str) -> io::Result<()> {
        let d = self.dir(BESIDE)?;
        Ok(rfs::unlinkat(&d, name, AtFlags::empty())?)
    }

    pub fn parts(&self) -> Vec<String> {
        let Ok(d) = self.dir(BESIDE) else {
            return Vec::new();
        };
        let all = rfs::Dir::read_from(&d).into_iter().flatten().flatten();
        all.filter_map(|e| e.file_name().to_str().ok().map(str::to_string))
            .filter(|n| n != "." && n != "..")
            .collect()
    }

    pub fn marker(&self) -> Option<String> {
        let mut text = String::new();
        let f = self.read(MARKER).ok()?;
        f.take(200).read_to_string(&mut text).ok()?;
        Some(text.lines().next()?.trim().to_string())
    }

    pub fn mark(&self, id: &str) -> io::Result<()> {
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC | OFlags::NOFOLLOW;
        let mut f = File::from(rfs::openat(
            &self.fd,
            MARKER,
            flags | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )?);
        writeln!(f, "{id}")?;
        writeln!(
            f,
            "Drive keeps this folder and a folder of the vault the same. Without this file it stops."
        )?;
        f.sync_all()
    }

    /// Whether this file system tells `a` from `A`; asked with the marker.
    pub fn tells_case(&self) -> bool {
        looked(&self.fd, &MARKER.to_uppercase()).is_err()
    }

    /// Moves an entry to a folder here. Only the Finder puts something into
    /// the trash of macOS so that it can be put back.
    pub fn discard(&self, rel: &str, _: Option<&Path>) -> io::Result<()> {
        let (above, name) = split(rel);
        let from = self.dir(above)?;
        self.private(REMOVED)?;
        let day = join(REMOVED, &drive_system::clock::local().day_text());
        match self.mkdir(&day) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            r => r?,
        }
        let to = self.dir(&day)?;
        for i in 1..10_000 {
            let new = match i {
                1 => name.to_string(),
                i => {
                    let mut ends = (0..=name.len().min(230)).rev();
                    let end = ends.find(|i| name.is_char_boundary(*i));
                    format!("{} {i}", &name[..end.unwrap_or(0)])
                }
            };
            match rfs::renameat_with(&from, name, &to, &new, RenameFlags::NOREPLACE) {
                Err(Errno::EXIST) => {}
                Err(e) => return Err(e.into()),
                Ok(()) => {
                    rfs::fsync(&to)?;
                    return Ok(rfs::fsync(&from)?);
                }
            }
        }
        Err(io::Error::other("no free name for a deleted file"))
    }
}

#[cfg(target_os = "macos")]
mod disk {
    use std::ffi::CStr;
    use std::fs::File;
    use std::io;
    use std::os::fd::{AsRawFd, OwnedFd};

    use rustix::fs::{self as rfs, Mode};

    /// APFS keeps a name as it was written. The older file system of macOS
    /// writes the letters of a name in another way, and what it lists would
    /// look like a renamed file.
    pub fn fits(fd: &OwnedFd) -> io::Result<()> {
        let s = rfs::fstatfs(fd)?;
        // SAFETY: the system ends the name with a zero byte.
        let kind = unsafe { CStr::from_ptr(s.f_fstypename.as_ptr()) };
        match kind.to_bytes() {
            b"apfs" => Ok(()),
            other => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "only folders on a disk with APFS are synchronized; this one has {}",
                    String::from_utf8_lossy(other)
                ),
            )),
        }
    }

    extern "C" {
        fn proc_listpidspath(
            kind: u32,
            info: u32,
            path: *const libc::c_char,
            flags: u32,
            pids: *mut libc::c_void,
            size: libc::c_int,
        ) -> libc::c_int;
    }
    const PROC_ALL_PIDS: u32 = 1;
    /// Programs that only watch the file for changes do not count.
    const EXCLUDE_EVTONLY: u32 = 2;

    /// Whether another program of this person has the file open. A failure is
    /// an error, never a no.
    pub fn open_elsewhere(f: &File) -> io::Result<bool> {
        let mut path = [0 as libc::c_char; libc::PATH_MAX as usize];
        // SAFETY: the buffer has the length that this call asks for.
        if unsafe { libc::fcntl(f.as_raw_fd(), libc::F_GETPATH, path.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut pids = [0 as libc::pid_t; 256];
        // SAFETY: the path ends with a zero byte, and the size is that of the
        // buffer.
        let bytes = unsafe {
            proc_listpidspath(
                PROC_ALL_PIDS,
                0,
                path.as_ptr(),
                EXCLUDE_EVTONLY,
                pids.as_mut_ptr().cast(),
                size_of_val(&pids) as libc::c_int,
            )
        };
        let bytes = usize::try_from(bytes).map_err(|_| io::Error::last_os_error())?;
        let me = std::process::id() as libc::pid_t;
        let found = pids.iter().take(bytes / size_of::<libc::pid_t>());
        Ok(found.into_iter().any(|p| *p != 0 && *p != me))
    }

    /// The identifier of the volume, which stays the same after a restart.
    pub fn name(fd: &OwnedFd) -> io::Result<String> {
        let s = rfs::fstatfs(fd)?;
        // SAFETY: the system ends the path with a zero byte.
        let at = unsafe { CStr::from_ptr(s.f_mntonname.as_ptr()) };
        let top = rfs::open(at, super::FOLDER, Mode::empty())?;
        if rfs::fstat(&top)?.st_dev != rfs::fstat(fd)?.st_dev {
            return Err(io::Error::other("the disk of the folder changes just now"));
        }
        // SAFETY: a structure of numbers, for which zeros are valid.
        let mut want: libc::attrlist = unsafe { std::mem::zeroed() };
        want.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
        want.volattr = libc::ATTR_VOL_INFO | libc::ATTR_VOL_UUID;
        // The length of the answer, then the identifier.
        let mut answer = [0u8; 20];
        // SAFETY: both structures live here, and the length is that of the
        // buffer.
        let r = unsafe {
            libc::fgetattrlist(
                top.as_raw_fd(),
                (&raw mut want).cast(),
                answer.as_mut_ptr().cast(),
                answer.len(),
                0,
            )
        };
        if r != 0 {
            return Err(io::Error::last_os_error());
        }
        let (length, id) = answer.split_at(4);
        if length != 20u32.to_ne_bytes() || id.iter().all(|b| *b == 0) {
            return Err(io::Error::other("the disk has no identifier"));
        }
        Ok(id.iter().map(|b| format!("{b:02x}")).collect())
    }
}

/// For the tests on Linux.
#[cfg(not(target_os = "macos"))]
mod disk {
    use std::fs::File;
    use std::io;
    use std::os::fd::OwnedFd;
    use std::os::unix::fs::MetadataExt;

    pub fn fits(_: &OwnedFd) -> io::Result<()> {
        Ok(())
    }

    pub fn name(fd: &OwnedFd) -> io::Result<String> {
        Ok(format!("{:?}", rustix::fs::fstatfs(fd)?.f_fsid))
    }

    pub fn open_elsewhere(f: &File) -> io::Result<bool> {
        let of = |m: std::fs::Metadata| (m.dev(), m.ino());
        let (this, me) = (of(f.metadata()?), std::process::id().to_string());
        let others = std::fs::read_dir("/proc")?.flatten().filter(|p| {
            let name = p.file_name();
            let name = name.to_string_lossy();
            name.bytes().all(|b| b.is_ascii_digit()) && *name != me
        });
        let mut open = others.flat_map(|p| std::fs::read_dir(p.path().join("fd")));
        Ok(open.any(|all| {
            let mut files = all.flatten().map(|e| std::fs::metadata(e.path()));
            files.any(|m| m.is_ok_and(|m| of(m) == this))
        }))
    }
}
