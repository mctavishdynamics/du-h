//! The local connection between the programs of one user: a Unix socket, or
//! a named pipe of Windows. Both have a name that is a path in a folder of
//! this user, and both ends can ask who is at the other one.

#[cfg(windows)]
pub use crate::windows::pipe::{Listener, Stream};
#[cfg(unix)]
pub use unix::{Listener, Stream};

/// The program at the other end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Peer {
    pub pid: u32,
    /// It runs for the user of this program.
    pub mine: bool,
}

#[cfg(unix)]
mod unix {
    use std::io::{self, Read, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;
    use std::time::Duration;

    use super::Peer;

    pub struct Listener(UnixListener);

    impl Listener {
        /// Takes the name, which only this user can connect to. A socket that
        /// a crash left is in the way: see [`Listener::clear`].
        pub fn bind(path: &Path) -> io::Result<Self> {
            use std::os::unix::fs::PermissionsExt;
            let l = UnixListener::bind(path)?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
            Ok(Self(l))
        }

        /// Whether something has the name, also a socket that nobody serves.
        pub fn exists(path: &Path) -> bool {
            path.exists()
        }

        /// Removes a socket that nobody serves any more.
        pub fn clear(path: &Path) -> io::Result<()> {
            std::fs::remove_file(path)
        }

        /// Waits for the next program.
        pub fn accept(&self) -> io::Result<Stream> {
            self.0.accept().map(|(s, _)| Stream(s))
        }
    }

    #[derive(Debug)]
    pub struct Stream(UnixStream);

    impl Stream {
        pub fn connect(path: &Path) -> io::Result<Self> {
            UnixStream::connect(path).map(Self)
        }

        pub fn try_clone(&self) -> io::Result<Self> {
            self.0.try_clone().map(Self)
        }

        pub fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
            self.0.set_read_timeout(t)
        }

        /// Nothing more is written; the other end can still answer.
        pub fn end_writing(&self) -> io::Result<()> {
            self.0.shutdown(std::net::Shutdown::Write)
        }

        pub fn set_write_timeout(&self, t: Option<Duration>) -> io::Result<()> {
            self.0.set_write_timeout(t)
        }

        #[cfg(target_os = "linux")]
        pub fn peer(&self) -> Option<Peer> {
            let mut cred = libc::ucred {
                pid: 0,
                uid: 0,
                gid: 0,
            };
            let mut len = size_of::<libc::ucred>() as libc::socklen_t;
            // SAFETY: getsockopt writes at most `len` bytes into `cred`, and
            // getuid has no preconditions.
            let (r, me) = unsafe {
                let at = (&mut cred as *mut libc::ucred).cast();
                let fd = self.0.as_raw_fd();
                let r = libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_PEERCRED, at, &mut len);
                (r, libc::getuid())
            };
            (r == 0).then_some(Peer {
                pid: cred.pid as u32,
                mine: cred.uid == me,
            })
        }

        #[cfg(not(target_os = "linux"))]
        pub fn peer(&self) -> Option<Peer> {
            let fd = self.0.as_raw_fd();
            let (mut uid, mut gid) = (0, 0);
            // SAFETY: both are written by the call, and getuid has no
            // preconditions.
            let (r, me) = unsafe { (libc::getpeereid(fd, &mut uid, &mut gid), libc::getuid()) };
            if r != 0 {
                return None;
            }
            #[allow(unused_mut)]
            let mut pid: libc::pid_t = 0;
            #[cfg(target_os = "macos")]
            {
                let mut len = size_of::<libc::pid_t>() as libc::socklen_t;
                // SAFETY: getsockopt writes at most `len` bytes into `pid`.
                let r = unsafe {
                    let at = (&mut pid as *mut libc::pid_t).cast();
                    libc::getsockopt(fd, libc::SOL_LOCAL, libc::LOCAL_PEERPID, at, &mut len)
                };
                if r != 0 {
                    pid = 0;
                }
            }
            Some(Peer {
                pid: pid as u32,
                mine: uid == me,
            })
        }

        /// Whether the other end closed. Nothing is taken from the stream.
        pub fn is_closed(&self) -> bool {
            let mut byte = 0u8;
            // SAFETY: recv writes at most one byte into `byte`.
            let n = unsafe {
                let at = (&mut byte as *mut u8).cast();
                let how = libc::MSG_PEEK | libc::MSG_DONTWAIT;
                libc::recv(self.0.as_raw_fd(), at, 1, how)
            };
            n == 0
        }
    }

    impl Read for Stream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
    }

    impl Write for Stream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::tests::Folder;
    use std::io::{BufRead, BufReader, ErrorKind, Write};
    use std::time::{Duration, Instant};

    #[test]
    fn two_programs_of_one_user_talk() {
        let f = Folder::new("link");
        let path = f.0.join("test.sock");
        let e = Stream::connect(&path).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::NotFound);
        assert!(!Listener::exists(&path));
        let l = Listener::bind(&path).unwrap();
        assert!(Listener::exists(&path));
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let mut s = l.accept().unwrap();
                assert_eq!(
                    s.peer(),
                    Some(Peer {
                        pid: std::process::id(),
                        mine: true
                    })
                );
                // Reads and writes at the same time, from two threads.
                let lines = BufReader::new(s.try_clone().unwrap()).lines();
                for line in lines.map_while(Result::ok) {
                    writeln!(s, "{}", line.to_uppercase()).unwrap();
                }
            }
            l
        });
        for i in 0..2 {
            let mut c = Stream::connect(&path).unwrap();
            assert_eq!(
                c.peer(),
                Some(Peer {
                    pid: std::process::id(),
                    mine: true
                })
            );
            assert!(!c.is_closed());
            let long = format!("{i}{}", "a".repeat(300_000));
            writeln!(c, "{long}").unwrap();
            let mut answer = String::new();
            let mut r = BufReader::new(c);
            r.read_line(&mut answer).unwrap();
            assert_eq!(answer.trim(), long.to_uppercase());
        }
        // A server that says nothing does not hold a client for ever.
        let c = Stream::connect(&path).unwrap();
        c.set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let start = Instant::now();
        let mut line = String::new();
        let e = BufReader::new(c).read_line(&mut line).unwrap_err();
        assert!(
            matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock),
            "{e:?}"
        );
        assert!(start.elapsed() < Duration::from_secs(5));
        drop(server.join().unwrap());
        assert!(Stream::connect(&path).is_err(), "nobody serves it");
        if Listener::exists(&path) {
            Listener::clear(&path).unwrap();
        }
        Listener::bind(&path).unwrap();
    }

    #[test]
    fn an_end_that_went_is_noticed() {
        let f = Folder::new("gone");
        let path = f.0.join("test.sock");
        let l = Listener::bind(&path).unwrap();
        let c = Stream::connect(&path).unwrap();
        let mut s = l.accept().unwrap();
        assert!(!s.is_closed());
        // What was written before the end can still be read.
        writeln!(s, "last words").unwrap();
        drop(s);
        let mut lines = BufReader::new(c).lines();
        assert_eq!(lines.next().unwrap().unwrap(), "last words");
        assert!(lines.next().is_none());
        let c = Stream::connect(&path).unwrap();
        let s = l.accept().unwrap();
        drop(c);
        let start = Instant::now();
        while !s.is_closed() {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
