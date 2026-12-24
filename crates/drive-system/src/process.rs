//! Processes and the computer that they run on.

use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::{Child, Command};

/// Tells a process of this user to end, or ends it. Windows knows only the
/// second. The answer says whether the process could be reached.
pub fn end(pid: u32, now: bool) -> bool {
    #[cfg(unix)]
    {
        let signal = if now { libc::SIGKILL } else { libc::SIGTERM };
        // 0 and 1 are not one process of this user.
        let Some(pid) = i32::try_from(pid).ok().filter(|p| *p > 1) else {
            return false;
        };
        // SAFETY: a signal to one process has no preconditions.
        unsafe { libc::kill(pid, signal) == 0 }
    }
    #[cfg(windows)]
    {
        let _ = now;
        crate::windows::job::end(pid)
    }
}

/// The variable by which a program tells the one after it whom to wait for.
#[cfg(windows)]
const FORMER: &str = "DRIVE_FORMER_PROCESS";

/// Goes on as another run of `program`. On Unix it is the same process. On
/// Windows it is a new one, which waits for the end of this one in
/// [`wait_for_former`]. It returns only an error.
pub fn become_new(program: &Path, args: impl Iterator<Item = OsString>) -> io::Error {
    let mut c = Command::new(program);
    c.args(args);
    #[cfg(unix)]
    return std::os::unix::process::CommandExt::exec(&mut c);
    #[cfg(windows)]
    {
        c.env(FORMER, std::process::id().to_string());
        match c.spawn() {
            Ok(_) => std::process::exit(0),
            Err(e) => e,
        }
    }
}

/// Waits until the program that started this one in its place has ended.
pub fn wait_for_former() {
    #[cfg(windows)]
    if let Some(pid) = std::env::var(FORMER).ok().and_then(|p| p.parse().ok()) {
        crate::windows::job::wait(pid, 30_000);
    }
}

/// Makes a command whose process does not outlive this one.
pub fn command_that_ends_with_us(program: &Path) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(target_os = "linux")]
    // SAFETY: prctl is a single system call and allocates nothing.
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(&mut c, || {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            Ok(())
        });
    }
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(
        &mut c,
        windows_sys::Win32::System::Threading::CREATE_NO_WINDOW,
    );
    c
}

/// The other half of [`command_that_ends_with_us`], for the systems that
/// want it after the start.
pub fn tie(child: &Child) -> io::Result<()> {
    #[cfg(windows)]
    crate::windows::job::tie(child)?;
    let _ = child;
    Ok(())
}

/// The third part, in the started process itself: macOS does not tell a
/// process of the end of its parent, so it looks.
pub fn end_with_starter() {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: getppid has no preconditions.
        let parent = || unsafe { libc::getppid() };
        let first = parent();
        std::thread::spawn(move || {
            while parent() == first && first > 1 {
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            std::process::exit(1);
        });
    }
}

/// This program, also when an update replaced its file.
pub fn me() -> io::Result<std::path::PathBuf> {
    if cfg!(target_os = "linux") {
        Ok("/proc/self/exe".into())
    } else {
        std::env::current_exe()
    }
}

/// How many processes want a processor, over the last minute. Windows does
/// not count them.
pub fn load() -> Option<f64> {
    #[cfg(unix)]
    {
        let mut l = [0f64; 1];
        // SAFETY: it writes at most the one number that it is told of.
        let n = unsafe { libc::getloadavg(l.as_mut_ptr(), 1) };
        (n == 1).then_some(l[0])
    }
    #[cfg(windows)]
    None
}

/// The memory of this computer and what of it is free, where the system
/// says it.
pub fn memory() -> (Option<u64>, Option<u64>) {
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let of = |name: &str| {
            let line = text.lines().find_map(|l| l.strip_prefix(name))?;
            line.split_whitespace()
                .next()?
                .parse::<u64>()
                .ok()
                .map(|n| n << 10)
        };
        (of("MemTotal:"), of("MemAvailable:"))
    }
    #[cfg(target_os = "macos")]
    {
        let (mut all, mut size) = (0u64, size_of::<u64>());
        // SAFETY: the name ends with a zero, and it writes at most `size`.
        let r = unsafe {
            let at = (&mut all as *mut u64).cast();
            let name = c"hw.memsize".as_ptr();
            libc::sysctlbyname(name, at, &mut size, std::ptr::null_mut(), 0)
        };
        ((r == 0).then_some(all), None)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        // SAFETY: the structure says its own size.
        unsafe {
            let mut m: MEMORYSTATUSEX = std::mem::zeroed();
            m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
            match GlobalMemoryStatusEx(&mut m) {
                0 => (None, None),
                _ => (Some(m.ullTotalPhys), Some(m.ullAvailPhys)),
            }
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    (None, None)
}

/// What this computer calls itself.
pub fn host_name() -> Option<String> {
    #[cfg(unix)]
    {
        let mut name = [0u8; 256];
        // SAFETY: it writes at most the length that it is told.
        let r = unsafe { libc::gethostname(name.as_mut_ptr().cast(), name.len() - 1) };
        let end = name.iter().position(|b| *b == 0)?;
        let name = String::from_utf8_lossy(&name[..end]).into_owned();
        (r == 0 && !name.is_empty()).then_some(name)
    }
    #[cfg(windows)]
    std::env::var("COMPUTERNAME").ok().filter(|n| !n.is_empty())
}

/// Opens the file manager with a file selected in it.
#[cfg(any(windows, target_os = "macos"))]
pub fn show_in_folder(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    let child = {
        use std::os::windows::process::CommandExt;
        let path = path.to_str().ok_or(io::ErrorKind::InvalidInput)?;
        // A name of Windows holds no quotes. The program reads this word in
        // its own way, so nothing else may quote it.
        Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{path}\""))
            .spawn()
    };
    #[cfg(target_os = "macos")]
    let child = Command::new("/usr/bin/open").arg("-R").arg(path).spawn();
    let mut child = child?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Shows an address of the web in the browser of this user, or a file in its
/// program.
pub fn open(what: &str) -> io::Result<()> {
    #[cfg(windows)]
    return crate::windows::job::shell_open(what);
    #[cfg(not(windows))]
    {
        use std::process::Stdio;
        let program = if cfg!(target_os = "macos") {
            "/usr/bin/open"
        } else {
            "xdg-open"
        };
        let done = Command::new(program)
            .arg(what)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        match done.success() {
            true => Ok(()),
            false => Err(io::Error::other(format!("{program} ended with {done}"))),
        }
    }
}

/// When this computer started, where the runtime folder outlives that. Linux
/// empties it by itself.
pub fn started() -> Option<std::time::SystemTime> {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: as for the memory.
        let (r, t) = unsafe {
            let mut t: libc::timeval = std::mem::zeroed();
            let mut size = size_of::<libc::timeval>();
            let at = (&mut t as *mut libc::timeval).cast();
            let name = c"kern.boottime".as_ptr();
            (
                libc::sysctlbyname(name, at, &mut size, std::ptr::null_mut(), 0),
                t,
            )
        };
        let since = std::time::Duration::from_secs(u64::try_from(t.tv_sec).ok()?);
        (r == 0).then(|| std::time::UNIX_EPOCH + since)
    }
    #[cfg(windows)]
    {
        // SAFETY: it has no preconditions.
        let ms = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() };
        std::time::SystemTime::now().checked_sub(std::time::Duration::from_millis(ms))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    /// A process that waits, of any system.
    fn sleeper() -> Command {
        let mut c = command_that_ends_with_us(&std::env::current_exe().unwrap());
        c.args([
            "--exact",
            "process::tests::a_process_that_waits",
            "--nocapture",
        ])
        .env("DRIVE_SYSTEM_TEST_WAITS", "1")
        .stdout(Stdio::null());
        c
    }

    #[test]
    fn a_process_that_waits() {
        if std::env::var_os("DRIVE_SYSTEM_TEST_WAITS").is_some() {
            std::thread::sleep(Duration::from_secs(60));
        }
    }

    #[test]
    fn a_process_is_ended() {
        let mut c = sleeper().spawn().unwrap();
        tie(&c).unwrap();
        assert!(c.try_wait().unwrap().is_none());
        assert!(end(c.id(), true));
        let start = Instant::now();
        while c.try_wait().unwrap().is_none() {
            assert!(start.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!end(0, true) && !end(1, true));
    }

    #[test]
    fn the_computer_tells_of_itself() {
        let (all, free) = memory();
        assert!(all.unwrap() > 1 << 28, "{all:?}");
        assert!(free.is_none_or(|f| f <= all.unwrap()));
        assert!(host_name().is_some());
        if let Some(t) = started() {
            assert!(t < std::time::SystemTime::now());
        }
    }
}
