//! The start of the daemon at each sign-in, where no package brings a
//! service for it.

use drive_system::autostart;

/// `on`, `off` or `status`, and what the person then reads.
pub fn set(what: &str) -> Result<String, String> {
    let say = |e: std::io::Error| e.to_string();
    match what {
        "on" => {
            let me = std::env::current_exe().map_err(say)?;
            let args: &[&str] = match cfg!(windows) {
                true => &["daemon", "--background"],
                false => &["daemon"],
            };
            autostart::enable(&me, args).map_err(say)?;
            #[cfg(windows)]
            in_background()?;
            Ok("the daemon runs, and starts at each sign-in".into())
        }
        "off" => {
            autostart::disable().map_err(say)?;
            Ok("the daemon no longer starts at a sign-in".into())
        }
        _ => Ok(match autostart::command().map_err(say)? {
            Some(c) => format!("at each sign-in this starts: {c}"),
            None => "the daemon does not start at a sign-in".into(),
        }),
    }
}

/// Starts the daemon without a window of a console and leaves it alone. One
/// that runs already stays the only one.
#[cfg(windows)]
pub fn in_background() -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const NO_WINDOW: u32 = 0x0800_0000;
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let none = Stdio::null;
    Command::new(me)
        .arg("daemon")
        .creation_flags(NO_WINDOW)
        .stdin(none())
        .stdout(none())
        .stderr(none())
        .spawn()
        .map(drop)
        .map_err(|e| format!("the daemon did not start: {e}"))
}
