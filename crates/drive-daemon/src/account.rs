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
        return Err(v["error_description"]
            .as_str()
            .or(v["error"].as_str())
            .map_or(format!("status {}", r.status), str::to_string));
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
    write_private(
        &session_file(paths),
        &serde_json::to_vec(&s).expect("a session"),
    )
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
        let d = fetch(
            &http,
            &format!(
                "{}/.well-known/openid-configuration",
                issuer.trim_end_matches('/')
            ),
            None,
        )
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
                keep(&me.paths, session.clone(), &answer, now())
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
        let kept: Option<Session> = std::fs::read(session_file(&self.paths))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        json!({
            "signedIn": kept.as_ref().is_some_and(|k| k.expires_at > now() || k.refresh_token.is_some()),
            "service": kept.map(|k| k.service),
            "waiting": s.waiting, "error": s.error,
        })
    }

    pub fn sign_out(&self) -> Result<Value, String> {
        for f in [session_file(&self.paths), token_file(&self.paths)] {
            match std::fs::remove_file(&f) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("{}: {e}", f.display()))
                }
                _ => {}
            }
        }
        self.drop_session();
        Ok(json!({ "signedIn": false }))
    }

    /// Replaces the token before it ends. An unreachable provider is asked
    /// again later; a refused refresh token ends the session.
    pub fn renew_account(&self) {
        let Some(s) = std::fs::read(session_file(&self.paths))
            .ok()
            .and_then(|b| serde_json::from_slice::<Session>(&b).ok())
        else {
            return;
        };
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
                if let Err(e) = keep(&self.paths, s, &a, now()) {
                    eprintln!("account: {e}");
                }
                // Open sessions and running transfers go on with it.
                self.use_token();
            }
            Err(e) if e == "invalid_grant" => {
                let _ = self.sign_out();
                *self.sign_in_state() = SignIn {
                    waiting: false,
                    error: Some("the account session ended; sign in again".into()),
                };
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
