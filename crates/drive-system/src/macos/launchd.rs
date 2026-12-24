//! The agent of launchd that starts the daemon at each sign-in.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

const LABEL: &str = "drive.daemon";

fn file() -> io::Result<PathBuf> {
    let home = std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is not set"))?;
    let name = format!("Library/LaunchAgents/{LABEL}.plist");
    Ok(PathBuf::from(home).join(name))
}

fn escaped(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The description of the agent. launchd starts it again after a crash, and
/// not after it ended by itself.
fn plist(program: &str, args: &[&str]) -> String {
    let words = std::iter::once(program).chain(args.iter().copied());
    let words: String = words
        .map(|w| format!("    <string>{}</string>\n", escaped(w)))
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
{words}  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <dict>
    <key>SuccessfulExit</key>
    <false/>
  </dict>
  <key>LimitLoadToSessionType</key>
  <string>Aqua</string>
  <key>ProcessType</key>
  <string>Background</string>
  <key>Umask</key>
  <integer>63</integer>
</dict>
</plist>
"#
    )
}

fn launchctl(args: &[&str]) -> io::Result<()> {
    let out = Command::new("/bin/launchctl").args(args).output()?;
    match out.status.success() {
        true => Ok(()),
        false => {
            let said = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Err(io::Error::other(format!("launchctl {}: {said}", args[0])))
        }
    }
}

/// The session of this user at the screen.
fn domain() -> String {
    // SAFETY: getuid has no preconditions.
    format!("gui/{}", unsafe { libc::getuid() })
}

pub(crate) fn enable(program: &Path, args: &[&str]) -> io::Result<()> {
    let program = program.to_str().ok_or(io::ErrorKind::InvalidInput)?;
    let file = file()?;
    let above = file.parent().expect("a folder");
    fs::create_dir_all(above)?;
    let tmp = above.join(format!(".{LABEL}.{}.tmp", std::process::id()));
    crate::private::write(&file, &tmp, plist(program, args).as_bytes())?;
    let domain = domain();
    // One of before, with another program or other arguments.
    let _ = launchctl(&["bootout", &format!("{domain}/{LABEL}")]);
    let path = file.to_str().ok_or(io::ErrorKind::InvalidInput)?;
    launchctl(&["bootstrap", &domain, path])
}

pub(crate) fn disable() -> io::Result<()> {
    match fs::remove_file(file()?) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    // The daemon that runs now goes on until the sign-out.
    launchctl(&["disable", &format!("{}/{LABEL}", domain())]).or(Ok(()))
}

pub(crate) fn get() -> io::Result<Option<String>> {
    let text = match fs::read_to_string(file()?) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        r => r?,
    };
    let list = text
        .split("<array>")
        .nth(1)
        .and_then(|t| t.split("</array>").next());
    let words = list
        .unwrap_or("")
        .lines()
        .filter_map(|l| l.trim().strip_prefix("<string>")?.strip_suffix("</string>"));
    let words = words.map(|w| {
        w.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&")
    });
    Ok(Some(words.collect::<Vec<_>>().join(" ")))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_path_is_no_markup() {
        let p = super::plist("/a & <b>/drive", &["daemon"]);
        assert!(
            p.contains("<string>/a &amp; &lt;b&gt;/drive</string>\n    <string>daemon</string>")
        );
    }
}
