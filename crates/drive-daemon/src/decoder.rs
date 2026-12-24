//! Where the decoders of hostile files are, and the sandbox in which they
//! run on each system: no network, no file of the person, no other program.
//! Without a sandbox that holds there is no decoder.

#[cfg(target_os = "linux")]
#[path = "decoder/linux.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "decoder/macos.rs"]
mod system;
#[cfg(windows)]
#[path = "decoder/windows.rs"]
mod system;

#[cfg(any(windows, target_os = "macos"))]
#[path = "decoder/probe.rs"]
pub mod probe;

#[cfg(windows)]
pub use system::launch;
pub(crate) use system::{ready, start, too_big};

/// The path of a decoder. It is one of the places of the system or of this
/// program, never one from a search path that somebody else can change.
pub(crate) fn tool(name: &str) -> String {
    system::tool(name)
}

pub(crate) fn has_tool(name: &str) -> bool {
    std::path::Path::new(&tool(name)).exists()
}

/// The arguments with the folder of the run as the current folder. Only
/// Linux can give it a name of its own, `/work`.
#[cfg(any(windows, target_os = "macos"))]
fn relative(args: &[String]) -> Vec<String> {
    let short = |a: &String| a.strip_prefix("/work/").unwrap_or(a).to_string();
    args.iter().map(short).collect()
}
