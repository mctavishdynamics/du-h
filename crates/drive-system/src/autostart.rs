//! The start of the daemon at each sign-in of this user.

use std::io;
use std::path::Path;

/// What the person reads on Linux, where the packages bring a service.
#[cfg(not(any(windows, target_os = "macos")))]
fn service() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "on Linux the service does this: `systemctl --user enable --now drive-daemon`",
    )
}

/// Starts `program` with `args` at each sign-in, and on macOS also now.
pub fn enable(program: &Path, args: &[&str]) -> io::Result<()> {
    #[cfg(windows)]
    return crate::windows::run_key::set(ENTRY, program, args);
    #[cfg(target_os = "macos")]
    return crate::macos::launchd::enable(program, args);
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (program, args);
        Err(service())
    }
}

/// Ends that. It is no error when there was nothing.
pub fn disable() -> io::Result<()> {
    #[cfg(windows)]
    return crate::windows::run_key::remove(ENTRY);
    #[cfg(target_os = "macos")]
    return crate::macos::launchd::disable();
    #[cfg(not(any(windows, target_os = "macos")))]
    Err(service())
}

/// The command that starts at a sign-in, if one does.
pub fn command() -> io::Result<Option<String>> {
    #[cfg(windows)]
    return crate::windows::run_key::get(ENTRY);
    #[cfg(target_os = "macos")]
    return crate::macos::launchd::get();
    #[cfg(not(any(windows, target_os = "macos")))]
    Err(service())
}

#[cfg(windows)]
const ENTRY: &str = "Drive";
