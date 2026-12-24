//! The trusted playback layer of the desktop: a local HTTP server on the
//! loopback address that serves the verified plaintext of one version to a
//! player on this machine. Every range is read with sparse reads, so each
//! window that it touches is authenticated against the window hash index
//! before any byte of it is served; a player never sees ciphertext or an
//! unverified byte. It serves the streaming copy when there is one, whose
//! pieces each pass the check of a derivative, and else the original. The
//! address holds a random token, buffers are bounded
//! per response, and the server stops when the device locks.

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use drive_archive::catalog::VersionEntry;
use drive_archive::{ArchiveError, Id};
use drive_client::media::{ProxyIndex, PIECE_BYTES, PROXY, PROXY_LOW};
use serde_json::{json, Value};

use crate::daemon::Daemon;

/// The most bytes that one response reads at once.
const CHUNK: u64 = 4 << 20;

/// The opened pieces of a streaming copy that a player reads around in.
const PIECES_KEPT: usize = 8;

type Opened = Mutex<Vec<(usize, Arc<Vec<u8>>)>>;

/// What a player gets.
enum Media {
    Original,
    Proxy { index: ProxyIndex, opened: Opened },
}

pub struct Player {
    pub token: String,
    pub stop: Arc<AtomicBool>,
    pub url: String,
}

/// One file while it is served.
struct Showing {
    token: String,
    version: VersionEntry,
    media: Media,
    size: u64,
    content_type: String,
    stop: Arc<AtomicBool>,
    /// When a player last got something.
    last: Mutex<Instant>,
}

/// Without a request for this long the player is gone.
const IDLE: Duration = Duration::from_secs(30 * 60);
/// A paused player takes nothing for a while; after this its connection
/// ends, and it asks again when it goes on.
const PAUSED: Duration = Duration::from_secs(10 * 60);

fn idle() -> Duration {
    crate::hook!("DRIVE_TEST_PLAYER_IDLE_MS")
        .and_then(|v| v.parse().ok())
        .map_or(IDLE, Duration::from_millis)
}

/// The user of the socket from `from` to `to`, as /proc/net/tcp or, for a
/// socket of both families, /proc/net/tcp6 lists it.
fn socket_user(table: &str, from: SocketAddrV4, to: SocketAddrV4) -> Option<u32> {
    let text = |a: SocketAddrV4| {
        let ip = u32::from_ne_bytes(a.ip().octets());
        format!("{ip:08X}:{:04X}", a.port())
    };
    let mapped = format!(
        "0000000000000000{:08X}",
        u32::from_ne_bytes([0, 0, 255, 255])
    );
    let is = |field: Option<&str>, a: SocketAddrV4| {
        field.is_some_and(|f| f.strip_prefix(&mapped).unwrap_or(f) == text(a))
    };
    table.lines().skip(1).find_map(|line| {
        let mut f = line.split_whitespace().skip(1);
        if !is(f.next(), from) || !is(f.next(), to) {
            return None;
        }
        // The state, the queues, the timer and the retries come first.
        f.nth(4)?.parse().ok()
    })
}

/// Whether the other end of a loopback connection belongs to this user. The
/// address of the player stands in the arguments of programs, which every
/// user of the computer can read.
fn is_ours(conn: &TcpStream, me: u32) -> bool {
    let (Ok(SocketAddr::V4(peer)), Ok(SocketAddr::V4(here))) =
        (conn.peer_addr(), conn.local_addr())
    else {
        return false;
    };
    ["/proc/net/tcp", "/proc/net/tcp6"]
        .iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .find_map(|t| socket_user(&t, peer, here))
        == Some(me)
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
    /// device locks or `stop_playing` is called: its streaming copy when
    /// there is one, unless the caller wants the original. With `low`, the
    /// copy for a slow connection comes first; where there is none yet, the
    /// other one plays.
    pub fn play(self: &Arc<Self>, path: &str, original: bool, low: bool) -> Result<Value, String> {
        let (vault, version, name, size, hint) = self.reading(|s, _| {
            let id = s.resolve(path).map_err(|e| e.message)?;
            let n = &s.catalog.nodes[&id];
            let v = n
                .current_version()
                .cloned()
                .ok_or("the file has no current version")?;
            let (_, hint, size) = s.version_facts(&v).map_err(|e| e.message)?;
            Ok((s.state.vault(), v, n.name_text(), size, hint))
        })?;
        // Without an answer about the copy the original plays.
        let copy_of = |role: &str| {
            let records = self
                .device_remote()?
                .sidecars(vault, version.version_id, Some(role))
                .unwrap_or_default();
            Ok::<_, String>(self.last()?.proxy(&records, &version, role))
        };
        let small = if low { copy_of(PROXY_LOW)? } else { None };
        let is_low = small.is_some();
        let copy = match small {
            // The original is small enough for a slow connection.
            Some(c) => Some(c),
            None => copy_of(PROXY)?,
        };
        let state = match &copy {
            Some((i, _)) if !i.pieces.is_empty() => "ready",
            Some(_) => "not-needed",
            None => "none",
        };
        let mut facts = json!({ "playing": "original", "copy": state });
        let (media, size, ctype) = match copy {
            Some((index, c)) if !index.pieces.is_empty() && !original => {
                facts["playing"] = json!("copy");
                facts["low"] = json!(is_low);
                facts["width"] = json!(c.width);
                facts["height"] = json!(c.height);
                facts["originalSize"] = json!(size);
                let size = index.size();
                let opened = Mutex::default();
                (Media::Proxy { index, opened }, size, c.content_type)
            }
            _ => (Media::Original, size, content_type(&name, &hint)),
        };
        facts["size"] = json!(size);
        facts["contentType"] = json!(ctype);
        self.stop_playing();
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let token = Id::random().hex();
        let stop = Arc::new(AtomicBool::new(false));
        let url = format!("http://127.0.0.1:{port}/{token}");
        facts["url"] = json!(url);
        {
            // In this order a lock that comes now still stops it.
            let mut player = self.player.lock().expect("player");
            self.last()?;
            *player = Some(Player {
                token: token.clone(),
                stop: stop.clone(),
                url: url.clone(),
            });
        }
        let idle = idle();
        facts["idleSeconds"] = json!(idle.as_secs());
        let showing = Arc::new(Showing {
            token,
            version,
            media,
            size,
            content_type: ctype,
            stop,
            last: Mutex::new(Instant::now()),
        });
        let me = self.clone();
        std::thread::spawn(move || {
            let user = crate::ipc::my_uid();
            while !showing.stop.load(Ordering::Relaxed) {
                if showing.last.lock().expect("last").elapsed() > idle {
                    // Plaintext does not stay open for nobody.
                    let mut player = me.player.lock().expect("player");
                    if player.as_ref().is_some_and(|p| p.token == showing.token) {
                        *player = None;
                    }
                    showing.stop.store(true, Ordering::Relaxed);
                    break;
                }
                match listener.accept() {
                    Ok((conn, _)) => {
                        let (me, showing) = (me.clone(), showing.clone());
                        std::thread::spawn(move || {
                            if is_ours(&conn, user) {
                                let _ = me.serve(conn, &showing);
                            }
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(facts)
    }

    pub fn stop_playing(&self) {
        if let Some(p) = self.player.lock().expect("player").take() {
            p.stop.store(true, Ordering::Relaxed);
        }
    }

    fn serve(&self, mut conn: TcpStream, showing: &Showing) -> std::io::Result<()> {
        let Showing {
            token,
            version,
            media,
            size,
            content_type: ctype,
            stop,
            last,
        } = showing;
        let size = *size;
        conn.set_nonblocking(false)?;
        conn.set_write_timeout(Some(PAUSED))?;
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
            *last.lock().expect("last") = Instant::now();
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
                    let bytes = match media {
                        Media::Original => {
                            self.read_verified(version, at, n).map_err(|e| e.message)
                        }
                        Media::Proxy { index, opened } => {
                            self.read_copy(version, index, opened, at, n)
                        }
                    }
                    .map_err(std::io::Error::other)?;
                    conn.write_all(&bytes)?;
                    *last.lock().expect("last") = Instant::now();
                    at += bytes.len() as u64;
                }
            }
            if close {
                return Ok(());
            }
        }
    }

    /// Up to `len` bytes of a streaming copy at `offset`, from one piece,
    /// which is checked before any byte of it is served.
    fn read_copy(
        &self,
        version: &VersionEntry,
        index: &ProxyIndex,
        opened: &Opened,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>, String> {
        let mut start = 0;
        let at = index
            .pieces
            .iter()
            .position(|(_, n)| {
                let here = offset < start + n;
                if !here {
                    start += n;
                }
                here
            })
            .ok_or("the range is past the end")?;
        let held = opened
            .lock()
            .expect("pieces")
            .iter()
            .find(|p| p.0 == at)
            .map(|p| p.1.clone());
        let piece = match held {
            Some(p) => p,
            None => {
                let vault = self.last()?.state.vault();
                // The request runs without the session, so that playback
                // never holds up browsing.
                let record = self
                    .device_remote()?
                    .sidecar(vault, &index.pieces[at].0)
                    .map_err(|e| e.message)?;
                let s = self.last()?;
                let p = Arc::new(
                    s.open_piece(&record, version, index, at)
                        .map_err(|e| e.message)?,
                );
                let mut o = opened.lock().expect("pieces");
                if o.len() == PIECES_KEPT {
                    o.remove(0);
                }
                o.push((at, p.clone()));
                p
            }
        };
        debug_assert!(piece.len() <= PIECE_BYTES);
        let from = (offset - start) as usize;
        let to = piece.len().min(from + len as usize);
        Ok(piece[from..to].to_vec())
    }

    /// A range of a version, every window of it authenticated first.
    pub fn read_verified(
        &self,
        version: &VersionEntry,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>, ArchiveError> {
        let s = self.last().map_err(ArchiveError::invalid)?;
        let m = s.archive.version_manifest(version, &s.history)?;
        let key = s.archive.version_key(m, &s.device_keyring())?;
        let secret = m.manifest.open_secret(&key)?;
        s.archive.read_range(m, &secret, &key, offset, len)
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_range, socket_user};

    /// Two users with a socket to the same port, one of them through a
    /// socket of both families.
    #[test]
    fn the_user_of_a_connection() {
        let v4 = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
             0: 0100007F:A1B2 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 4242 1\n\
             1: 0100007F:C350 0100007F:A1B2 01 00000000:00000000 00:00000000 00000000  1000        0 4243 1\n\
             2: 0100007F:C351 0100007F:A1B2 01 00000000:00000000 00:00000000 00000000  1001        0 4244 1\n\
             3: 0100007F:A1B2 0100007F:C351 01 00000000:00000000 00:00000000 00000000  1000        0 4245 1\n";
        let v6 = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
             0: 0000000000000000FFFF00000100007F:C352 0000000000000000FFFF00000100007F:A1B2 01 00000000:00000000 00:00000000 00000000  1002        0 4246 1\n";
        let at = |port| std::net::SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, port);
        let here = at(0xA1B2);
        assert_eq!(socket_user(v4, at(0xC350), here), Some(1000));
        assert_eq!(socket_user(v4, at(0xC351), here), Some(1001));
        assert_eq!(socket_user(v4, at(0xC352), here), None);
        assert_eq!(socket_user(v6, at(0xC352), here), Some(1002));
    }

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
