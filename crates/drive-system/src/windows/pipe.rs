//! A named pipe that only this user can open. Its name is made of the path
//! and of the user, so that two drives and two users never meet. Another user
//! could take the name first: the listener refuses to be the second, and a
//! client asks who serves the pipe before it says anything.

use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_BUSY,
    ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
    OPEN_EXISTING, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId,
    PeekNamedPipe, WaitNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

use super::access::{me, user_of_process, Descriptor};
use super::{done, text};
use crate::link::Peer;

const BUFFER: u32 = 64 << 10;
/// How long a client waits for its turn while the listener makes the next
/// end of the pipe.
const TURN: Duration = Duration::from_secs(5);

/// The name of the pipe of a path.
fn name(path: &Path) -> io::Result<Vec<u16>> {
    let path = std::path::absolute(path)?;
    // Windows does not tell the case of a path.
    let whole = format!("{}\n{}", me()?, path.to_string_lossy().to_lowercase());
    // FNV-1a: it separates names, and the access list protects them.
    let hash = |start: u64| {
        whole.bytes().fold(start, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
        })
    };
    let (a, b) = (hash(0xcbf2_9ce4_8422_2325), hash(0x9e37_79b9_7f4a_7c15));
    Ok(text(&format!(r"\\.\pipe\drive-{a:016x}{b:016x}")))
}

fn event() -> io::Result<OwnedHandle> {
    // SAFETY: the owner closes the new handle.
    unsafe {
        let h = CreateEventW(null(), 1, 0, null());
        match h.is_null() {
            true => Err(io::Error::last_os_error()),
            false => Ok(OwnedHandle::from_raw_handle(h)),
        }
    }
}

/// Runs one overlapped call to its end, or cancels it after `patience`.
fn finish(
    handle: HANDLE,
    patience: u32,
    start: impl FnOnce(*mut OVERLAPPED) -> i32,
) -> io::Result<usize> {
    let event = event()?;
    // SAFETY: the structure stays here until the call has ended, also after
    // it was cancelled, because GetOverlappedResult waits for that.
    unsafe {
        let mut o: OVERLAPPED = std::mem::zeroed();
        o.hEvent = event.as_raw_handle();
        let mut n = 0;
        if start(&mut o) == 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(e);
            }
            if WaitForSingleObject(o.hEvent, patience) != WAIT_OBJECT_0 {
                CancelIoEx(handle, &o);
                // It can have ended just before.
                return match GetOverlappedResult(handle, &o, &mut n, 1) {
                    0 => Err(io::ErrorKind::TimedOut.into()),
                    _ => Ok(n as usize),
                };
            }
        }
        done(GetOverlappedResult(handle, &o, &mut n, 1))?;
        Ok(n as usize)
    }
}

pub struct Listener {
    name: Vec<u16>,
    /// The end that waits for the next program.
    next: Mutex<OwnedHandle>,
}

impl Listener {
    pub fn bind(path: &Path) -> io::Result<Self> {
        let name = name(path)?;
        let next = Mutex::new(instance(&name, true)?);
        Ok(Self { name, next })
    }

    /// Whether a program serves the name.
    pub fn exists(path: &Path) -> bool {
        // SAFETY: the name ends with a zero. A pipe whose ends are all taken
        // is there as well.
        name(path).is_ok_and(|n| unsafe { WaitNamedPipeW(n.as_ptr(), 1) } != 0)
            || Stream::connect(path).is_ok()
    }

    /// A pipe goes with the program that serves it: nothing is ever left.
    pub fn clear(_: &Path) -> io::Result<()> {
        Ok(())
    }

    pub fn accept(&self) -> io::Result<Stream> {
        let mut next = self.next.lock().expect("pipe");
        let handle = next.as_raw_handle();
        // SAFETY: the handle lives in `next` until the call has ended.
        match finish(handle, INFINITE, |o| unsafe { ConnectNamedPipe(handle, o) }) {
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_CONNECTED as i32) => {}
            // It came and went.
            Err(e) if e.raw_os_error() == Some(ERROR_NO_DATA as i32) => {
                *next = instance(&self.name, false)?;
                return Err(e);
            }
            r => {
                r?;
            }
        }
        let new = instance(&self.name, false)?;
        Ok(Stream::of(std::mem::replace(&mut *next, new), true))
    }
}

fn instance(name: &[u16], first: bool) -> io::Result<OwnedHandle> {
    let d = Descriptor::mine(false)?;
    let mut open = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first {
        open |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    let how = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
    // SAFETY: the name ends with a zero, and the descriptor lives here.
    unsafe {
        let a = d.attributes();
        let all = PIPE_UNLIMITED_INSTANCES;
        let h = CreateNamedPipeW(name.as_ptr(), open, how, all, BUFFER, BUFFER, 0, &a);
        match h == INVALID_HANDLE_VALUE {
            true => Err(io::Error::last_os_error()),
            false => Ok(OwnedHandle::from_raw_handle(h)),
        }
    }
}

#[derive(Debug)]
pub struct Stream {
    handle: Arc<OwnedHandle>,
    /// Milliseconds, for every copy of the stream.
    patience: Arc<[AtomicU32; 2]>,
    server: bool,
}

/// The other end closed.
fn gone(e: &io::Error) -> bool {
    let codes = [ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED];
    e.raw_os_error()
        .is_some_and(|c| codes.contains(&(c as u32)))
}

impl Stream {
    fn of(handle: OwnedHandle, server: bool) -> Self {
        Self {
            handle: Arc::new(handle),
            patience: Arc::new([AtomicU32::new(INFINITE), AtomicU32::new(INFINITE)]),
            server,
        }
    }

    pub fn connect(path: &Path) -> io::Result<Self> {
        let name = name(path)?;
        let until = Instant::now() + TURN;
        let how = FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION;
        let handle = loop {
            // SAFETY: the name ends with a zero; the owner closes the handle.
            let h = unsafe {
                let access = GENERIC_READ | GENERIC_WRITE;
                CreateFileW(
                    name.as_ptr(),
                    access,
                    0,
                    null(),
                    OPEN_EXISTING,
                    how,
                    null_mut(),
                )
            };
            if h != INVALID_HANDLE_VALUE {
                // SAFETY: the handle is new and valid.
                break unsafe { OwnedHandle::from_raw_handle(h) };
            }
            let e = io::Error::last_os_error();
            if e.raw_os_error() != Some(ERROR_PIPE_BUSY as i32) || Instant::now() > until {
                return Err(e);
            }
            // SAFETY: as above.
            unsafe { WaitNamedPipeW(name.as_ptr(), 100) };
        };
        let s = Self::of(handle, false);
        match s.peer() {
            Some(p) if p.mine => Ok(s),
            // Somebody else took the name. Not a word to them.
            _ => Err(io::Error::from_raw_os_error(ERROR_ACCESS_DENIED as i32)),
        }
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            handle: self.handle.clone(),
            patience: self.patience.clone(),
            server: self.server,
        })
    }

    fn set(&self, which: usize, t: Option<Duration>) -> io::Result<()> {
        let ms = t.map_or(INFINITE, |t| {
            t.as_millis().clamp(1, u128::from(INFINITE - 1)) as u32
        });
        self.patience[which].store(ms, Ordering::Relaxed);
        Ok(())
    }

    pub fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.set(0, t)
    }

    /// A pipe has no half that ends alone, so its programs write whole lines.
    pub fn end_writing(&self) -> io::Result<()> {
        Ok(())
    }

    pub fn set_write_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.set(1, t)
    }

    pub fn peer(&self) -> Option<Peer> {
        let handle = self.handle.as_raw_handle();
        let mut pid = 0;
        // SAFETY: the handle is open and `pid` lives here.
        let ok = unsafe {
            match self.server {
                true => GetNamedPipeClientProcessId(handle, &mut pid),
                false => GetNamedPipeServerProcessId(handle, &mut pid),
            }
        };
        if ok == 0 {
            return None;
        }
        // The access list let nobody else in; this is the second look.
        let mine = pid == std::process::id()
            || matches!((user_of_process(pid), me()), (Ok(a), Ok(b)) if a == b);
        Some(Peer { pid, mine })
    }

    pub fn is_closed(&self) -> bool {
        let (none, zero) = (null_mut(), null_mut());
        // SAFETY: it reads nothing, and every place for an answer is null.
        let r = done(unsafe {
            PeekNamedPipe(
                self.handle.as_raw_handle(),
                none,
                0,
                zero,
                null_mut(),
                null_mut(),
            )
        });
        r.is_err_and(|e| gone(&e))
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let handle = self.handle.as_raw_handle();
        let len = buf.len().min(1 << 20) as u32;
        let at = buf.as_mut_ptr();
        // SAFETY: `finish` does not return before the call has ended, so the
        // buffer outlives it.
        let patience = self.patience[0].load(Ordering::Relaxed);
        match finish(handle, patience, |o| unsafe {
            ReadFile(handle, at, len, null_mut(), o)
        }) {
            Err(e) if gone(&e) => Ok(0),
            r => r,
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let handle = self.handle.as_raw_handle();
        let len = buf.len().min(1 << 20) as u32;
        let at = buf.as_ptr();
        let patience = self.patience[1].load(Ordering::Relaxed);
        // SAFETY: as for reading.
        let r = finish(handle, patience, |o| unsafe {
            WriteFile(handle, at, len, null_mut(), o)
        });
        r.map_err(|e| {
            if gone(&e) {
                io::ErrorKind::BrokenPipe.into()
            } else {
                e
            }
        })
    }
    /// Every write has reached the pipe when it returns.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
