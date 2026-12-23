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

/// The transport of a native client.
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub struct Native {
    agent: ureq::Agent,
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
        let result = if r.method == "GET" {
            req.call()
        } else {
            req.send_bytes(r.body)
        };
        let resp = match result {
            Ok(resp) | Err(ureq::Error::Status(_, resp)) => resp,
            Err(ureq::Error::Transport(t)) => return Err(t.to_string()),
        };
        let status = resp.status();
        let mut body = Vec::new();
        resp.into_reader()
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
        std::thread::sleep(time);
    }
}
