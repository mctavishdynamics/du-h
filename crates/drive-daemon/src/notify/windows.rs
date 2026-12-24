//! The notices of Windows, beside the clock.

use std::io;
use std::path::Path;
use std::process::Command;

#[derive(Default)]
pub struct Desktop;

impl Desktop {
    pub fn send(&self, title: &str, text: &str) -> io::Result<()> {
        drive_system::windows::session::notice(title, text, super::show_transfers)
    }
}

pub fn window(program: &Path) -> Command {
    Command::new(program)
}
