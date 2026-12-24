//! The account session of this computer: a sign-in through the system
//! browser with the authorization code flow, PKCE and a loopback redirect.
//! The session identifies an account and never unlocks a vault. Its files
//! are readable by the user only; the refresh token is replaced each time
//! it is used.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use drive_remote::http::{Http, Native, Request};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Digest;

use crate::daemon::Daemon;
use crate::paths::{write_private, Paths};

/// How long a sign-in in the browser may take.
const WAIT: Duration = Duration::from_secs(600);
/// A token is replaced when it ends within this time.
const EARLY: u64 = 120;
/// A session ends this long after its sign-in, in seconds
/// (AccessControl.desktopRefreshDays).
const LIFETIME: u64 = 90 * 86400;
/// How long a sign-out waits for the identity provider.
const REVOKE_WAIT: Duration = Duration::from_secs(4);

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Session {
    service: String,
    token_endpoint: String,
    client_id: String,
    audience: String,
    refresh_token: Option<String>,
    /// Unix seconds.
    expires_at: u64,
    /// When the person signed in. Sessions of older versions have none and
    /// count from the first start of a version that asks.
    #[serde(default)]
    signed_in_at: Option<u64>,
    /// Where the provider revokes tokens; empty when it names no such
    /// address, and none when an older version did not ask.
    #[serde(default)]
    revocation_endpoint: Option<String>,
}

impl Session {
    fn read(paths: &Paths) -> Option<Self> {
        let b = std::fs::read(session_file(paths)).ok()?;
        serde_json::from_slice(&b).ok()
    }

    fn write(&self, paths: &Paths) -> Result<(), String> {
        write_private(
            &session_file(paths),
            &serde_json::to_vec(self).expect("a session"),
        )
    }

    fn ends_at(&self) -> Option<u64> {
        self.signed_in_at.map(|t| t + LIFETIME)
    }

    fn over(&self, now: u64) -> bool {
        self.ends_at().is_some_and(|t| t <= now)
    }
}

/// How the last sign-in of this process went.
#[derive(Clone, Default)]
pub struct SignIn {
    pub waiting: bool,
    pub error: Option<String>,
}

fn session_file(paths: &Paths) -> std::path::PathBuf {
    paths.state.join("account.json")
}

/// The file with the current token, which every request reads.
pub fn token_file(paths: &Paths) -> std::path::PathBuf {
    paths.state.join("account.token")
}

fn random() -> String {
    // 64 characters of hex: a verifier has 43 to 128.
    drive_archive::Id::random().hex() + &drive_archive::Id::random().hex()
}

/// Base64 for addresses, without padding.
fn url64(bytes: &[u8]) -> String {
    drive_protocol::b64::encode(bytes)
        .replace('+', "-")
        .replace('/', "_")
        .trim_end_matches('=')
        .to_string()
}

fn escape(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%')
            .then(|| s.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            None => {
                out.push(if b[i] == b'+' { b' ' } else { b[i] });
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn form(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(k, v)| format!("{k}={}", escape(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn fetch(http: &Native, url: &str, body: Option<&str>) -> Result<Value, String> {
    let head = [(
        "content-type",
        "application/x-www-form-urlencoded".to_string(),
    )];
    let r = http.send(&Request {
        method: if body.is_some() { "POST" } else { "GET" },
        url,
        headers: if body.is_some() { &head } else { &[] },
        body: body.unwrap_or("").as_bytes(),
        limit: 1 << 20,
    })?;
    let v: Value = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
    if r.status != 200 {
        // The code comes first: `renew` ends the session on it.
        return Err(
            match (v["error"].as_str(), v["error_description"].as_str()) {
                (Some(code), Some(text)) => format!("{code}: {text}"),
                (Some(one), None) | (None, Some(one)) => one.to_string(),
                (None, None) => format!("status {}", r.status),
            },
        );
    }
    Ok(v)
}

/// The claims of a token, unverified: the service verifies it. They only
/// say which token is meant for the service and when it ends.
fn claims(token: &str) -> Value {
    token
        .split('.')
        .nth(1)
        .map(|p| p.replace('-', "+").replace('_', "/"))
        .map(|p| format!("{p}{}", "=".repeat((4 - p.len() % 4) % 4)))
        .and_then(|p| drive_protocol::b64::decode(&p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null)
}

/// Gives the session of an older version its time of sign-in.
pub(crate) fn upgrade(paths: &Paths) -> Result<(), String> {
    match Session::read(paths) {
        Some(mut s) if s.signed_in_at.is_none() => {
            s.signed_in_at = Some(now());
            s.write(paths)
        }
        _ => Ok(()),
    }
}

/// The service's identity provider, as its discovery document says.
fn discover(http: &Native, issuer: &str) -> Result<Value, String> {
    let issuer = issuer.trim_end_matches('/');
    fetch(
        http,
        &format!("{issuer}/.well-known/openid-configuration"),
        None,
    )
}

/// Ends the refresh token at the provider, when it has an address for
/// that. The local sign-out never depends on it: it stops waiting soon.
fn revoke(s: Session) -> bool {
    let Some(token) = s.refresh_token.clone() else {
        return false;
    };
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let http = Native::default();
        let r = (|| {
            let at = match s.revocation_endpoint {
                Some(at) => at,
                None => {
                    let c = fetch(&http, &format!("{}/v1/client-config", s.service), None)?;
                    let issuer = c["issuer"].as_str().ok_or("no identity provider")?;
                    let d = discover(&http, issuer)?;
                    d["revocation_endpoint"].as_str().unwrap_or("").to_string()
                }
            };
            if at.is_empty() {
                return Ok(false);
            }
            let fields = [
                ("token", token.as_str()),
                ("token_type_hint", "refresh_token"),
                ("client_id", s.client_id.as_str()),
            ];
            fetch(&http, &at, Some(&form(&fields))).map(|_| true)
        })();
        if let Err(e) = &r {
            let e: &String = e;
            eprintln!("account: the provider did not revoke the session: {e}");
        }
        let _ = tell.send(r.unwrap_or(false));
    });
    told.recv_timeout(REVOKE_WAIT).unwrap_or(false)
}

/// Keeps the tokens of an answer.
fn keep(paths: &Paths, mut s: Session, answer: &Value, now: u64) -> Result<(), String> {
    let fits = |t: &&str| {
        let aud = &claims(t)["aud"];
        aud == s.audience.as_str()
            || aud
                .as_array()
                .is_some_and(|a| a.iter().any(|x| x == s.audience.as_str()))
    };
    let token = [&answer["access_token"], &answer["id_token"]]
        .into_iter()
        .filter_map(|t| t.as_str())
        .find(fits)
        .ok_or("the identity provider gave no session for this service")?;
    s.expires_at = claims(token)["exp"]
        .as_u64()
        .unwrap_or(now + answer["expires_in"].as_u64().unwrap_or(300));
    if let Some(r) = answer["refresh_token"].as_str() {
        s.refresh_token = Some(r.to_string());
    }
    write_private(&token_file(paths), token.as_bytes())?;
    s.write(paths)
}

impl Daemon {
    /// Starts a sign-in and returns the address to open in the system
    /// browser. The daemon waits for the redirect beside other work.
    pub fn sign_in(self: &Arc<Self>, service: &str) -> Result<Value, String> {
        let service = service.trim_end_matches('/').to_string();
        let http = Native::default();
        let c = fetch(&http, &format!("{service}/v1/client-config"), None)
            .map_err(|e| format!("the service does not answer: {e}"))?;
        let text = |v: &Value, k: &str| v[k].as_str().map(str::to_string);
        let issuer = text(&c, "issuer").ok_or("the service names no identity provider")?;
        let audience = text(&c, "audience").ok_or("the service names no audience")?;
        let client = text(&c, "desktopClientId")
            .ok_or("this service has no sign-in for the desktop configured")?;
        let d = discover(&http, &issuer)
            .map_err(|e| format!("the identity provider does not answer: {e}"))?;
        let authorize =
            text(&d, "authorization_endpoint").ok_or("the identity provider is incomplete")?;
        let token_endpoint =
            text(&d, "token_endpoint").ok_or("the identity provider is incomplete")?;

        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let redirect = format!("http://127.0.0.1:{port}/callback");
        let (state, verifier, nonce) = (random(), random(), random());
        let challenge = url64(&sha2::Sha256::digest(verifier.as_bytes()));
        let url = format!(
            "{authorize}?{}",
            form(&[
                ("response_type", "code"),
                ("client_id", &client),
                ("redirect_uri", &redirect),
                ("scope", "openid offline_access"),
                ("state", &state),
                ("nonce", &nonce),
                ("code_challenge", &challenge),
                ("code_challenge_method", "S256"),
            ])
        );
        *self.sign_in_state() = SignIn {
            waiting: true,
            error: None,
        };
        let me = self.clone();
        let session = Session {
            service,
            token_endpoint,
            client_id: client,
            audience,
            refresh_token: None,
            expires_at: 0,
            signed_in_at: None,
            revocation_endpoint: Some(text(&d, "revocation_endpoint").unwrap_or_default()),
        };
        std::thread::spawn(move || {
            let r = wait_for_code(&listener, &state).and_then(|code| {
                let answer = fetch(
                    &http,
                    &session.token_endpoint,
                    Some(&form(&[
                        ("grant_type", "authorization_code"),
                        ("code", &code),
                        ("redirect_uri", &redirect),
                        ("client_id", &session.client_id),
                        ("code_verifier", &verifier),
                    ])),
                )
                .map_err(|e| format!("the identity provider refused: {e}"))?;
                if let Some(id) = answer["id_token"].as_str() {
                    if claims(id)["nonce"].as_str() != Some(&nonce) {
                        return Err("the answer belongs to another sign-in".into());
                    }
                }
                let mut session = session.clone();
                session.signed_in_at = Some(now());
                keep(&me.paths, session, &answer, now())
            });
            *me.sign_in_state() = SignIn {
                waiting: false,
                error: r.as_ref().err().cloned(),
            };
            if r.is_ok() {
                me.drop_session();
            }
        });
        Ok(json!({ "url": url }))
    }

    /// Whether this computer has an account session, and how the last
    /// sign-in went.
    pub fn account(&self) -> Value {
        let s = self.sign_in_state().clone();
        let kept = Session::read(&self.paths);
        let valid =
            |k: &Session| !k.over(now()) && (k.expires_at > now() || k.refresh_token.is_some());
        json!({
            "signedIn": kept.as_ref().is_some_and(valid),
            "endsAt": kept.as_ref().and_then(Session::ends_at),
            "service": kept.map(|k| k.service),
            "waiting": s.waiting, "error": s.error,
        })
    }

    /// Removes the account session from this computer, then ends it at the
    /// identity provider as far as that answers.
    pub fn sign_out(&self) -> Result<Value, String> {
        let kept = Session::read(&self.paths);
        self.forget_account()?;
        Ok(json!({ "signedIn": false, "revoked": kept.is_some_and(revoke) }))
    }

    fn forget_account(&self) -> Result<(), String> {
        for f in [session_file(&self.paths), token_file(&self.paths)] {
            match std::fs::remove_file(&f) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("{}: {e}", f.display()))
                }
                _ => {}
            }
        }
        self.drop_session();
        Ok(())
    }

    fn session_ended(&self) {
        *self.sign_in_state() = SignIn {
            waiting: false,
            error: Some("the account session ended; sign in again".into()),
        };
    }

    /// Replaces the token before it ends. An unreachable provider is asked
    /// again later; a refused refresh token ends the session, and so does
    /// its age.
    pub fn renew_account(&self) {
        let Some(s) = Session::read(&self.paths) else {
            return;
        };
        if s.over(now()) {
            let _ = self.sign_out();
            return self.session_ended();
        }
        if s.expires_at > now() + EARLY {
            return;
        }
        let Some(refresh) = s.refresh_token.clone() else {
            return;
        };
        let http = Native::default();
        let answer = fetch(
            &http,
            &s.token_endpoint,
            Some(&form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", &refresh),
                ("client_id", &s.client_id),
            ])),
        );
        match answer {
            Ok(a) => {
                // A sign-out in the meantime stays one.
                let kept = Session::read(&self.paths).and_then(|k| k.refresh_token);
                if kept.as_deref() != Some(refresh.as_str()) {
                    return;
                }
                if let Err(e) = keep(&self.paths, s, &a, now()) {
                    eprintln!("account: {e}");
                }
                // Open sessions and running transfers go on with it.
                self.use_token();
            }
            Err(e) if e.split(':').next() == Some("invalid_grant") => {
                let _ = self.forget_account();
                self.session_ended();
            }
            Err(e) => eprintln!("account: the session was not renewed: {e}"),
        }
    }
}

fn now() -> u64 {
    drive_client::system_clock()
}

/// Takes the redirect of the browser. Other requests to the port get an
/// empty answer and do not end the wait.
fn wait_for_code(listener: &TcpListener, state: &str) -> Result<String, String> {
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let end = Instant::now() + WAIT;
    while Instant::now() < end {
        match listener.accept() {
            Ok((conn, _)) => {
                if let Some(r) = answer(conn, state) {
                    return r;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("the sign-in in the browser took too long".into())
}

fn answer(mut conn: TcpStream, state: &str) -> Option<Result<String, String>> {
    conn.set_nonblocking(false).ok()?;
    conn.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut line = String::new();
    BufReader::new(conn.try_clone().ok()?)
        .read_line(&mut line)
        .ok()?;
    let target = line.split_whitespace().nth(1)?;
    let mut reply = |status: &str, words: &str| {
        let page = format!("<!doctype html><meta charset=utf-8><title>Drive</title><p>{words}</p>");
        let _ = write!(
            conn,
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{page}",
            page.len()
        );
    };
    let Some(query) = target.strip_prefix("/callback?") else {
        reply("404 Not Found", "Nothing is here.");
        return None;
    };
    let get = |name: &str| {
        query
            .split('&')
            .filter_map(|p| p.split_once('='))
            .find(|(k, _)| *k == name)
            .map(|(_, v)| unescape(v))
    };
    if get("state").as_deref() != Some(state) {
        reply("400 Bad Request", "This answer belongs to another sign-in.");
        return None;
    }
    match get("code") {
        Some(code) => {
            reply(
                "200 OK",
                "You are signed in. You can close this page and go back to the drive.",
            );
            Some(Ok(code))
        }
        None => {
            reply(
                "200 OK",
                "The sign-in was refused. You can close this page.",
            );
            Some(Err(format!(
                "the sign-in was refused: {}",
                get("error").unwrap_or_default()
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_and_challenges() {
        assert_eq!(unescape(&escape("a b/ü+%")), "a b/ü+%");
        assert_eq!(unescape("50%"), "50%");
        // The example of RFC 7636, appendix B.
        let v = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            url64(&sha2::Sha256::digest(v.as_bytes())),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
}
