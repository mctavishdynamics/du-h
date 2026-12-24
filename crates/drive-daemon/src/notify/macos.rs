//! The notices of macOS. The daemon is no application with a bundle, so it
//! asks the script runner of the system. A click on one opens nothing.

use std::io::{self, Write};
use std::process::{Command, Stdio};

#[derive(Default)]
pub struct Desktop;

/// A text in a script. It can hold a file name and is no script.
fn quoted(s: &str) -> String {
    let s: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

impl Desktop {
    /// The script goes through the input: other users can read arguments.
    pub fn send(&self, title: &str, text: &str) -> io::Result<()> {
        let mut c = Command::new("/usr/bin/osascript")
            .arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let (title, text) = (quoted(title), quoted(text));
        let script = format!("display notification {text} with title \"Drive\" subtitle {title}\n");
        let sent = c.stdin.take().expect("a pipe").write_all(script.as_bytes());
        let end = c.wait()?;
        sent?;
        match end.success() {
            true => Ok(()),
            false => Err(io::Error::other(format!("osascript ended with {end}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_file_name_is_no_script() {
        assert_eq!(super::quoted("a\"b\\c\nd"), r#""a\"b\\c d""#);
    }
}
