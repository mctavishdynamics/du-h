//! Attaches and detaches a FUSE mount with the helper `fusermount3` of the
//! system, which alone has the right to. The helper sends the connection
//! over a socket and stays: when this process dies, it sees the socket close
//! and detaches the dead folder.
//!
//! A daemon that may take no new privilege cannot start that helper with its
//! rights. It then asks the service manager of the user to run `drive
//! mount-helper`, which connects to a socket here and becomes the helper.

use std::ffi::OsString;
use std::io::IoSliceMut;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rustix::net::{recvmsg, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SocketAddrAny};

/// What the table of mounts calls this file system.
pub const KIND: &str = "fuse.drive";
const HELPER: &str = "fusermount3";
/// Only for the user: neither `allow_other` nor `allow_root`.
const OPTIONS: &str = "fsname=drive,subtype=drive,nosuid,nodev,auto_unmount,default_permissions";
/// The kernel then refuses every write before it reaches this program.
const READ_ONLY: &str = ",ro";
const PATIENCE: Duration = Duration::from_secs(20);

/// A folder that is attached. Dropping it lets the helper detach a mount
/// whose connection ended.
pub struct Attached {
    pub dir: PathBuf,
    _helper: UnixStream,
}

fn missing() -> String {
    format!("the program {HELPER} is missing; install the package fuse3 of your system")
}

/// Whether the kernel gives programs that this process starts more rights.
fn may_not_rise() -> bool {
    std::fs::read_to_string("/proc/self/status").is_ok_and(|t| {
        t.lines()
            .any(|l| l.split_whitespace().eq(["NoNewPrivs:", "1"]))
    })
}

fn by_manager() -> Command {
    let mut c = Command::new("systemd-run");
    c.args([
        "--user",
        "--quiet",
        "--collect",
        "--property=KillMode=process",
        "--",
    ]);
    c
}

/// Attaches `dir` and gives the connection to the kernel. `program` is this
/// program, for the way through the service manager, with a folder for the
/// socket that only the user can read.
pub fn attach(
    dir: &Path,
    program: &Path,
    runtime: &Path,
    read_only: bool,
) -> Result<(OwnedFd, Attached), String> {
    let (socket, said) = if may_not_rise() {
        through_manager(dir, program, runtime, read_only)?
    } else {
        let (ours, theirs) = UnixStream::pair().map_err(|e| e.to_string())?;
        let child = helper(&theirs, dir, read_only)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = child.map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => missing(),
            _ => format!("{HELPER}: {e}"),
        })?;
        drop(theirs);
        let err = child.stderr.take();
        // The helper lives as long as the mount.
        std::thread::spawn(move || child.wait());
        (ours, err)
    };
    socket.set_read_timeout(Some(PATIENCE)).ok();
    match connection(&socket) {
        Ok(fd) => {
            let dir = dir.to_path_buf();
            let _helper = socket;
            Ok((fd, Attached { dir, _helper }))
        }
        Err(e) => {
            drop(socket);
            let mut why = String::new();
            if let Some(mut said) = said {
                let _ = std::io::Read::read_to_string(&mut said, &mut why);
            }
            let why = why.trim();
            Err(match why.is_empty() {
                true => format!("the folder could not be mounted: {e}"),
                false => format!("the folder could not be mounted: {why}"),
            })
        }
    }
}

type Said = Option<std::process::ChildStderr>;

fn through_manager(
    dir: &Path,
    program: &Path,
    run: &Path,
    read_only: bool,
) -> Result<(UnixStream, Said), String> {
    let path = run.join(format!(
        "mount-{}.sock",
        &drive_archive::Id::random().hex()[..8]
    ));
    let listener = UnixListener::bind(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let done = (|| {
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let out = by_manager()
            .arg(program)
            .arg("mount-helper")
            .arg(&path)
            .arg(dir)
            .args(read_only.then_some("--read-only"))
            .output()
            .map_err(|e| format!("systemd-run: {e}"))?;
        if !out.status.success() {
            let why = String::from_utf8_lossy(&out.stderr);
            return Err(format!(
                "the service manager did not start the mount: {}",
                why.trim()
            ));
        }
        let until = Instant::now() + PATIENCE;
        loop {
            match listener.accept() {
                Ok((s, _)) => {
                    s.set_nonblocking(false).map_err(|e| e.to_string())?;
                    let peer = rustix::net::sockopt::socket_peercred(&s);
                    let me = rustix::process::getuid();
                    if peer.is_ok_and(|p| p.uid == me) {
                        return Ok((s, None));
                    }
                }
                Err(_) if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(_) => return Err("the helper of the mount did not answer".into()),
            }
        }
    })();
    let _ = std::fs::remove_file(&path);
    done
}

fn helper(socket: &UnixStream, dir: &Path, read_only: bool) -> Command {
    let fd = socket.as_raw_fd();
    let mut c = Command::new(HELPER);
    let more = if read_only { READ_ONLY } else { "" };
    c.args(["-o", &format!("{OPTIONS}{more}"), "--"])
        .arg(dir)
        .env("_FUSE_COMMFD", fd.to_string());
    // SAFETY: fcntl is allowed between fork and exec, and the descriptor
    // stays open until then.
    unsafe {
        c.pre_exec(move || match libc::fcntl(fd, libc::F_SETFD, 0) {
            -1 => Err(std::io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
    c
}

/// The whole of `drive mount-helper`: it becomes the helper, connected to
/// the daemon that waits at `socket`.
pub fn become_helper(socket: &Path, dir: &Path, read_only: bool) -> String {
    match UnixStream::connect(socket) {
        Ok(s) => format!("{HELPER}: {}", helper(&s, dir, read_only).exec()),
        Err(e) => format!("{}: {e}", socket.display()),
    }
}

/// Waits for the descriptor of the connection that the helper sends.
fn connection(socket: &UnixStream) -> Result<OwnedFd, String> {
    let mut byte = [0u8; 1];
    let mut space = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let mut data = [IoSliceMut::new(&mut byte)];
    let got = recvmsg(socket, &mut data, &mut control, RecvFlags::CMSG_CLOEXEC)
        .map_err(|e| e.to_string())?;
    let _: Option<SocketAddrAny> = got.address;
    for m in control.drain() {
        if let RecvAncillaryMessage::ScmRights(mut fds) = m {
            if let Some(fd) = fds.next() {
                return Ok(fd);
            }
        }
    }
    Err("the helper ended without a connection".into())
}

/// Detaches a folder at once, also while programs have files open there,
/// and ends the connection, so that they get errors from then on.
pub fn detach(dir: &Path) -> Result<(), String> {
    // The kernel gives the number of this connection to the next mount once
    // it ended, whoever makes that one. The opened file stays with this one.
    let connection = std::fs::metadata(dir).ok().filter(|_| is_ours(dir));
    let connection = connection.and_then(|m| {
        let number = rustix::fs::minor(m.dev());
        let path = format!("/sys/fs/fuse/connections/{number}/abort");
        std::fs::OpenOptions::new().write(true).open(path).ok()
    });
    let run = |mut c: Command| {
        let out = c.args(["-u", "-z", "--"]).arg(dir).output();
        match out {
            Ok(o) if o.status.success() => Ok(()),
            Ok(o) => Err(String::from_utf8_lossy(&o.stderr).trim().to_string()),
            Err(e) => Err(format!("{HELPER}: {e}")),
        }
    };
    let mut done = if may_not_rise() {
        let mut c = by_manager();
        // Its outcome is asked for below.
        c.args([HELPER]);
        run(c)
    } else {
        run(Command::new(HELPER))
    };
    if let Some(mut end) = connection {
        let _ = std::io::Write::write_all(&mut end, b"1");
    }
    // The helper that the service manager starts works beside this.
    let until = Instant::now() + Duration::from_secs(3);
    while is_ours(dir) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    if !is_ours(dir) {
        done = Ok(());
    } else if done.is_ok() {
        done = Err("the folder is still mounted".into());
    }
    done
}

/// Whether a mount of this program is at exactly this folder, alive or dead.
pub fn is_ours(dir: &Path) -> bool {
    mounts().iter().any(|(at, kind)| kind == KIND && at == dir)
}

/// The mounts of this program around or below a folder.
pub fn touches_ours(dir: &Path) -> bool {
    mounts()
        .iter()
        .any(|(at, kind)| kind == KIND && (dir.starts_with(at) || at.starts_with(dir)))
}

fn mounts() -> Vec<(PathBuf, String)> {
    let table = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    table.lines().filter_map(mounted).collect()
}

/// The folder and the kind of one line of the table of mounts.
fn mounted(line: &str) -> Option<(PathBuf, String)> {
    let (left, right) = line.split_once(" - ")?;
    let dir = left.split(' ').nth(4)?.as_bytes();
    let mut path = Vec::new();
    let mut i = 0;
    while i < dir.len() {
        let code = dir.get(i + 1..i + 4).filter(|_| dir[i] == b'\\');
        let byte = code
            .and_then(|c| std::str::from_utf8(c).ok())
            .and_then(|c| u8::from_str_radix(c, 8).ok());
        path.push(byte.unwrap_or(dir[i]));
        i += if byte.is_some() { 4 } else { 1 };
    }
    let kind = right.split(' ').next()?;
    Some((OsString::from_vec(path).into(), kind.into()))
}

/// Detaches what a crash left at a folder: a mount of this program whose
/// connection is gone. A live one is left alone.
pub fn clean_dead(dir: &Path) -> Result<(), String> {
    // The kernel may still know what a stat of the folder says.
    let dead = rustix::fs::statfs(dir).is_err_and(|e| e == rustix::io::Errno::NOTCONN);
    if dead && is_ours(dir) {
        return detach(dir);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_of_mounts() {
        let line =
            r"61 28 0:124 / /home/me/my\040vault\134x rw,nosuid shared:1 - fuse.drive drive rw";
        assert_eq!(
            mounted(line),
            Some((r"/home/me/my vault\x".into(), KIND.into()))
        );
        assert!(!is_ours(Path::new("/")));
    }
}
