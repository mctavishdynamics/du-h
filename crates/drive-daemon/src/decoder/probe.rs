//! The proof of the sandbox on this computer. The daemon starts this program
//! itself inside, where it tries what a decoder must not be able to do. Media
//! work is on only after every try has failed.

use std::fs;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use drive_archive::Id;

use crate::media::{finish, start, Limits};

const CLOSED: &[u8] = b"closed";

const LIMITS: Limits = Limits {
    memory: 1 << 30,
    seconds: 30,
    cpu: 20,
    file: 1 << 20,
    background: false,
};

/// Whether the sandbox holds here. The answer yes stays; a no is asked again
/// after a minute.
pub fn holds() -> bool {
    static WORKS: OnceLock<()> = OnceLock::new();
    static FAILED: Mutex<Option<Instant>> = Mutex::new(None);
    if WORKS.get().is_some() {
        return true;
    }
    let mut failed = FAILED.lock().expect("sandbox");
    if failed.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
        return false;
    }
    match try_it() {
        Ok(()) => {
            let _ = WORKS.set(());
            true
        }
        Err(e) => {
            if failed.is_none() {
                eprintln!(
                    "worker: no sandbox can be made here ({e}), so this computer makes no previews"
                );
            }
            *failed = Some(Instant::now());
            false
        }
    }
}

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn try_it() -> Result<(), String> {
    let say = |e: std::io::Error| e.to_string();
    let folder = Folder(std::env::temp_dir().join(format!("drive-{}", Id::random().hex())));
    let work = folder.0.join("work");
    crate::paths::private_dir(&folder.0)?;
    crate::paths::private_dir(&work)?;
    let secret = folder.0.join("secret");
    crate::paths::write_private(&secret, b"nobody inside reads this")?;
    // Whoever connects is taken at once, so that a try would succeed.
    let near = TcpListener::bind("127.0.0.1:0").map_err(say)?;
    let port = near.local_addr().map_err(say)?.port().to_string();
    fs::write(work.join("in"), b"this can be read").map_err(say)?;
    let me = std::env::current_exe().map_err(say)?;
    let me = me.to_str().ok_or("this program has no plain path")?;
    let secret = secret.to_str().ok_or("the folder has no plain path")?;
    let args = ["sandbox-probe", &port, secret].map(String::from);
    let child = start(&work, me, &args, LIMITS, None, Stdio::null())?;
    let said = finish(child, LIMITS, &|| false)?;
    let wrote = fs::read(work.join("out")).is_ok_and(|b| b == CLOSED);
    match said == CLOSED && wrote && !folder.0.join("escaped").exists() {
        true => Ok(()),
        false => Err(format!("open: {}", String::from_utf8_lossy(&said).trim())),
    }
}

/// The part inside: what it could do that it must not, or `closed`.
pub fn inside(port: &str, secret: &Path) -> String {
    let mut open = Vec::new();
    let mut tried = |what: &'static str, could: bool| {
        if could {
            open.push(what);
        }
    };
    tried("a file of the person", fs::read(secret).is_ok());
    tried(
        "a folder of the person",
        secret.parent().is_none_or(|p| fs::read_dir(p).is_ok()),
    );
    tried(
        "writing elsewhere",
        fs::write(secret.with_file_name("escaped"), b"x").is_ok(),
    );
    tried(
        "the network",
        TcpStream::connect(format!("127.0.0.1:{port}")).is_ok(),
    );
    let me = std::env::current_exe().unwrap_or_else(|_| "drive".into());
    tried(
        "another program",
        std::process::Command::new(me)
            .arg("--version")
            .stdout(Stdio::null())
            .spawn()
            .is_ok(),
    );
    if fs::read("in").is_err() {
        return "the folder of the work is closed".into();
    }
    if open.is_empty() {
        let _ = fs::write("out", CLOSED);
        return "closed".into();
    }
    open.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_open_is_named() {
        let folder = Folder(std::env::temp_dir().join(format!("drive-{}", Id::random().hex())));
        crate::paths::private_dir(&folder.0).unwrap();
        let secret = folder.0.join("secret");
        fs::write(&secret, b"x").unwrap();
        // Outside of a sandbox nothing is closed.
        assert_ne!(inside("1", &secret), "closed");
    }
}
