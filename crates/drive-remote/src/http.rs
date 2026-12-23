//! The transport under [`crate::RemoteStore`]: one blocking HTTP exchange,
//! the clock and a pause. Native clients use [`Native`]; the browser build
//! gives its own, which runs in a dedicated worker.

use std::time::Duration;

/// One request. `limit` bounds the answer body in bytes.
pub struct Request<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub headers: &'a [(&'a str, String)],
    pub body: &'a [u8],
    pub limit: usize,
}

/// An answer with any status. Its body has at most `limit` bytes.
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

/// A failure means that no whole answer arrived; the outcome is unknown.
pub trait Http: Send + Sync {
    fn send(&self, request: &Request) -> Result<Response, String>;
    /// Seconds since the Unix epoch, with a fraction.
    fn now(&self) -> f64;
    fn sleep(&self, time: Duration);
}

/// Paces and counts the bytes of a [`Native`] transport, and can end its
/// exchanges.
pub trait Meter: Send + Sync {
    /// Waits until `bytes` more may move, sent when `up`. False ends the
    /// exchange.
    fn pass(&self, up: bool, bytes: usize) -> bool;
    /// Pauses between attempts end early when this is true.
    fn stopped(&self) -> bool;
    /// The status of an answer, or none when no answer came.
    fn answered(&self, status: Option<u16>);
}

/// The bytes that pass a meter at once.
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
const PIECE: usize = 16 * 1024;

/// The transport of a native client.
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub struct Native {
    agent: ureq::Agent,
    meter: Option<std::sync::Arc<dyn Meter>>,
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
impl Native {
    pub fn metered(meter: std::sync::Arc<dyn Meter>) -> Self {
        Self {
            meter: Some(meter),
            ..Self::default()
        }
    }
}

/// A body that asks the meter before each piece.
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
struct Metered<'a, R> {
    inner: R,
    up: bool,
    meter: Option<&'a dyn Meter>,
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
impl<R: std::io::Read> std::io::Read for Metered<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let Some(m) = self.meter else {
            return self.inner.read(buf);
        };
        let most = buf.len().min(PIECE);
        let n = self.inner.read(&mut buf[..most])?;
        if n > 0 && !m.pass(self.up, n) {
            return Err(std::io::Error::other("the transfer was stopped"));
        }
        Ok(n)
    }
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
impl Default for Native {
    fn default() -> Self {
        Self {
            agent: ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(10))
                .timeout_read(Duration::from_secs(120))
                // A redirect would send the account session elsewhere.
                .redirects(0)
                .build(),
            meter: None,
        }
    }
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
impl Http for Native {
    fn send(&self, r: &Request) -> Result<Response, String> {
        use std::io::Read;
        let mut req = self.agent.request(r.method, r.url);
        for (k, v) in r.headers {
            req = req.set(k, v);
        }
        let meter = self.meter.as_deref();
        if meter.is_some_and(|m| m.stopped()) {
            return Err("the transfer was stopped".into());
        }
        let result = if r.method == "GET" {
            req.call()
        } else if meter.is_some() {
            // With its length named, the body is not sent in chunks.
            req.set("content-length", &r.body.len().to_string())
                .send(Metered {
                    inner: r.body,
                    up: true,
                    meter,
                })
        } else {
            req.send_bytes(r.body)
        };
        let resp = match result {
            Ok(resp) | Err(ureq::Error::Status(_, resp)) => resp,
            Err(ureq::Error::Transport(t)) => {
                if let Some(m) = meter {
                    m.answered(None);
                }
                return Err(t.to_string());
            }
        };
        let status = resp.status();
        if let Some(m) = meter {
            m.answered(Some(status));
        }
        let mut body = Vec::new();
        let reader = Metered {
            inner: resp.into_reader(),
            up: false,
            meter,
        };
        reader
            .take(r.limit as u64 + 1)
            .read_to_end(&mut body)
            .map_err(|e| format!("the answer broke off: {e}"))?;
        if body.len() > r.limit {
            return Err("the answer is larger than its limit".into());
        }
        Ok(Response { status, body })
    }

    fn now(&self) -> f64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |t| t.as_secs_f64())
    }

    fn sleep(&self, time: Duration) {
        let Some(m) = &self.meter else {
            return std::thread::sleep(time);
        };
        let end = std::time::Instant::now() + time;
        while !m.stopped() {
            let left = end.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return;
            }
            std::thread::sleep(left.min(Duration::from_millis(50)));
        }
    }
}
