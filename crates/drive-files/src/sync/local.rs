//! The local side of a synchronization. Every path is resolved from the
//! opened folder, below it, over no symbolic link and into no other file
//! system, so that no name and no link of anybody leads outside.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};

use rustix::fs::{self as rfs, AtFlags, FileType, Mode, OFlags, RenameFlags, ResolveFlags};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};

use super::ignore::Ignore;

/// The marker in the folder, which says which synchronization it belongs to.
pub const MARKER: &str = ".drive-sync";
/// Where downloads are written until they are whole.
pub const BESIDE: &str = ".drive-sync-tmp";
/// Where deleted files go when the trash is on another file system.
pub const REMOVED: &str = ".drive-removed";

/// What the file system says of one entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stat {
    pub ino: u64,
    /// When the inode was made, or 0 where the file system does not say.
    pub born_ns: i64,
    pub size: u64,
    pub mtime_ns: i64,
    pub ctime_ns: i64,
}

impl Stat {
    /// The same contents as far as a rename leaves them alone.
    pub fn same_contents(&self, o: &Self) -> bool {
        (self.ino, self.size, self.mtime_ns) == (o.ino, o.size, o.mtime_ns)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Local {
    pub dir: bool,
    pub stat: Stat,
}

#[derive(Default)]
pub struct Scan {
    pub items: BTreeMap<String, Local>,
    /// Places where something is that this program does not look into, with
    /// everything below them.
    pub covered: BTreeSet<String>,
    /// Something could not be read, so nothing counts as missing.
    pub blind: bool,
    /// The inodes of ignored entries.
    pub ignored: HashSet<u64>,
    pub notes: Vec<(String, String)>,
}

pub struct Root {
    fd: OwnedFd,
    pub path: PathBuf,
}

fn nanos(t: rfs::StatxTimestamp) -> i64 {
    t.tv_sec
        .saturating_mul(1_000_000_000)
        .saturating_add(i64::from(t.tv_nsec))
}

/// The folder above, "" for the root, and the name.
pub fn split(rel: &str) -> (&str, &str) {
    rel.rsplit_once('/').unwrap_or(("", rel))
}

pub fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.into()
    } else {
        format!("{dir}/{name}")
    }
}

fn looked(dir: impl AsFd, name: &str, flags: AtFlags) -> io::Result<(Option<bool>, Stat)> {
    let want = rfs::StatxFlags::BASIC_STATS | rfs::StatxFlags::BTIME;
    let s = rfs::statx(dir, name, flags | AtFlags::SYMLINK_NOFOLLOW, want)?;
    let born = s.stx_mask & rfs::StatxFlags::BTIME.bits() != 0;
    let stat = Stat {
        ino: s.stx_ino,
        born_ns: if born { nanos(s.stx_btime) } else { 0 },
        size: s.stx_size,
        mtime_ns: nanos(s.stx_mtime),
        ctime_ns: nanos(s.stx_ctime),
    };
    let dir = match FileType::from_raw_mode(s.stx_mode.into()) {
        FileType::Directory => Some(true),
        FileType::RegularFile => Some(false),
        _ => None,
    };
    Ok((dir, stat))
}

impl Root {
    pub fn open(path: &Path) -> io::Result<Self> {
        let flags = OFlags::DIRECTORY | OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        Ok(Self {
            fd: rfs::open(path, flags, Mode::empty())?,
            path: path.into(),
        })
    }

    /// What makes this folder this one: its inode and its file system.
    pub fn identity(&self) -> io::Result<(Stat, String)> {
        let (_, stat) = looked(&self.fd, "", AtFlags::EMPTY_PATH)?;
        let dev = rfs::fstat(&self.fd)?.st_dev;
        // The number of a device can change at a start; its own name does not.
        let of_device = std::fs::read_dir("/dev/disk/by-uuid")
            .into_iter()
            .flatten()
            .flatten()
            .find(|e| rfs::stat(e.path()).is_ok_and(|s| s.st_rdev == dev))
            .map(|e| e.file_name().to_string_lossy().into_owned());
        let fs = match of_device {
            Some(uuid) => uuid,
            None => {
                let s = rfs::fstatfs(&self.fd)?;
                format!("{:x} {:?}", s.f_type, s.f_fsid)
            }
        };
        Ok((stat, fs))
    }

    fn at(&self, rel: &str, flags: OFlags, mode: Mode) -> io::Result<OwnedFd> {
        let rel = if rel.is_empty() { "." } else { rel };
        let how = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV;
        loop {
            // A rename somewhere above can disturb the walk.
            match rfs::openat2(&self.fd, rel, flags | OFlags::CLOEXEC, mode, how) {
                Err(Errno::AGAIN) => continue,
                r => return Ok(r?),
            }
        }
    }

    fn dir(&self, rel: &str) -> io::Result<OwnedFd> {
        self.at(rel, OFlags::DIRECTORY | OFlags::RDONLY, Mode::empty())
    }

    /// The entry at a place, or nothing. A link or a special file is an error.
    pub fn look(&self, rel: &str) -> io::Result<Option<Local>> {
        let (above, name) = split(rel);
        let found = self
            .dir(above)
            .and_then(|d| looked(&d, name, AtFlags::empty()));
        match found {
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
                let (dir, stat) = match looked(&dir, name, AtFlags::empty()) {
                    Ok(l) => l,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e),
                };
                if ignore.covers(&path) {
                    out.ignored.insert(stat.ino);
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
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        self.at(rel, flags, Mode::empty()).map(File::from)
    }

    /// Whether nobody has the file open for writing. The kernel refuses a
    /// lease then. Where it knows none, the time of rest has to do.
    pub fn unwritten(&self, rel: &str) -> io::Result<bool> {
        let f = self.read(rel)?;
        use std::os::fd::AsRawFd;
        let fd = f.as_raw_fd();
        // The signal of a broken lease ends a process by default. This asks
        // for one that does nothing.
        const F_SETSIG: libc::c_int = 10;
        // SAFETY: plain calls on a descriptor that lives here, and the lease
        // ends with it.
        unsafe {
            libc::fcntl(fd, F_SETSIG, libc::SIGURG);
            if libc::fcntl(fd, libc::F_SETLEASE, libc::F_RDLCK) == 0 {
                libc::fcntl(fd, libc::F_SETLEASE, libc::F_UNLCK);
                return Ok(true);
            }
        }
        Ok(io::Error::last_os_error().kind() != io::ErrorKind::WouldBlock)
    }

    /// The digest of a file and what it was during the whole reading, or
    /// nothing when it changed meanwhile.
    pub fn digest(&self, rel: &str) -> io::Result<Option<([u8; 32], Stat)>> {
        let mut f = self.read(rel)?;
        let (_, before) = looked(&f, "", AtFlags::EMPTY_PATH)?;
        let mut hash = blake3::Hasher::new();
        let mut buf = vec![0; 1 << 20];
        loop {
            match f.read(&mut buf)? {
                0 => break,
                n => hash.update(&buf[..n]),
            };
        }
        let (_, after) = looked(&f, "", AtFlags::EMPTY_PATH)?;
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

    /// Lets two entries change their places in one step.
    pub fn exchange(&self, a: &str, b: &str) -> io::Result<()> {
        self.renamed(a, b, RenameFlags::EXCHANGE)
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
        self.at(&join(BESIDE, name), flags, mode).map(File::from)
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
        let mut f = File::from(self.at(MARKER, flags, Mode::from_raw_mode(0o600))?);
        writeln!(f, "{id}")?;
        writeln!(
            f,
            "Drive keeps this folder and a folder of the vault the same. Without this file it stops."
        )?;
        f.sync_all()
    }

    /// Whether this file system tells `a` from `A`; asked with the marker.
    pub fn tells_case(&self) -> bool {
        looked(&self.fd, &MARKER.to_uppercase(), AtFlags::empty()).is_err()
    }

    /// Moves an entry to the trash of the desktop, or to a folder here when
    /// that is on another file system. It says where.
    pub fn discard(&self, rel: &str, trash: Option<&Path>) -> io::Result<()> {
        let (above, name) = split(rel);
        let from = self.dir(above)?;
        if let Some(trash) = trash {
            match to_trash(&from, name, &self.path.join(rel), trash) {
                Err(e) if e.raw_os_error() == Some(Errno::XDEV.raw_os_error()) => {}
                r => return r,
            }
        }
        self.private(REMOVED)?;
        let day = join(REMOVED, &stamp("%Y-%m-%d"));
        self.private(&day)?;
        let to = self.dir(&day)?;
        free(name, |n| {
            rfs::renameat_with(&from, name, &to, n, RenameFlags::NOREPLACE)
        })?;
        rfs::fsync(&to)?;
        Ok(rfs::fsync(&from)?)
    }
}

/// Tries names until one is free: `a.txt`, `a.txt 2` and so on.
fn free(name: &str, mut put: impl FnMut(&str) -> rustix::io::Result<()>) -> io::Result<String> {
    for i in 1..10_000 {
        let n = match i {
            1 => name.to_string(),
            i => {
                let end = (0..=name.len().min(230))
                    .rev()
                    .find(|i| name.is_char_boundary(*i));
                format!("{} {i}", &name[..end.unwrap_or(0)])
            }
        };
        match put(&n) {
            Ok(()) => return Ok(n),
            Err(Errno::EXIST) => {}
            // The information file of the trash needs a longer name.
            Err(Errno::NAMETOOLONG) if i == 1 => {}
            Err(e) => return Err(e.into()),
        }
    }
    Err(io::Error::other("no free name in the trash"))
}

/// The trash of the desktop, as freedesktop.org describes it.
fn to_trash(from: &OwnedFd, name: &str, was: &Path, trash: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::DirBuilderExt;
    let mut make = std::fs::DirBuilder::new();
    make.recursive(true).mode(0o700);
    make.create(trash.join("files"))?;
    make.create(trash.join("info"))?;
    let open = |n: &str| {
        rfs::open(
            trash.join(n),
            OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
    };
    let (files, info) = (open("files")?, open("info")?);
    let mut path = String::new();
    for b in was.as_os_str().as_bytes() {
        match b {
            b'/' | b'-' | b'_' | b'.' | b'~' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' => {
                path.push(*b as char)
            }
            b => path += &format!("%{b:02X}"),
        }
    }
    let when = stamp("%Y-%m-%dT%H:%M:%S");
    let text = format!("[Trash Info]\nPath={path}\nDeletionDate={when}\n");
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
    free(name, |n| {
        let note = format!("{n}.trashinfo");
        let f = rfs::openat(&info, note.as_str(), flags, Mode::from_raw_mode(0o600))?;
        let written = File::from(f).write_all(text.as_bytes());
        let done = match written {
            Ok(()) => rfs::renameat_with(from, name, &files, n, RenameFlags::NOREPLACE),
            Err(_) => Err(Errno::IO),
        };
        if done.is_err() {
            let _ = rfs::unlinkat(&info, note.as_str(), AtFlags::empty());
        }
        done
    })?;
    rfs::fsync(&files)?;
    Ok(rfs::fsync(from)?)
}

/// The local time in this form.
fn stamp(form: &str) -> String {
    let form = std::ffi::CString::new(form).expect("a form without zeros");
    let mut out = [0u8; 40];
    // SAFETY: the buffers live here and their length is given.
    let n = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        libc::strftime(out.as_mut_ptr().cast(), out.len(), form.as_ptr(), &tm)
    };
    String::from_utf8_lossy(&out[..n]).into_owned()
}
