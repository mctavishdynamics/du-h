//! The sandbox of Linux: bubblewrap, with the limits of the kernel.

use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::media::Limits;

const BWRAP: &str = "/usr/bin/bwrap";

/// The packages of the system bring the decoders.
pub fn tool(name: &str) -> String {
    format!("/usr/bin/{name}")
}

pub fn ready() -> bool {
    sandbox().is_some()
}

/// The limits of the kernel hold; nobody has to look.
pub fn too_big(_: &Child, _: Limits) -> bool {
    false
}

/// Whether a sandbox can be made here, and whether it has a /proc of its own.
/// A container hides parts of /proc, and then the system lets nobody mount
/// another one; the decoders do without it. The answer yes stays; a no is
/// asked again after a minute, so that a job never fails for want of it.
fn sandbox() -> Option<bool> {
    static WORKS: OnceLock<bool> = OnceLock::new();
    static FAILED: Mutex<Option<Instant>> = Mutex::new(None);
    if let Some(proc) = WORKS.get() {
        return Some(*proc);
    }
    if !Path::new(BWRAP).exists() {
        return None;
    }
    let mut failed = FAILED.lock().expect("sandbox");
    if failed.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
        return None;
    }
    let works = |proc: bool| {
        Command::new(BWRAP)
            .args(["--unshare-all", "--die-with-parent", "--clearenv"])
            .args(["--ro-bind", "/usr", "/usr"])
            .args(["--symlink", "usr/lib", "/lib"])
            .args(["--symlink", "usr/lib64", "/lib64"])
            .args(["--dev", "/dev"])
            .args(if proc { &["--proc", "/proc"][..] } else { &[] })
            .arg("/usr/bin/true")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    match [true, false].into_iter().find(|p| works(*p)) {
        Some(proc) => Some(*WORKS.get_or_init(|| proc)),
        None => {
            if failed.is_none() {
                eprintln!(
                    "worker: no sandbox can be made here, so this computer makes no previews"
                );
            }
            *failed = Some(Instant::now());
            None
        }
    }
}

/// Starts a program inside the sandbox. One that gets the devices of a
/// graphics chip reads no file of a person.
pub fn start(
    work: &Path,
    program: &str,
    args: &[String],
    limits: Limits,
    chip: Option<&[&str]>,
    input: Stdio,
) -> Result<Child, String> {
    let mut cmd = Command::new(BWRAP);
    cmd.args([
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--clearenv",
        "--ro-bind",
        "/usr",
        "/usr",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib64",
        "/lib64",
        "--symlink",
        "usr/bin",
        "/bin",
        // Only links, by which Debian and Ubuntu find some libraries of
        // FFmpeg.
        "--ro-bind-try",
        "/etc/alternatives",
        "/etc/alternatives",
        "--dev",
        "/dev",
        "--tmpfs",
        "/tmp",
    ]);
    if sandbox() == Some(true) {
        cmd.args(["--proc", "/proc"]);
    }
    for d in chip.into_iter().flatten() {
        cmd.args(["--dev-bind", d, d]);
    }
    if chip.is_some_and(|c| !c.is_empty()) {
        // The driver looks up its chip there.
        cmd.args(["--ro-bind", "/sys", "/sys"]);
    }
    // This program itself reads some files; it can be anywhere.
    let program = if program.starts_with("/usr/") {
        program
    } else {
        cmd.args(["--ro-bind", program, "/reader"]);
        "/reader"
    };
    cmd.arg("--bind")
        .arg(work)
        .args(["/work", "--chdir", "/work", program])
        .args(args)
        .env_clear()
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // A driver reserves far more addresses than memory, so there the memory
    // that can be written counts.
    let memory = if chip.is_some() {
        libc::RLIMIT_DATA
    } else {
        libc::RLIMIT_AS
    };
    // The limits that an owner device set for a worker.
    let most = crate::worker::memory().map_or(limits.memory, |m| m.min(limits.memory));
    let cores = crate::worker::cores().map(some_cores);
    // SAFETY: setrlimit, sched_setaffinity and setpriority are plain system calls; the closure
    // allocates nothing.
    unsafe {
        cmd.pre_exec(move || {
            let lim = |res, v: u64| {
                let r = libc::rlimit {
                    rlim_cur: v,
                    rlim_max: v,
                };
                libc::setrlimit(res, &r);
            };
            lim(memory, most);
            if let Some(set) = &cores {
                libc::sched_setaffinity(0, std::mem::size_of_val(set), set);
            }
            lim(libc::RLIMIT_CPU, limits.cpu);
            lim(libc::RLIMIT_FSIZE, limits.file);
            lim(libc::RLIMIT_NOFILE, 256);
            if limits.background {
                libc::setpriority(libc::PRIO_PROCESS, 0, 10);
            }
            Ok(())
        });
    }
    cmd.spawn()
        .map_err(|e| format!("cannot start the decoder: {e}"))
}

/// The first `n` of the processors that this process may use.
fn some_cores(n: u64) -> libc::cpu_set_t {
    // SAFETY: the sets are plain bits of the size that is named.
    unsafe {
        let (mut mine, mut some): (libc::cpu_set_t, libc::cpu_set_t) =
            (std::mem::zeroed(), std::mem::zeroed());
        libc::sched_getaffinity(0, std::mem::size_of_val(&mine), &mut mine);
        let mut left = n;
        for cpu in 0..libc::CPU_SETSIZE as usize {
            if left > 0 && libc::CPU_ISSET(cpu, &mine) {
                libc::CPU_SET(cpu, &mut some);
                left -= 1;
            }
        }
        if left == n {
            mine
        } else {
            some
        }
    }
}
