//! The sandbox of Windows: an app container without a capability, in a job
//! with the limits. This program starts itself once more as the launcher, so
//! that the decoder ends when the launcher does.

use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};

use drive_system::process::{command_that_ends_with_us, tie};
use drive_system::windows::{job, sandbox};

use crate::media::Limits;

/// Beside this program, or below the folder of programs, which only an
/// administrator changes.
pub fn tool(name: &str) -> String {
    let file = format!("{name}.exe");
    let me = std::env::current_exe().unwrap_or_default();
    let beside = me.parent().unwrap_or(Path::new(""));
    let programs = std::env::var_os("ProgramFiles").map(PathBuf::from);
    let programs = programs.unwrap_or_else(|| r"C:\Program Files".into());
    let all = [
        beside.join(&file),
        beside.join("decoders").join(&file),
        programs.join(r"ffmpeg\bin").join(&file),
        programs.join(r"poppler\Library\bin").join(&file),
    ];
    let found = all.iter().find(|p| p.exists()).unwrap_or(&all[0]);
    found.to_string_lossy().into_owned()
}

pub fn ready() -> bool {
    super::probe::holds()
}

/// The job holds the limits; nobody has to look.
pub fn too_big(_: &Child, _: Limits) -> bool {
    false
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
    let say = |e: std::io::Error| format!("cannot start the decoder: {e}");
    let memory = crate::worker::memory().map_or(limits.memory, |m| m.min(limits.memory));
    let numbers = [
        memory,
        limits.cpu,
        limits.file,
        crate::worker::cores().unwrap_or(0),
        u64::from(limits.background),
    ];
    let mut cmd = command_that_ends_with_us(&std::env::current_exe().map_err(say)?);
    cmd.arg("sandbox-launch")
        .args(numbers.map(|n| n.to_string()))
        .arg(work)
        .arg(program)
        .arg("--")
        .args(super::relative(args))
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(say)?;
    if let Err(e) = tie(&child) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(say(e));
    }
    Ok(child)
}

/// The launcher. It gives the exit code of the decoder.
pub fn launch(
    numbers: [u64; 5],
    work: &Path,
    program: &Path,
    args: &[String],
) -> Result<u32, String> {
    let [memory, cpu, file, cores, background] = numbers;
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    sandbox::run(&sandbox::Run {
        program,
        // What comes with this program was not installed by an administrator.
        own: me.parent().is_some_and(|p| program.starts_with(p)),
        args,
        work,
        limits: job::Limits {
            memory,
            cpu,
            cores: Some(cores).filter(|c| *c > 0),
            background: background > 0,
        },
        file,
    })
    .map_err(|e| e.to_string())
}
