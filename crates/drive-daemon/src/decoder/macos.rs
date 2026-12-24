//! The sandbox of macOS: `sandbox-exec` with a profile that denies
//! everything first. The system has no limit of memory that holds, so the
//! daemon looks at the decoder and ends it.

use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Stdio};

use drive_system::macos::sandbox;

use crate::media::Limits;

/// Homebrew on the processors of Apple and of Intel, and MacPorts.
const PLACES: [(&str, &str); 3] = [
    ("/opt/homebrew/bin", "/opt/homebrew"),
    ("/usr/local/bin", "/usr/local"),
    ("/opt/local/bin", "/opt/local"),
];

pub fn tool(name: &str) -> String {
    let all = PLACES.map(|(bin, _)| format!("{bin}/{name}"));
    let found = all.iter().find(|p| Path::new(p).exists());
    found.unwrap_or(&all[0]).clone()
}

pub fn ready() -> bool {
    sandbox::exists() && super::probe::holds()
}

pub fn too_big(child: &Child, limits: Limits) -> bool {
    let most = crate::worker::memory().map_or(limits.memory, |m| m.min(limits.memory));
    sandbox::memory_of(child.id()).is_some_and(|m| m > most)
}

pub fn start(
    work: &Path,
    program: &str,
    args: &[String],
    limits: Limits,
    chip: Option<&[&str]>,
    input: Stdio,
) -> Result<Child, String> {
    if chip.is_some_and(|c| !c.is_empty()) {
        return Err("no graphics chip is used on this system".into());
    }
    let from = |p: &Path| PLACES.iter().find(|(bin, _)| p.starts_with(bin));
    let libraries = from(Path::new(program)).map_or("/usr/lib", |(_, l)| l);
    let mut cmd = sandbox::command(Path::new(program), Path::new(libraries), work)
        .map_err(|e| format!("cannot start the decoder: {e}"))?;
    cmd.args(super::relative(args))
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // SAFETY: setrlimit and setpriority are plain system calls; the closure
    // allocates nothing.
    unsafe {
        cmd.pre_exec(move || {
            let limited = [
                (libc::RLIMIT_CPU, limits.cpu),
                (libc::RLIMIT_FSIZE, limits.file),
                (libc::RLIMIT_NOFILE, 256),
                (libc::RLIMIT_CORE, 0),
            ];
            for (what, v) in limited {
                let r = libc::rlimit {
                    rlim_cur: v,
                    rlim_max: v,
                };
                if libc::setrlimit(what, &r) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            if limits.background {
                libc::setpriority(libc::PRIO_PROCESS, 0, 10);
            }
            Ok(())
        });
    }
    cmd.spawn()
        .map_err(|e| format!("cannot start the decoder: {e}"))
}
