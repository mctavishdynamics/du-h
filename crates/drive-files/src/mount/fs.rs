//! The calls of the kernel, each handed to the [`Desk`].

use std::ffi::OsStr;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use fuser::*;

use super::{now_ns, Desk, Facts};

/// How long the kernel keeps names and sizes; another device may change
/// them.
const TTL: Duration = Duration::from_secs(1);
const THREADS: usize = 8;
const BLOCK: u32 = 4096;

struct Calls {
    desk: Arc<Desk>,
    uid: u32,
    gid: u32,
}

/// Serves a connection until the kernel ends it.
pub(super) fn serve(desk: Arc<Desk>, fd: OwnedFd) -> io::Result<()> {
    let calls = Calls {
        desk,
        uid: rustix::process::getuid().as_raw(),
        gid: rustix::process::getgid().as_raw(),
    };
    let mut config = Config::default();
    config.n_threads = Some(THREADS);
    config.clone_fd = true;
    let session = Session::from_fd(calls, fd, SessionACL::Owner, config)?;
    std::thread::Builder::new()
        .name("mount".into())
        .spawn(move || {
            // It ends with the mount; there is nobody to tell.
            let _ = session.run();
        })
        .map(|_| ())
}

fn time(ns: i64) -> SystemTime {
    match u64::try_from(ns) {
        Ok(n) => UNIX_EPOCH + Duration::from_nanos(n),
        Err(_) => UNIX_EPOCH - Duration::from_nanos(ns.unsigned_abs()),
    }
}

fn nanos(t: TimeOrNow) -> i64 {
    match t {
        TimeOrNow::Now => now_ns(),
        TimeOrNow::SpecificTime(t) => match t.duration_since(UNIX_EPOCH) {
            Ok(d) => i64::try_from(d.as_nanos()).unwrap_or(i64::MAX),
            Err(e) => -i64::try_from(e.duration().as_nanos()).unwrap_or(i64::MAX),
        },
    }
}

impl Calls {
    fn attr(&self, f: Facts) -> FileAttr {
        let t = time(f.mtime_ns);
        FileAttr {
            ino: INodeNo(f.ino),
            size: f.size,
            blocks: f.size.div_ceil(512),
            atime: t,
            mtime: t,
            ctime: t,
            crtime: t,
            kind: match f.folder {
                true => FileType::Directory,
                false => FileType::RegularFile,
            },
            perm: if f.folder { 0o700 } else { 0o600 },
            nlink: if f.folder { 2 } else { 1 },
            uid: self.uid,
            gid: self.gid,
            rdev: 0,
            blksize: 128 << 10,
            flags: 0,
        }
    }
}

macro_rules! answer {
    ($reply:ident, $what:expr, $ok:expr) => {
        match $what {
            Ok(v) => $ok(v),
            Err(e) => $reply.error(e),
        }
    };
}

impl Filesystem for Calls {
    fn lookup(&self, _: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        answer!(reply, self.desk.lookup(parent.0, name.as_bytes()), |f| {
            reply.entry(&TTL, &self.attr(f), Generation(0))
        })
    }

    fn getattr(&self, _: &Request, ino: INodeNo, _: Option<FileHandle>, reply: ReplyAttr) {
        answer!(reply, self.desk.facts(ino.0), |f| {
            reply.attr(&TTL, &self.attr(f))
        })
    }

    fn setattr(
        &self,
        _: &Request,
        ino: INodeNo,
        changes: SetAttr,
        fh: Option<FileHandle>,
        _: bool,
        reply: ReplyAttr,
    ) {
        let done = (|| {
            if let Some(size) = changes.size {
                self.desk.truncate(ino.0, fh.map(|f| f.0), size)?;
            }
            if let Some(t) = changes.mtime {
                self.desk.set_time(ino.0, nanos(t))?;
            }
            self.desk.facts(ino.0)
        })();
        answer!(reply, done, |f| reply.attr(&TTL, &self.attr(f)))
    }

    fn mknod(
        &self,
        _: &Request,
        parent: INodeNo,
        name: &OsStr,
        kind: FileType,
        _: Mode,
        _: Mode,
        _: u32,
        _: Owner,
        _: &[SecurityContext<'_>],
        reply: ReplyEntry,
    ) {
        if kind != FileType::RegularFile {
            return reply.error(Errno::EPERM);
        }
        let made = self.desk.create(parent.0, name.as_bytes());
        answer!(reply, made, |(f, fh): (Facts, u64)| {
            self.desk.release(fh);
            reply.entry(&TTL, &self.attr(f), Generation(0))
        })
    }

    fn mkdir(
        &self,
        _: &Request,
        parent: INodeNo,
        name: &OsStr,
        _: Mode,
        _: Mode,
        _: Owner,
        _: &[SecurityContext<'_>],
        reply: ReplyEntry,
    ) {
        answer!(reply, self.desk.mkdir(parent.0, name.as_bytes()), |f| {
            reply.entry(&TTL, &self.attr(f), Generation(0))
        })
    }

    fn unlink(&self, _: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        let done = self.desk.remove(parent.0, name.as_bytes(), false);
        answer!(reply, done, |()| reply.ok())
    }

    fn rmdir(&self, _: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        let done = self.desk.remove(parent.0, name.as_bytes(), true);
        answer!(reply, done, |()| reply.ok())
    }

    fn rename(
        &self,
        _: &Request,
        parent: INodeNo,
        name: &OsStr,
        newparent: INodeNo,
        newname: &OsStr,
        flags: RenameFlags,
        _: Option<Owner>,
        reply: ReplyEmpty,
    ) {
        if !(flags - RenameFlags::RENAME_NOREPLACE).is_empty() {
            return reply.error(Errno::EINVAL);
        }
        let done = self.desk.rename(
            (parent.0, name.as_bytes()),
            (newparent.0, newname.as_bytes()),
            flags.contains(RenameFlags::RENAME_NOREPLACE),
        );
        answer!(reply, done, |()| reply.ok())
    }

    fn open(&self, _: &Request, ino: INodeNo, flags: OpenFlags, _: bool, reply: ReplyOpen) {
        let writes = flags.acc_mode() != OpenAccMode::O_RDONLY;
        answer!(reply, self.desk.open_file(ino.0, writes), |fh| {
            reply.opened(FileHandle(fh), FopenFlags::empty())
        })
    }

    fn create(
        &self,
        _: &Request,
        parent: INodeNo,
        name: &OsStr,
        _: Mode,
        _: Mode,
        _: OpenFlags,
        _: bool,
        _: Owner,
        _: &[SecurityContext<'_>],
        reply: ReplyCreate,
    ) {
        let made = self.desk.create(parent.0, name.as_bytes());
        answer!(reply, made, |(f, fh)| {
            let attr = self.attr(f);
            reply.created(
                &TTL,
                &attr,
                Generation(0),
                FileHandle(fh),
                FopenFlags::empty(),
            )
        })
    }

    fn read(
        &self,
        _: &Request,
        _: INodeNo,
        fh: FileHandle,
        offset: u64,
        size: u32,
        _: OpenFlags,
        _: Option<LockOwner>,
        reply: ReplyData,
    ) {
        let got = self.desk.read(fh.0, offset, size.into());
        answer!(reply, got, |b: Vec<u8>| reply.data(&b))
    }

    fn write(
        &self,
        _: &Request,
        _: INodeNo,
        fh: FileHandle,
        offset: u64,
        data: &[u8],
        _: WriteFlags,
        _: OpenFlags,
        _: Option<LockOwner>,
        reply: ReplyWrite,
    ) {
        answer!(reply, self.desk.write(fh.0, offset, data), |()| {
            reply.written(data.len() as u32)
        })
    }

    fn flush(&self, _: &Request, _: INodeNo, fh: FileHandle, _: LockOwner, reply: ReplyEmpty) {
        answer!(reply, self.desk.sync(fh.0), |()| reply.ok())
    }

    fn fsync(&self, _: &Request, _: INodeNo, fh: FileHandle, _: bool, reply: ReplyEmpty) {
        answer!(reply, self.desk.sync(fh.0), |()| reply.ok())
    }

    fn release(
        &self,
        _: &Request,
        _: INodeNo,
        fh: FileHandle,
        _: OpenFlags,
        _: Option<LockOwner>,
        _: bool,
        reply: ReplyEmpty,
    ) {
        self.desk.release(fh.0);
        reply.ok();
    }

    fn opendir(&self, _: &Request, ino: INodeNo, _: OpenFlags, reply: ReplyOpen) {
        answer!(reply, self.desk.list(ino.0), |fh| {
            reply.opened(FileHandle(fh), FopenFlags::empty())
        })
    }

    fn readdir(
        &self,
        _: &Request,
        _: INodeNo,
        fh: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        let list = match self.desk.listed(fh.0) {
            Ok(l) => l,
            Err(e) => return reply.error(e),
        };
        for (i, e) in list.iter().enumerate().skip(offset as usize) {
            let kind = match e.folder {
                true => FileType::Directory,
                false => FileType::RegularFile,
            };
            let name = OsStr::from_bytes(&e.name);
            if reply.add(INodeNo(e.ino), i as u64 + 1, kind, name) {
                break;
            }
        }
        reply.ok();
    }

    fn releasedir(&self, _: &Request, _: INodeNo, fh: FileHandle, _: OpenFlags, reply: ReplyEmpty) {
        self.desk.end_list(fh.0);
        reply.ok();
    }

    /// A folder changes only by revisions, which are saved when the call
    /// that made them returned.
    fn fsyncdir(&self, _: &Request, _: INodeNo, _: FileHandle, _: bool, reply: ReplyEmpty) {
        reply.ok();
    }

    fn statfs(&self, _: &Request, _: INodeNo, reply: ReplyStatfs) {
        let (free, all) = self.desk.space();
        let blocks = |n: u64| n / u64::from(BLOCK);
        reply.statfs(
            blocks(all),
            blocks(free),
            blocks(free),
            0,
            0,
            BLOCK,
            255,
            BLOCK,
        );
    }
}
