//! What the programs of the drive ask of the operating system, with one
//! interface for Linux, macOS and Windows: files that only the user can
//! read, the local connection between the programs, processes, disks and the
//! clock. What a system lacks is an error that says so, and never a silent
//! weaker form.

pub mod autostart;
pub mod clock;
pub mod disk;
pub mod folders;
pub mod link;
pub mod near;
pub mod place;
pub mod private;
pub mod process;

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(windows)]
pub mod windows;

/// The name of this system in a message for a person.
pub const NAME: &str = if cfg!(target_os = "linux") {
    "Linux"
} else if cfg!(target_os = "macos") {
    "macOS"
} else if cfg!(windows) {
    "Windows"
} else {
    "this system"
};
