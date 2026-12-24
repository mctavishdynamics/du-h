//! The sandbox of a program that reads hostile files: `sandbox-exec` with a
//! profile that denies everything and then allows the program, the libraries
//! of the system and one folder. There is no network in it.

use std::path::{Path, PathBuf};
use std::process::Command;

const RUNNER: &str = "/usr/bin/sandbox-exec";

/// `PROGRAM`, `LIBRARIES` and `WORK` are parameters, so that no path is ever
/// a part of the profile.
const PROFILE: &str = r#"(version 1)
(deny default)
(allow process-exec (literal (param "PROGRAM")))
(allow file-read* (literal (param "PROGRAM")) (subpath (param "LIBRARIES")))
(allow file-read* (literal "/") (subpath "/usr/lib") (subpath "/System/Library")
    (subpath "/System/Volumes/Preboot/Cryptexes") (subpath "/private/var/db/dyld"))
(allow file-read* (literal "/dev/null") (literal "/dev/zero")
    (literal "/dev/random") (literal "/dev/urandom"))
(allow file-write-data (literal "/dev/null"))
(allow file-read-metadata)
(allow file-read* file-write* (subpath (param "WORK")))
(deny file-link file-write-setugid)
(allow sysctl-read)
(deny network*)
"#;

pub fn exists() -> bool {
    Path::new(RUNNER).exists()
}

/// The command that runs `program` inside. `libraries` is a folder that it
/// may read as well, such as the one of Homebrew. All of them are real paths,
/// because the sandbox compares them after every link was followed.
pub fn command(program: &Path, libraries: &Path, work: &Path) -> std::io::Result<Command> {
    let real = |p: &Path| -> std::io::Result<PathBuf> { p.canonicalize() };
    let (program, libraries, work) = (real(program)?, real(libraries)?, real(work)?);
    let mut c = Command::new(RUNNER);
    let set = |name: &str, p: &Path| {
        let mut s = std::ffi::OsString::from(format!("{name}="));
        s.push(p);
        s
    };
    c.args(["-p", PROFILE])
        .arg("-D")
        .arg(set("PROGRAM", &program))
        .arg("-D")
        .arg(set("LIBRARIES", &libraries))
        .arg("-D")
        .arg(set("WORK", &work))
        .arg(&program)
        .current_dir(&work)
        .env_clear();
    Ok(c)
}

/// The memory that a process uses now. macOS has no limit for it that holds,
/// so the caller looks and ends the process.
pub fn memory_of(pid: u32) -> Option<u64> {
    // SAFETY: the call fills the structure of the version that it is told.
    unsafe {
        let mut i: libc::rusage_info_v4 = std::mem::zeroed();
        let at = (&raw mut i).cast();
        (libc::proc_pid_rusage(pid as i32, libc::RUSAGE_INFO_V4, at) == 0)
            .then_some(i.ri_phys_footprint)
    }
}
