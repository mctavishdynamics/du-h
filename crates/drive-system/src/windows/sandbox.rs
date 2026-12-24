//! A process that reads hostile files. It runs in an app container without
//! any capability: no network, not even to this computer, no file of the
//! person and none of the drive, only the program itself and one folder. A
//! job bounds its memory, its time and its processors, and lets it start no
//! other process.
//!
//! The process is made suspended. It runs only after a look at it has shown
//! that all of this holds; every doubt is an error, and never a start without it.

use std::fs;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, WAIT_ABANDONED,
    WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeriveAppContainerSidFromAppContainerName,
};
use windows_sys::Win32::Security::{
    FreeSid, GetTokenInformation, TokenCapabilities, TokenIsAppContainer, PSID,
    SECURITY_CAPABILITIES, TOKEN_GROUPS, TOKEN_INFORMATION_CLASS, TOKEN_QUERY,
};
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::Threading::{
    CreateMutexW, CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
    InitializeProcThreadAttributeList, OpenProcessToken, ResumeThread, TerminateProcess,
    UpdateProcThreadAttribute, WaitForSingleObject, CREATE_NO_WINDOW, CREATE_SUSPENDED,
    CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
    STARTF_USESTDHANDLES, STARTUPINFOEXW,
};

use super::access::{self, me, Descriptor};
use super::job::{Job, Limits};
use super::run_key::quoted;
use super::{done, text, wide};

/// The app containers of the decoders of this user. Two that run at the same
/// time have different ones, so that neither reads the folder of the other.
const SLOTS: u32 = 32;

/// The answer for a container that was made before.
const EXISTS: i32 = 0x8007_00b7_u32 as i32;

/// The place of a run among those of the same time.
struct Slot {
    number: u32,
    _taken: OwnedHandle,
}

impl Slot {
    fn take() -> io::Result<Self> {
        for number in 0..SLOTS {
            let name = text(&format!(r"Local\Drive.Decoder.{number}"));
            // SAFETY: the name ends with a zero; the owner closes the handle.
            // Whoever ended with it left it to the next one.
            unsafe {
                let h = CreateMutexW(null(), 0, name.as_ptr());
                if h.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let taken = OwnedHandle::from_raw_handle(h);
                if [WAIT_OBJECT_0, WAIT_ABANDONED].contains(&WaitForSingleObject(h, 0)) {
                    return Ok(Self {
                        number,
                        _taken: taken,
                    });
                }
            }
        }
        Err(io::Error::other("too many decoders run"))
    }
}

/// A SID that the system made.
struct Sid(PSID);

impl Drop for Sid {
    fn drop(&mut self) {
        // SAFETY: both calls that make one say to free it so.
        unsafe { FreeSid(self.0) };
    }
}

fn container(slot: &Slot) -> io::Result<Sid> {
    let name = text(&format!("Drive.Decoder.{}", slot.number));
    let shown = text("Drive: reads files for previews");
    let mut sid = null_mut();
    // SAFETY: the texts end with a zero, and the SID has one owner.
    let r = unsafe {
        let (n, s) = (name.as_ptr(), shown.as_ptr());
        match CreateAppContainerProfile(n, s, s, null(), 0, &mut sid) {
            // It is there since an earlier time.
            EXISTS => DeriveAppContainerSidFromAppContainerName(n, &mut sid),
            r => r,
        }
    };
    match r >= 0 && !sid.is_null() {
        true => Ok(Sid(sid)),
        false => Err(io::Error::from_raw_os_error(r)),
    }
}

/// One run.
pub struct Run<'a> {
    pub program: &'a Path,
    /// The program is this one, which the container may not read otherwise.
    pub own: bool,
    pub args: &'a [String],
    /// The one folder that it may read and write, and where it starts.
    pub work: &'a Path,
    pub limits: Limits,
    /// The most bytes in that folder.
    pub file: u64,
}

fn bytes_in(dir: &Path) -> u64 {
    let all = fs::read_dir(dir).into_iter().flatten().flatten();
    all.filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()
}

fn token_has(process: HANDLE, what: TOKEN_INFORMATION_CLASS) -> io::Result<u32> {
    // SAFETY: the buffer is as long as the call is told, and both answers
    // begin with the number that is read.
    unsafe {
        let mut token = null_mut();
        done(OpenProcessToken(process, TOKEN_QUERY, &mut token))?;
        let token = OwnedHandle::from_raw_handle(token);
        let mut buf = [0u64; 512];
        let (at, size) = (buf.as_mut_ptr().cast(), size_of_val(&buf) as u32);
        let mut used = 0;
        done(GetTokenInformation(
            token.as_raw_handle(),
            what,
            at,
            size,
            &mut used,
        ))?;
        const { assert!(std::mem::offset_of!(TOKEN_GROUPS, GroupCount) == 0) };
        Ok(buf.as_ptr().cast::<u32>().read())
    }
}

/// Runs a program to its end with the input and the output of this one, and
/// gives its exit code.
pub fn run(r: &Run) -> io::Result<u32> {
    if super::is_wine() {
        return Err(io::Error::other("wine has no app containers"));
    }
    let slot = Slot::take()?;
    let sid = container(&slot)?;
    let who = access::sid_text(sid.0)?;
    // The folder and what is in it, for this user and the container.
    let open = |flags: &str| {
        let mine = me()?;
        Descriptor::parse(&format!(
            "D:P(A;{flags};FA;;;{mine})(A;{flags};0x1301bf;;;{who})"
        ))
    };
    access::set(r.work, &open("OICI")?)?;
    for e in fs::read_dir(r.work)? {
        access::set(&e?.path(), &open("")?)?;
    }
    if r.own {
        access::let_apps_read(r.program)?;
    }
    let job = Job::new(Some(r.limits))?;
    let process = start(r, &sid, &job)?;
    let handle = process.as_raw_handle();
    loop {
        // SAFETY: the handle is open.
        if unsafe { WaitForSingleObject(handle, 100) } == WAIT_OBJECT_0 {
            break;
        }
        if bytes_in(r.work) > r.file {
            // SAFETY: as above.
            unsafe { TerminateProcess(handle, 1) };
            return Err(io::Error::other("it wrote more than it may"));
        }
    }
    let mut code = 0;
    // SAFETY: the handle is open, and `code` lives here.
    done(unsafe { GetExitCodeProcess(handle, &mut code) })?;
    drop(job);
    Ok(code)
}

/// The three places of this process for input and output, which the new one
/// takes over. A place that is closed stays closed.
fn places() -> Vec<HANDLE> {
    let all = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];
    // SAFETY: it only asks for a number.
    all.map(|w| unsafe { GetStdHandle(w) }).into()
}

fn start(r: &Run, sid: &Sid, job: &Job) -> io::Result<OwnedHandle> {
    let places = places();
    let mut handed: Vec<HANDLE> = Vec::new();
    for h in &places {
        // SAFETY: the handle is one of this process.
        if !h.is_null() && *h != INVALID_HANDLE_VALUE && !handed.contains(h) {
            done(unsafe { SetHandleInformation(*h, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) })?;
            handed.push(*h);
        }
    }
    let program = wide(r.program)?;
    let mut line = quoted(r.program.to_str().ok_or(io::ErrorKind::InvalidInput)?);
    for a in r.args {
        line.push(' ');
        line += &quoted(a);
    }
    let mut line = text(&line);
    // The folder by its short form: a program can refuse the long one.
    let work = text(r.work.to_str().ok_or(io::ErrorKind::InvalidInput)?);
    let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let temp = r.work.display();
    let environment =
        format!("PATH={system}\\System32\0SystemRoot={system}\0TEMP={temp}\0TMP={temp}\0\0");
    let environment: Vec<u16> = environment.encode_utf16().collect();
    let mut room = 0;
    // SAFETY: every structure and buffer lives until the end of this
    // function, and the list is given back before that. Both new handles get
    // an owner at once.
    let (process, thread) = unsafe {
        InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut room);
        let mut buf = vec![0u64; room.div_ceil(8)];
        let list = buf.as_mut_ptr().cast();
        done(InitializeProcThreadAttributeList(list, 2, 0, &mut room))?;
        let mut c: SECURITY_CAPABILITIES = std::mem::zeroed();
        c.AppContainerSid = sid.0;
        let set = |what: u32, at: *const core::ffi::c_void, size: usize| {
            done(UpdateProcThreadAttribute(
                list,
                0,
                what as usize,
                at,
                size,
                null_mut(),
                null(),
            ))
        };
        let size = size_of::<SECURITY_CAPABILITIES>();
        let made = set(
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
            (&raw const c).cast(),
            size,
        )
        .and_then(|()| {
            let size = size_of_val(&handed[..]);
            set(
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                handed.as_ptr().cast(),
                size,
            )
        })
        .and_then(|()| {
            let mut s: STARTUPINFOEXW = std::mem::zeroed();
            s.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            s.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            s.StartupInfo.hStdInput = places[0];
            s.StartupInfo.hStdOutput = places[1];
            s.StartupInfo.hStdError = places[2];
            s.lpAttributeList = list;
            let mut p: PROCESS_INFORMATION = std::mem::zeroed();
            let how = CREATE_SUSPENDED
                | CREATE_NO_WINDOW
                | CREATE_UNICODE_ENVIRONMENT
                | EXTENDED_STARTUPINFO_PRESENT;
            done(CreateProcessW(
                program.as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                1,
                how,
                environment.as_ptr().cast(),
                work.as_ptr(),
                (&raw const s).cast(),
                &mut p,
            ))?;
            Ok(p)
        });
        DeleteProcThreadAttributeList(list);
        let p = made?;
        (
            OwnedHandle::from_raw_handle(p.hProcess),
            OwnedHandle::from_raw_handle(p.hThread),
        )
    };
    let closed = (|| {
        job.take(&process)?;
        let h = process.as_raw_handle();
        let right = job.holds(&process)
            && token_has(h, TokenIsAppContainer)? != 0
            && token_has(h, TokenCapabilities)? == 0;
        match right {
            true => Ok(()),
            false => Err(io::Error::other("Windows did not close the sandbox")),
        }
    })();
    // SAFETY: both handles are open.
    unsafe {
        if let Err(e) = closed {
            TerminateProcess(process.as_raw_handle(), 1);
            return Err(e);
        }
        if ResumeThread(thread.as_raw_handle()) == u32::MAX {
            let e = io::Error::last_os_error();
            TerminateProcess(process.as_raw_handle(), 1);
            return Err(e);
        }
    }
    Ok(process)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::tests::Folder;

    /// Runs inside, as the test of that name of this program.
    #[test]
    fn inside() {
        let Ok(at) = fs::read_to_string("ask") else {
            return; // Not in the sandbox.
        };
        let (port, secret) = at.split_once('\n').unwrap();
        let near = std::net::TcpStream::connect(format!("127.0.0.1:{port}")).is_ok();
        let read = fs::read(secret).is_ok();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .spawn()
            .is_ok();
        fs::write("answer", format!("{near} {read} {child}")).unwrap();
    }

    #[test]
    fn a_program_inside_reaches_nothing_or_does_not_start() {
        let f = Folder::new("sandbox");
        let (work, secret) = (f.0.join("work"), f.0.join("secret"));
        crate::private::dir(&work).unwrap();
        crate::private::write(&secret, &f.0.join("tmp"), b"secret").unwrap();
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        fs::write(work.join("ask"), format!("{port}\n{}", secret.display())).unwrap();
        let limits = Limits {
            memory: 1 << 30,
            cpu: 20,
            cores: Some(1),
            background: true,
        };
        let args = ["--exact", "windows::sandbox::tests::inside"].map(String::from);
        let program = std::env::current_exe().unwrap();
        let r = run(&Run {
            program: &program,
            own: true,
            args: &args,
            work: &work,
            limits,
            file: 1 << 20,
        });
        let answer = fs::read_to_string(work.join("answer"));
        match r {
            Ok(code) => {
                assert_eq!(code, 0);
                assert_eq!(answer.unwrap(), "false false false");
            }
            Err(e) => {
                assert!(crate::windows::is_wine(), "{e}");
                assert!(answer.is_err(), "it ran without the sandbox");
                println!("wine has no sandbox, and nothing ran: {e}");
            }
        }
    }
}
