//! Processes, and the jobs that hold them.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::Child;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicUIRestrictions,
    JobObjectExtendedLimitInformation, SetInformationJobObject, JOBOBJECT_BASIC_UI_RESTRICTIONS,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_AFFINITY, JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
    JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_JOB_TIME, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_LIMIT_PRIORITY_CLASS, JOB_OBJECT_UILIMIT_DESKTOP,
    JOB_OBJECT_UILIMIT_DISPLAYSETTINGS, JOB_OBJECT_UILIMIT_EXITWINDOWS,
    JOB_OBJECT_UILIMIT_GLOBALATOMS, JOB_OBJECT_UILIMIT_HANDLES, JOB_OBJECT_UILIMIT_READCLIPBOARD,
    JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS, JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessAffinityMask, OpenProcess, TerminateProcess, WaitForSingleObject,
    BELOW_NORMAL_PRIORITY_CLASS, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use super::{done, text};

fn process(pid: u32, access: u32) -> io::Result<OwnedHandle> {
    // SAFETY: the owner closes the new handle.
    unsafe {
        let h = OpenProcess(access, 0, pid);
        match h.is_null() {
            true => Err(io::Error::last_os_error()),
            false => Ok(OwnedHandle::from_raw_handle(h)),
        }
    }
}

pub(crate) fn end(pid: u32) -> bool {
    process(pid, PROCESS_TERMINATE).is_ok_and(|p| {
        // SAFETY: the handle is open and allows it.
        unsafe { TerminateProcess(p.as_raw_handle(), 1) != 0 }
    })
}

pub(crate) fn wait(pid: u32, ms: u32) {
    if let Ok(p) = process(pid, PROCESS_SYNCHRONIZE) {
        // SAFETY: the handle is open and allows it.
        unsafe { WaitForSingleObject(p.as_raw_handle(), ms) };
    }
}

/// What a process in a job may use.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub memory: u64,
    /// Seconds of processor time over all threads.
    pub cpu: u64,
    pub cores: Option<u64>,
    /// Gives way to everything else on the computer.
    pub background: bool,
}

/// A group of processes that ends when this value goes, or its process.
pub struct Job(OwnedHandle);

impl Job {
    pub fn new(limits: Option<Limits>) -> io::Result<Self> {
        // SAFETY: the owner closes the new handle, and the structures say
        // their own size.
        unsafe {
            let h = CreateJobObjectW(null(), null());
            if h.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Self(OwnedHandle::from_raw_handle(h));
            let mut l: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            l.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if let Some(limits) = limits {
                let b = &mut l.BasicLimitInformation;
                b.LimitFlags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS
                    | JOB_OBJECT_LIMIT_JOB_TIME
                    | JOB_OBJECT_LIMIT_JOB_MEMORY
                    | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
                // A decoder never starts another program.
                b.ActiveProcessLimit = 1;
                b.PerJobUserTimeLimit = limits.cpu.saturating_mul(10_000_000) as i64;
                if limits.background {
                    b.LimitFlags |= JOB_OBJECT_LIMIT_PRIORITY_CLASS;
                    b.PriorityClass = BELOW_NORMAL_PRIORITY_CLASS;
                }
                if let Some(cores) = limits.cores.and_then(some_cores) {
                    b.LimitFlags |= JOB_OBJECT_LIMIT_AFFINITY;
                    b.Affinity = cores;
                }
                l.JobMemoryLimit = usize::try_from(limits.memory).unwrap_or(usize::MAX);
            }
            let size = size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
            let at = (&raw const l).cast();
            done(SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                at,
                size,
            ))?;
            if limits.is_some() {
                let u = JOBOBJECT_BASIC_UI_RESTRICTIONS {
                    UIRestrictionsClass: JOB_OBJECT_UILIMIT_DESKTOP
                        | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
                        | JOB_OBJECT_UILIMIT_EXITWINDOWS
                        | JOB_OBJECT_UILIMIT_GLOBALATOMS
                        | JOB_OBJECT_UILIMIT_HANDLES
                        | JOB_OBJECT_UILIMIT_READCLIPBOARD
                        | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
                        | JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
                };
                let size = size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>() as u32;
                let at = (&raw const u).cast();
                done(SetInformationJobObject(
                    h,
                    JobObjectBasicUIRestrictions,
                    at,
                    size,
                ))?;
            }
            Ok(job)
        }
    }

    pub fn take(&self, process: &impl AsRawHandle) -> io::Result<()> {
        // SAFETY: both handles are open.
        done(unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), process.as_raw_handle()) })
    }

    /// Whether a process is in this job.
    pub fn holds(&self, process: &impl AsRawHandle) -> bool {
        use windows_sys::Win32::System::JobObjects::IsProcessInJob;
        let mut yes = 0;
        // SAFETY: both handles are open.
        let ok =
            unsafe { IsProcessInJob(process.as_raw_handle(), self.0.as_raw_handle(), &mut yes) };
        ok != 0 && yes != 0
    }
}

/// The first `n` of the processors that this process may use.
fn some_cores(n: u64) -> Option<usize> {
    let (mut mine, mut all) = (0usize, 0usize);
    // SAFETY: both numbers live here.
    done(unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut mine, &mut all) }).ok()?;
    let some = (0..usize::BITS)
        .map(|i| 1usize << i)
        .filter(|b| mine & b != 0)
        .take(n as usize)
        .fold(0, |a, b| a | b);
    (some != 0).then_some(some)
}

/// Lets a child end with this process, however this one ends.
pub(crate) fn tie(child: &Child) -> io::Result<()> {
    static ALL: OnceLock<Option<Job>> = OnceLock::new();
    let all = ALL.get_or_init(|| Job::new(None).ok());
    let all = all
        .as_ref()
        .ok_or_else(|| io::Error::other("no job can be made"))?;
    all.take(child)
}

pub(crate) fn shell_open(what: &str) -> io::Result<()> {
    let (verb, what) = (text("open"), text(what));
    // SAFETY: the texts end with a zero.
    let r = unsafe {
        let none = null_mut();
        ShellExecuteW(
            none,
            verb.as_ptr(),
            what.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    match r as usize {
        33.. => Ok(()),
        e => Err(io::Error::from_raw_os_error(e as i32)),
    }
}
