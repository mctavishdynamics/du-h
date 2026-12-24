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
    /// Where a refresh token is ended, when the provider has such a place.
    #[serde(default)]
    revocation_endpoint: Option<String>,
    /// When the person signed in. The session of an older version has none
    /// and counts from the first start of a version that asks.
    #[serde(default)]
    signed_in_at: Option<u64>,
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

/// Ends a refresh token at the provider, when it has an address for that.
/// The local sign-out never depends on it: it stops waiting soon.
fn revoke(s: Session) -> bool {
    let Some(token) = s.refresh_token else {
        return false;
    };
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let http = Native::default();
        let r = (|| {
            let at = match s.revocation_endpoint {
                Some(at) => at,
                // A version that did not ask for it kept the session.
                None => {
                    let c = fetch(&http, &format!("{}/v1/client-config", s.service), None)?;
                    let issuer = c["issuer"]
                        .as_str()
                        .ok_or("no identity provider".to_string())?;
                    let d = discover(&http, issuer)?;
                    let at = d["revocation_endpoint"].as_str();
                    at.ok_or("it has no address for that".to_string())?.into()
                }
            };
            let fields = [
                ("token", token.as_str()),
                ("token_type_hint", "refresh_token"),
                ("client_id", &s.client_id),
            ];
            fetch(&http, &at, Some(&form(&fields)))
        })();
        if let Err(e) = &r {
            eprintln!("account: the provider did not end the session: {e}");
        }
        let _ = tell.send(r.is_ok());
    });
    told.recv_timeout(Duration::from_secs(5)).unwrap_or(false)
}

/// What the identity provider says of itself.
fn discover(http: &Native, issuer: &str) -> Result<Value, Refusal> {
    let issuer = issuer.trim_end_matches('/');
    let url = format!("{issuer}/.well-known/openid-configuration");
    fetch(http, &url, None)
}

/// How the last sign-in of this process went.
#[derive(Clone, Default)]
pub struct SignIn {
    pub waiting: bool,
    pub error: Option<String>,
    /// The number of the newest sign-in: only that one reports here.
    turn: u64,
}

/// A refusal of the identity provider, or no answer.
struct Refusal {
    /// The code of OAuth, such as `invalid_grant`.
    code: Option<String>,
    text: String,
}

impl From<String> for Refusal {
    fn from(text: String) -> Self {
        Self { code: None, text }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

/// Names below `localhost` belong to this computer, such as the sign-in of
/// deploy/try.sh. Not every system keeps them from its name server, so what
/// the name leads to counts.
fn only_here(name: &str) -> bool {
    use std::net::ToSocketAddrs;
    (name, 0).to_socket_addrs().is_ok_and(|found| {
        let found: Vec<_> = found.collect();
        !found.is_empty() && found.iter().all(|a| a.ip().is_loopback())
    })
}

/// Refuses an address that would carry an account session in the clear.
/// Plain HTTP is good only inside this computer.
pub fn private_address(url: &str) -> Result<(), String> {
    let bad = |why: &str| Err(format!("{url} {why}"));
    if let Some(rest) = url.strip_prefix("https://") {
        return match rest.is_empty() || rest.starts_with('/') {
            true => bad("names no server"),
            false => Ok(()),
        };
    }
    let Some(rest) = url.strip_prefix("http://") else {
        return bad("is no address of a service; it starts with https://");
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let name = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    };
    let here = name == "localhost"
        || name
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
        || name.ends_with(".localhost") && only_here(name);
    if here && !host.contains('@') {
        Ok(())
    } else {
        bad("is not encrypted; use https://")
    }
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

fn fetch(http: &Native, url: &str, body: Option<&str>) -> Result<Value, Refusal> {
    let form = "application/x-www-form-urlencoded".to_string();
    let head = [("content-type", form)];
    let head: &[(&str, String)] = if body.is_some() { &head } else { &[] };
    send(http, url, head, body)
}

fn send(
    http: &Native,
    url: &str,
    headers: &[(&str, String)],
    body: Option<&str>,
) -> Result<Value, Refusal> {
    private_address(url)?;
    let r = http.send(&Request {
        method: if body.is_some() { "POST" } else { "GET" },
        url,
        headers,
        body: body.unwrap_or("").as_bytes(),
        limit: 1 << 20,
    })?;
    let v: Value = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
    if r.status != 200 {
        let text = |k: &str| v[k].as_str().map(str::to_string);
        return Err(Refusal {
            code: text("error"),
            text: text("error_description")
                .or(text("error"))
                .unwrap_or(format!("status {}", r.status)),
        });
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
    s.write(paths)
}

impl Daemon {
    /// Starts a sign-in and returns the address to open in the system
    /// browser. The daemon waits for the redirect beside other work.
    pub fn sign_in(self: &Arc<Self>, service: &str) -> Result<Value, String> {
        let service = service.trim_end_matches('/').to_string();
        private_address(&service)?;
        if let Some(used) = self.used_service() {
            if used.trim_end_matches('/') != service {
                return Err(format!(
                    "this computer uses {used}; set that vault aside first"
                ));
            }
        }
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

        private_address(&authorize)?;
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
        let turn = {
            let mut s = self.sign_in_state();
            *s = SignIn {
                waiting: true,
                error: None,
                turn: s.turn + 1,
            };
            s.turn
        };
        let me = self.clone();
        let session = Session {
            service,
            token_endpoint,
            client_id: client,
            audience,
            refresh_token: None,
            expires_at: 0,
            revocation_endpoint: text(&d, "revocation_endpoint"),
            signed_in_at: None,
        };
        std::thread::spawn(move || {
            let newest = || me.sign_in_state().turn == turn;
            let r = wait_for_code(&listener, &state, &newest).and_then(|code| {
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
                // A renewal of the former session does not write over this.
                let _one = me.renewing.lock().expect("renewing");
                let mut session = session.clone();
                session.signed_in_at = Some(now());
                keep(&me.paths, session, &answer, now())
            });
            {
                let mut s = me.sign_in_state();
                if s.turn == turn {
                    s.waiting = false;
                    s.error = r.as_ref().err().cloned();
                }
            }
            if r.is_ok() {
                me.signed_in();
            }
        });
        Ok(json!({ "url": url }))
    }

    /// Whether this computer has an account session, and how the last
    /// sign-in went.
    pub fn account(&self) -> Value {
        let s = self.sign_in_state().clone();
        let kept = self.kept_session();
        let valid =
            |k: &Session| !k.over(now()) && (k.expires_at > now() || k.refresh_token.is_some());
        json!({
            "signedIn": kept.as_ref().is_some_and(valid),
            // Unix seconds: then the person signs in again.
            "endsAt": kept.as_ref().and_then(Session::ends_at),
            "service": kept.map(|k| k.service),
            "waiting": s.waiting, "error": s.error,
        })
    }

    /// What the service of the account session says of itself: the build it
    /// runs, and how many vaults the account has. An older service says
    /// neither, and then both are absent.
    pub fn service_info(&self) -> Result<Value, String> {
        let s = self.kept_session().ok_or("nobody is signed in")?;
        let token = std::fs::read_to_string(token_file(&self.paths)).map_err(|e| e.to_string())?;
        let answer = send(
            &Native::default(),
            &format!("{}/v1/protocol", s.service),
            &[("authorization", format!("Bearer {}", token.trim()))],
            None,
        )
        .map_err(|e| format!("the service does not answer: {e}"))?;
        Ok(json!({
            "service": s.service, "build": answer["service"], "vaults": answer["vaults"],
        }))
    }

    /// Removes the account session from this computer, and ends it at the
    /// identity provider when that answers.
    pub fn sign_out(&self) -> Result<Value, String> {
        let kept = self.kept_session();
        self.end_session()?;
        let ended = kept.is_some_and(revoke);
        Ok(json!({ "signedIn": false, "endedAtProvider": ended }))
    }

    fn kept_session(&self) -> Option<Session> {
        Session::read(&self.paths)
    }

    fn end_session(&self) -> Result<(), String> {
        // A renewal that has its answer writes it before this or not at all.
        let one = self.sign_in_state();
        for f in [session_file(&self.paths), token_file(&self.paths)] {
            match std::fs::remove_file(&f) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("{}: {e}", f.display()))
                }
                _ => {}
            }
        }
        drop(one);
        self.drop_session();
        Ok(())
    }

    /// Replaces the token before it ends, beside the scheduler: transfers
    /// start and go on with the present one. An unreachable provider is asked
    /// again after a pause that grows; a refused refresh token ends the
    /// session, and so does its age.
    pub(crate) fn renew_in_time(self: &Arc<Self>) {
        let due = |me: &Self| {
            me.kept_session().filter(|s| {
                s.over(now()) || s.refresh_token.is_some() && s.expires_at <= now() + EARLY
            })
        };
        if self.renew_at.lock().expect("renewal").1 > Instant::now() || due(self).is_none() {
            return;
        }
        self.beside("account", move |me| {
            let _one = me.renewing.lock().expect("renewing");
            let Some(s) = due(me) else { return };
            let good = me.renew(s);
            let mut at = me.renew_at.lock().expect("renewal");
            *at = if good {
                (0, Instant::now())
            } else {
                let pause = Self::backoff().delay(at.0 + 2, None);
                (at.0 + 1, Instant::now() + pause)
            };
        });
    }

    /// The service refused the account session that open stores use. True
    /// when there is another one now.
    pub(crate) fn renew_refused(&self) -> bool {
        if let Some(p) = self.shares.parent() {
            // The account session is that of the whole computer.
            let used = self.token.lock().expect("token").clone();
            let newer = || {
                self.use_token();
                *self.token.lock().expect("token") != used
            };
            let good = newer() || p.renew_refused() && newer();
            if !good {
                *self.refused.lock().expect("refused") = Some(used);
            }
            return good;
        }
        let _one = self.renewing.lock().expect("renewing");
        let used = self.token.lock().expect("token").clone();
        // A script or an earlier refusal may have brought a new one.
        self.use_token();
        let good = *self.token.lock().expect("token") != used
            || self.kept_session().is_some_and(|s| self.renew(s));
        if !good {
            *self.refused.lock().expect("refused") = Some(used);
        }
        good
    }

    fn session_ended(&self) {
        let mut s = self.sign_in_state();
        if !s.waiting {
            s.error = Some("the account session ended; sign in again".into());
        }
    }

    fn renew(&self, s: Session) -> bool {
        if s.over(now()) {
            let _ = self.sign_out();
            self.session_ended();
            return false;
        }
        let Some(refresh) = s.refresh_token.clone() else {
            return false;
        };
        let answer = fetch(
            &Native::default(),
            &s.token_endpoint,
            Some(&form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", &refresh),
                ("client_id", &s.client_id),
            ])),
        );
        match answer {
            Ok(a) => {
                let kept = {
                    let _one = self.sign_in_state();
                    let there = self.kept_session().and_then(|k| k.refresh_token);
                    (there.as_ref() == Some(&refresh))
                        .then(|| keep(&self.paths, s.clone(), &a, now()))
                };
                let Some(kept) = kept else {
                    // The person signed out meanwhile, and that stays.
                    revoke(Session {
                        refresh_token: a["refresh_token"].as_str().map(str::to_string),
                        ..s
                    });
                    return false;
                };
                if let Err(e) = &kept {
                    eprintln!("account: {e}");
                }
                // Open sessions and running transfers go on with it.
                self.use_token();
                kept.is_ok()
            }
            Err(e) if e.code.as_deref() == Some("invalid_grant") => {
                eprintln!("account: the session ended: {e}");
                let _ = self.end_session();
                self.session_ended();
                false
            }
            Err(e) => {
                eprintln!("account: the session was not renewed: {e}");
                false
            }
        }
    }
}

fn now() -> u64 {
    drive_client::system_clock()
}

/// Takes the redirect of the browser. Other requests to the port get an
/// empty answer and do not end the wait.
fn wait_for_code(
    listener: &TcpListener,
    state: &str,
    newest: &dyn Fn() -> bool,
) -> Result<String, String> {
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let end = Instant::now() + WAIT;
    while Instant::now() < end {
        if !newest() {
            return Err("another sign-in replaced this one".into());
        }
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
    fn an_account_session_never_goes_out_in_the_clear() {
        for good in [
            "https://example.org",
            "http://127.0.0.1:1",
            "http://localhost:8080/x",
            "http://[::1]:9/",
        ] {
            private_address(good).unwrap();
        }
        for bad in [
            "http://example.org",
            "http://127.0.0.1.example.org",
            "http://127.0.0.1:1@example.org/",
            "http://localhost@example.org",
            "http://localhost.example.org",
            "http://example.org.localhost.invalid",
            "http://notlocalhost",
            "ftp://example.org",
            "example.org",
            "https://",
        ] {
            assert!(private_address(bad).is_err(), "{bad}");
        }
    }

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
