//! A video that the server converts while a person watches it in the window.
//! The daemon lends the key of that one version and serves what comes back at
//! an address of this computer, from any place on. When the player stops, the
//! device locks or nobody watches, it takes the video back.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use drive_archive::Id;
use drive_client::media::{PROXY, PROXY_LOW};
use drive_remote::conversion::{Lent, Piece};
use drive_remote::http::Native;
use drive_remote::RemoteStore;
use serde_json::{json, Value};

use crate::daemon::Daemon;
use crate::player::Player;

/// Pieces of about two seconds that lie ready, so that a slow answer or a
/// busy server is not heard.
const AHEAD: usize = 12;
/// After it ran dry it goes on with so many, and not with each one as it
/// comes: one longer wait instead of many short ones.
const GATHER: usize = 3;

/// Passes the pieces on in their order.
fn pour(
    from: &Receiver<Vec<u8>>,
    mut to: impl FnMut(&[u8]) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let mut begun = false;
    loop {
        let first = match from.try_recv() {
            Ok(piece) => {
                to(&piece)?;
                begun = true;
                continue;
            }
            Err(TryRecvError::Disconnected) => return Ok(()),
            Err(TryRecvError::Empty) => from.recv(),
        };
        let Ok(first) = first else { return Ok(()) };
        let mut held = vec![first];
        while begun && held.len() < GATHER {
            let Ok(piece) = from.recv() else { break };
            held.push(piece);
        }
        held.iter().try_for_each(|p| to(p))?;
        begun = true;
    }
}

struct Serving {
    remote: RemoteStore,
    lent: Lent,
    token: String,
    runs: AtomicU64,
    stop: Arc<AtomicBool>,
}

impl Serving {
    /// Answers `GET /token/milliseconds` with the video from there on. Its
    /// length is not known, so the end of the connection is the end.
    fn answer(&self, mut conn: TcpStream) -> std::io::Result<()> {
        conn.set_read_timeout(Some(Duration::from_secs(10)))?;
        let mut from = BufReader::new(conn.try_clone()?);
        let mut first = String::new();
        from.read_line(&mut first)?;
        let path = first.split(' ').nth(1).unwrap_or("").trim_matches('/');
        let place = path.split_once('/').filter(|(t, _)| *t == self.token);
        let Some(at) = place.and_then(|(_, at)| at.parse::<u64>().ok()) else {
            return conn.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
        };
        let mut line = String::new();
        while from.read_line(&mut line)? > 2 {
            line.clear();
        }
        let run = self.runs.fetch_add(1, Ordering::Relaxed) + 1;
        conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n")?;
        let (give, take) = sync_channel(AHEAD);
        std::thread::scope(|s| {
            s.spawn(move || {
                let mut piece = 0;
                // A later run is another place that the person chose.
                while !self.stop.load(Ordering::Relaxed) && self.runs.load(Ordering::Relaxed) == run
                {
                    match self.remote.converted(&self.lent, run, piece, at) {
                        Ok(Piece::Ready(b)) => {
                            if give.send(b).is_err() {
                                break;
                            }
                            piece += 1;
                        }
                        Ok(Piece::Later) => {}
                        Ok(Piece::Over) | Err(_) => break,
                    }
                }
            });
            // The end of this one ends the other, which waits for room.
            let take = take;
            pour(&take, |piece| conn.write_all(piece))
        })
    }
}

impl Daemon {
    /// Whether the server has a converter now.
    pub fn convertible(&self, path: Option<&str>) -> Result<Value, String> {
        let vault = self.last()?.state.vault();
        let key = self.device_remote()?.converter(vault);
        let mut out = json!({ "convertible": key.map_err(|e| e.message)?.is_some() });
        if let Some(path) = path {
            out["copies"] = self.copies(path)?;
        }
        Ok(out)
    }

    /// Which smaller copies of a video are there, by their lines.
    fn copies(&self, path: &str) -> Result<Value, String> {
        let (vault, version) = self.reading(|s, _| {
            let id = s.resolve(path).map_err(|e| e.message)?;
            let version = s.catalog.nodes[&id].current_version().cloned();
            Ok((
                s.state.vault(),
                version.ok_or("the file has no current version")?,
            ))
        })?;
        let mut out = json!({});
        for (lines, role) in [("720", PROXY), ("360", PROXY_LOW)] {
            let records = self
                .device_remote()?
                .sidecars(vault, version.version_id, Some(role))
                .map_err(|e| e.message)?;
            let copy = self.last()?.proxy(&records, &version, role);
            out[lines] = json!(match copy {
                Some((index, _)) if !index.pieces.is_empty() => "ready",
                // The original is small enough.
                Some(_) => "not-needed",
                None => "none",
            });
        }
        Ok(out)
    }

    /// Lets the server convert the current version of a file, for a person
    /// who agreed to that, with at most so many lines.
    pub fn play_converted(self: &Arc<Self>, path: &str, lines: u64) -> Result<Value, String> {
        let s = self.last()?;
        let id = s.resolve(path).map_err(|e| e.message)?;
        let version = s.catalog.nodes[&id].current_version().cloned();
        let version = version.ok_or("the file has no current version")?;
        self.stop_playing();
        // What takes the video back has to work after a lock too, which ends
        // the connections of the rest.
        let last = self.remote_over(Arc::new(Native::default()))?;
        let remote = self.device_remote()?;
        let (lent, facts) = remote.lend(&s, &version, lines).map_err(|e| e.message)?;
        drop(s);
        let served = (|| {
            let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
            listener.set_nonblocking(true).map_err(|e| e.to_string())?;
            let port = listener.local_addr().map_err(|e| e.to_string())?.port();
            let token = Id::random().hex();
            let url = format!("http://127.0.0.1:{port}/{token}");
            let stop = Arc::<AtomicBool>::default();
            // In this order a lock that comes now still stops it.
            let mut player = self.player.lock().expect("player");
            self.last()?;
            *player = Some(Player {
                token: token.clone(),
                stop: stop.clone(),
                url: url.clone(),
            });
            Ok::<_, String>((listener, token, url, stop))
        })();
        let (listener, token, url, stop) = match served {
            Ok(s) => s,
            Err(e) => {
                let _ = last.take_back(&lent);
                return Err(e);
            }
        };
        let serving = Arc::new(Serving {
            remote,
            lent,
            token,
            runs: AtomicU64::new(0),
            stop,
        });
        std::thread::spawn(move || {
            while !serving.stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((conn, _)) => {
                        let serving = serving.clone();
                        std::thread::spawn(move || {
                            if conn.set_nonblocking(false).is_ok()
                                && drive_system::near::is_mine(&conn)
                            {
                                let _ = serving.answer(conn);
                            }
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => break,
                }
            }
            let _ = last.take_back(&serving.lent);
        });
        Ok(json!({
            "playing": "server", "url": url, "width": facts.width, "height": facts.height,
            "seconds": facts.milliseconds as f64 / 1000., "rate": facts.rate as f64 / 1000.,
            "sound": facts.content_type.contains("mp4a"),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_ran_dry_goes_on_with_some_in_hand() {
        let (give, take) = sync_channel(AHEAD);
        let (tell, told) = std::sync::mpsc::channel();
        let pours = std::thread::spawn(move || {
            pour(&take, |p| {
                tell.send(p[0]).unwrap();
                Ok(())
            })
        });
        let soon = Duration::from_secs(5);
        let quiet = Duration::from_millis(100);
        // The first one shows at once.
        give.send(vec![0]).unwrap();
        assert_eq!(told.recv_timeout(soon), Ok(0));
        std::thread::sleep(quiet);
        for n in 1..3 {
            give.send(vec![n]).unwrap();
            assert!(told.recv_timeout(quiet).is_err());
        }
        give.send(vec![3]).unwrap();
        for n in 1..4 {
            assert_eq!(told.recv_timeout(soon), Ok(n));
        }
        // The last ones come also when they are few.
        std::thread::sleep(quiet);
        give.send(vec![4]).unwrap();
        drop(give);
        assert_eq!(told.recv_timeout(soon), Ok(4));
        pours.join().unwrap().unwrap();
    }
}
