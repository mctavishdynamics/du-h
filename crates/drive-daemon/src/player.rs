//! The trusted playback layer of the desktop: a local HTTP server on the
//! loopback address that serves the verified plaintext of one version to a
//! player on this machine. Every range is read with sparse reads, so each
//! window that it touches is authenticated against the window hash index
//! before any byte of it is served; a player never sees ciphertext or an
//! unverified byte. The address holds a random token, buffers are bounded
//! per response, and the server stops when the device locks.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use drive_archive::catalog::VersionEntry;
use drive_archive::Id;
use serde_json::{json, Value};

use crate::daemon::Daemon;

/// The most bytes that one response reads at once.
const CHUNK: u64 = 4 << 20;

pub struct Player {
    pub token: String,
    pub stop: Arc<AtomicBool>,
    pub url: String,
}

fn content_type(name: &str, hint: &str) -> String {
    if !hint.is_empty() {
        return hint.to_string();
    }
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "flac" => "audio/flac",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
    .into()
}

/// `bytes=a-b`, `bytes=a-` or `bytes=-n` within `size`.
fn parse_range(v: &str, size: u64) -> Option<(u64, u64)> {
    let spec = v.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (a, b) = spec.split_once('-')?;
    let (start, end) = if a.is_empty() {
        let n: u64 = b.parse().ok()?;
        (size.saturating_sub(n), size)
    } else {
        let start: u64 = a.parse().ok()?;
        let end = if b.is_empty() {
            size
        } else {
            b.parse::<u64>().ok()?.saturating_add(1).min(size)
        };
        (start, end)
    };
    (start < end && end <= size).then_some((start, end))
}

impl Daemon {
    /// Serves the current version of a file to local players, until the
    /// device locks or `stop_playing` is called.
    pub fn play(self: &Arc<Self>, path: &str) -> Result<Value, String> {
        let (version, name, size, hint) = self.owner_session(|s, _| {
            let id = s.resolve(path).map_err(|e| e.message)?;
            let n = &s.catalog.nodes[&id];
            let v = n
                .current_version()
                .cloned()
                .ok_or("the file has no current version")?;
            let (_, hint, size) = s.version_facts(&v).map_err(|e| e.message)?;
            Ok((v, n.name_text(), size, hint))
        })?;
        self.stop_playing();
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let token = Id::random().hex();
        let stop = Arc::new(AtomicBool::new(false));
        let url = format!("http://127.0.0.1:{port}/{token}");
        *self.player.lock().expect("player") = Some(Player {
            token: token.clone(),
            stop: stop.clone(),
            url: url.clone(),
        });
        let me = self.clone();
        let ctype = content_type(&name, &hint);
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((conn, _)) => {
                        let me = me.clone();
                        let (token, version, ctype, stop) =
                            (token.clone(), version.clone(), ctype.clone(), stop.clone());
                        std::thread::spawn(move || {
                            let _ = me.serve(conn, &token, &version, size, &ctype, &stop);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(json!({ "url": url, "size": size, "contentType": content_type(&name, &hint) }))
    }

    pub fn stop_playing(&self) {
        if let Some(p) = self.player.lock().expect("player").take() {
            p.stop.store(true, Ordering::Relaxed);
        }
    }

    fn serve(
        &self,
        mut conn: TcpStream,
        token: &str,
        version: &VersionEntry,
        size: u64,
        ctype: &str,
        stop: &AtomicBool,
    ) -> std::io::Result<()> {
        conn.set_nonblocking(false)?;
        conn.set_read_timeout(Some(Duration::from_secs(30)))?;
        let mut reader = BufReader::new(conn.try_clone()?);
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                return Ok(());
            }
            let mut parts = line.split_whitespace();
            let method = parts.next().unwrap_or("").to_string();
            let target = parts.next().unwrap_or("").to_string();
            let mut range = None;
            let mut close = false;
            loop {
                let mut h = String::new();
                if reader.read_line(&mut h)? == 0 || h == "\r\n" || h == "\n" {
                    break;
                }
                if let Some((k, v)) = h.split_once(':') {
                    let k = k.trim().to_ascii_lowercase();
                    if k == "range" {
                        range = Some(v.trim().to_string());
                    } else if k == "connection" && v.trim().eq_ignore_ascii_case("close") {
                        close = true;
                    }
                }
            }
            let reply = |conn: &mut TcpStream, status: &str, headers: &str| {
                conn.write_all(
                    format!("HTTP/1.1 {status}\r\n{headers}Content-Length: 0\r\n\r\n").as_bytes(),
                )
            };
            if stop.load(Ordering::Relaxed) || target.trim_start_matches('/') != token {
                reply(&mut conn, "404 Not Found", "")?;
                return Ok(());
            }
            if method != "GET" && method != "HEAD" {
                reply(&mut conn, "405 Method Not Allowed", "Allow: GET, HEAD\r\n")?;
                continue;
            }
            let (start, end, partial) = match &range {
                Some(r) => match parse_range(r, size) {
                    Some((s, e)) => (s, e, true),
                    None => {
                        reply(
                            &mut conn,
                            "416 Range Not Satisfiable",
                            &format!("Content-Range: bytes */{size}\r\n"),
                        )?;
                        continue;
                    }
                },
                None => (0, size, false),
            };
            let head = format!(
                "HTTP/1.1 {}\r\nContent-Type: {ctype}\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\n{}Cache-Control: no-store\r\n\r\n",
                if partial { "206 Partial Content" } else { "200 OK" },
                end - start,
                if partial {
                    format!("Content-Range: bytes {start}-{}/{size}\r\n", end - 1)
                } else {
                    String::new()
                },
            );
            conn.write_all(head.as_bytes())?;
            if method == "GET" {
                let mut at = start;
                while at < end {
                    if stop.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    let n = (end - at).min(CHUNK);
                    let bytes = self
                        .read_verified(version, at, n)
                        .map_err(std::io::Error::other)?;
                    conn.write_all(&bytes)?;
                    at += n;
                }
            }
            if close {
                return Ok(());
            }
        }
    }

    /// A range of a version, every window of it authenticated first.
    pub fn read_verified(
        &self,
        version: &VersionEntry,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>, String> {
        let session = self.session_ref();
        let session = session.lock().expect("session");
        let s = session.as_ref().ok_or("the device is locked")?;
        let m = s
            .archive
            .manifest(&version.manifest_digest, &s.history, version.revision)
            .map_err(|e| e.message)?;
        let key = s
            .archive
            .version_key(m, &s.device_keyring())
            .map_err(|e| e.message)?;
        let secret = m.manifest.open_secret(&key).map_err(|e| e.message)?;
        s.archive
            .read_range(m, &secret, &key, offset, len)
            .map_err(|e| e.message)
    }
}

#[cfg(test)]
mod tests {
    use super::parse_range;

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-99", 1000), Some((0, 100)));
        assert_eq!(parse_range("bytes=900-", 1000), Some((900, 1000)));
        assert_eq!(parse_range("bytes=-10", 1000), Some((990, 1000)));
        assert_eq!(parse_range("bytes=0-5000", 1000), Some((0, 1000)));
        assert_eq!(parse_range("bytes=1000-", 1000), None);
        assert_eq!(parse_range("bytes=0-1,5-6", 1000), None);
    }
}
