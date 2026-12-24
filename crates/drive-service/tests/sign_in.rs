//! Sign-in of both clients (AccessControl): the web session in a cookie
//! that needs its CSRF proof and ends, and the desktop through the system
//! browser with PKCE, a loopback redirect and rotating refresh tokens.
//! Needs DRIVE_TEST_DATABASE_URL; see `common`.

mod common;

use std::fs;
use std::time::{Duration, Instant};

use common::*;
use serde_json::Value;

/// One GET without following redirects: status, location and cookies.
fn get(url: &str, cookie: &str, csrf: Option<&str>) -> (u16, String, Vec<String>, String) {
    let agent = ureq::AgentBuilder::new().redirects(0).build();
    let mut r = agent.get(url).set("cookie", cookie);
    if let Some(c) = csrf {
        r = r.set("drive-csrf", c);
    }
    let r = match r.call() {
        Ok(r) | Err(ureq::Error::Status(_, r)) => r,
        Err(e) => panic!("{e}"),
    };
    let cookies = r.all("set-cookie").iter().map(|c| c.to_string()).collect();
    (
        r.status(),
        r.header("location").unwrap_or("").to_string(),
        cookies,
        r.into_string().unwrap_or_default(),
    )
}

fn pair(cookie: &str) -> String {
    cookie.split(';').next().unwrap().to_string()
}

#[test]
fn a_web_session_is_a_strict_cookie_with_a_proof() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("index.html"), "<!doctype html>").unwrap();
    let web = format!(
        "web_idle_seconds = 3\n\n[web]\nroot = \"{}\"\npublic_url = \"{{url}}\"\nclient_id = \"drive-web\"\nclient_secret = \"web secret\"\n",
        root.path().display()
    );
    let Some(w) = World::configured("", &web) else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let u = &w.service.url;
    assert_eq!(get(&format!("{u}/auth/session"), "", None).0, 401);

    let (status, to, cookies, _) = get(&format!("{u}/auth/sign-in"), "", None);
    assert_eq!(status, 303);
    let flow = pair(&cookies[0]);
    let (_, back, _, _) = get(&to, "", None);
    assert!(back.starts_with(&format!("{u}/auth/callback?")), "{back}");
    // Another browser cannot finish the sign-in, as in a login CSRF.
    let (_, to, cookies, _) = get(&back, "drive_sign_in=other", None);
    assert_eq!(to, "/?signin=mismatch");
    assert!(cookies.is_empty());
    let (_, to, cookies, _) = get(&back, &flow, None);
    assert_eq!(to, "/");
    let set = cookies
        .iter()
        .find(|c| c.starts_with("drive_session="))
        .unwrap();
    assert!(
        set.contains("HttpOnly") && set.contains("SameSite=Strict"),
        "{set}"
    );
    let session = pair(set);
    // The code and the flow work once.
    assert_eq!(get(&back, &flow, None).1, "/?signin=expired");

    let (status, _, _, body) = get(&format!("{u}/auth/session"), &session, None);
    assert_eq!(status, 200);
    let csrf = serde_json::from_str::<Value>(&body).unwrap()["csrf"]
        .as_str()
        .unwrap()
        .to_string();
    // The cookie alone does nothing; with the proof it is the account. The
    // vault does not exist, so an authenticated request finds nothing.
    let head = format!("{u}/v1/vaults/{}/head", "0".repeat(32));
    let create = |csrf: Option<&str>| {
        let mut r = ureq::post(&format!("{u}/v1/vaults")).set("cookie", &session);
        if let Some(c) = csrf {
            r = r.set("drive-csrf", c);
        }
        match r.send_string("{}") {
            Err(ureq::Error::Status(s, _)) => s,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(create(None), 401);
    assert_eq!(create(Some(&"0".repeat(64))), 401);
    assert_eq!(create(Some(&csrf)), 400, "signed in; the body is empty");
    let _ = head;

    // The database holds no usable session, and an idle one ends.
    let kept: Vec<Vec<u8>> = w._rt.block_on(async {
        let pool = sqlx::PgPool::connect(&w.db).await.unwrap();
        sqlx::query_scalar("SELECT digest FROM web_sessions")
            .fetch_all(&pool)
            .await
            .unwrap()
    });
    assert_eq!(kept.len(), 1);
    assert!(!session.as_bytes().windows(32).any(|x| x == kept[0]));
    std::thread::sleep(Duration::from_millis(3500));
    assert_eq!(create(Some(&csrf)), 401, "an idle session ends");

    // Signing out ends a session at the service.
    let (_, to, cookies, _) = get(&format!("{u}/auth/sign-in"), "", None);
    let (_, back, _, _) = get(&to, "", None);
    let (_, _, cookies2, _) = get(&back, &pair(&cookies[0]), None);
    let session = pair(
        cookies2
            .iter()
            .find(|c| c.starts_with("drive_session="))
            .unwrap(),
    );
    let (_, _, _, body) = get(&format!("{u}/auth/session"), &session, None);
    let csrf = serde_json::from_str::<Value>(&body).unwrap()["csrf"]
        .as_str()
        .unwrap()
        .to_string();
    ureq::post(&format!("{u}/auth/sign-out"))
        .set("cookie", &session)
        .set("drive-csrf", &csrf)
        .call()
        .unwrap();
    assert_eq!(get(&format!("{u}/auth/session"), &session, None).0, 401);
}

#[test]
fn the_desktop_signs_in_through_the_browser_and_renews() {
    let Some(w) = World::new() else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let bin = workspace_bin("drive-daemon", "drive");
    let home = w.dir.path().join("device");
    let pass = w.dir.path().join("pass");
    fs::write(&pass, "sign-in passphrase\n").unwrap();
    let d = DaemonProc::spawn(&bin, &home, "");
    let account = || d.cli(&["status"]).1["account"].clone();
    assert_eq!(account()["signedIn"], false);

    let paths = drive_daemon::paths::Paths {
        state: home.join("state"),
        runtime: home.join("run"),
    };
    let r = drive_daemon::ipc::call(
        &paths,
        serde_json::json!({"op": "sign-in", "service": w.service.url}),
    )
    .unwrap();
    let url = r["url"].as_str().unwrap();
    assert_eq!(account()["waiting"], true);
    // A stray request to the loopback port does not end the wait.
    let (_, back, _, _) = get(url, "", None);
    assert!(back.starts_with("http://127.0.0.1:"), "{back}");
    let forged = back.split("code=").next().unwrap().to_string() + "code=x&state=wrong";
    assert_eq!(get(&forged, "", None).0, 400);
    let (status, _, _, page) = get(&back, "", None);
    assert_eq!(status, 200);
    assert!(page.contains("You are signed in"));
    let end = Instant::now() + Duration::from_secs(10);
    while account()["signedIn"] != true {
        assert!(Instant::now() < end, "{}", account());
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(account()["error"].is_null());

    // The session is private to the user, and works without a token file.
    use std::os::unix::fs::PermissionsExt;
    let file = home.join("state/account.token");
    assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o077, 0);
    let kit = w.dir.path().join("kit").display().to_string();
    let (code, r) = d.cli(&[
        "create-vault",
        "--service",
        &w.service.url,
        "--passphrase-file",
        &pass.display().to_string(),
        "--kit-out",
        &kit,
        "--label",
        "desktop",
    ]);
    assert_eq!(code, 0, "{r}");
    assert_eq!(d.cli(&["mkdir", "/One"]).0, 0);

    // The first token lasts a minute, so the daemon replaces it at once and
    // goes on; the refresh token changes with it.
    let kept = |k: &str| -> Value {
        serde_json::from_slice::<Value>(&fs::read(home.join("state/account.json")).unwrap())
            .unwrap()[k]
            .clone()
    };
    let end = Instant::now() + Duration::from_secs(20);
    while kept("expiresAt").as_u64().unwrap() < clock() + 600 {
        assert!(Instant::now() < end, "the token was not renewed");
        std::thread::sleep(Duration::from_millis(200));
    }
    let end = Instant::now() + Duration::from_secs(10);
    while d.cli(&["mkdir", "/Two"]).0 != 0 {
        assert!(Instant::now() < end, "the renewed session does not work");
        std::thread::sleep(Duration::from_millis(300));
    }

    // Signed out: the provider takes the refresh token back, the service is
    // out of reach, the vault stays unlocked.
    let (token, client) = (kept("refreshToken"), kept("clientId"));
    let (code, r) = d.cli(&["sign-out"]);
    assert_eq!((code, &r["revoked"]), (0, &Value::Bool(true)), "{r}");
    let again = ureq::post(&format!("{}/token", w.idp.issuer)).send_form(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", token.as_str().unwrap()),
        ("client_id", client.as_str().unwrap()),
    ]);
    assert!(matches!(again, Err(ureq::Error::Status(400, _))));
    assert!(!file.exists());
    assert_ne!(d.cli(&["mkdir", "/Three"]).0, 0);
    assert_eq!(d.cli(&["status"]).1["locked"], false);
}

/// A daemon with an account session that is written as given.
fn with_session(session: Value) -> (tempfile::TempDir, DaemonProc) {
    use std::os::unix::fs::DirBuilderExt;
    let bin = workspace_bin("drive-daemon", "drive");
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("device");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(home.join("state"))
        .unwrap();
    fs::write(home.join("state/account.json"), session.to_string()).unwrap();
    fs::write(home.join("state/account.token"), "a token").unwrap();
    let d = DaemonProc::spawn(&bin, &home, "");
    (dir, d)
}

fn session(endpoint: &str) -> Value {
    serde_json::json!({
        "service": endpoint, "tokenEndpoint": format!("{endpoint}/token"),
        "clientId": "drive-desktop", "audience": "a", "refreshToken": "r",
        "expiresAt": clock() + 3600,
    })
}

const DAY: u64 = 86400;

#[test]
fn a_desktop_session_ends_ninety_days_after_the_sign_in() {
    // A session of an older version counts from the upgrade.
    let (dir, d) = with_session(session("http://127.0.0.1:9"));
    let file = dir.path().join("device/state/account.json");
    let read = || -> Value { serde_json::from_slice(&fs::read(&file).unwrap()).unwrap() };
    let at = read()["signedInAt"].as_u64().unwrap();
    assert!(clock().abs_diff(at) < 60);
    let account = d.cli(&["status"]).1["account"].clone();
    assert_eq!(account["signedIn"], true);
    assert_eq!(account["endsAt"], at + 90 * DAY);

    // Just before the end it goes on; after it, it is over, although the
    // token itself would still be good.
    let mut s = read();
    s["signedInAt"] = (clock() - 90 * DAY + 3600).into();
    s["revocationEndpoint"] = "".into();
    fs::write(&file, s.to_string()).unwrap();
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(d.cli(&["status"]).1["account"]["signedIn"], true);
    s["signedInAt"] = (clock() - 90 * DAY - 1).into();
    fs::write(&file, s.to_string()).unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while file.exists() {
        assert!(Instant::now() < end, "the session did not end");
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_millis(300));
    let account = d.cli(&["status"]).1["account"].clone();
    assert_eq!(account["signedIn"], false);
    assert!(account["error"].as_str().unwrap().contains("sign in again"));
    assert!(!dir.path().join("device/state/account.token").exists());
}

#[test]
fn a_sign_out_does_not_wait_for_a_silent_provider() {
    // It accepts connections and never answers.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}", silent.local_addr().unwrap());
    for endpoint in [Some(format!("{at}/revoke")), None] {
        let mut s = session(&at);
        if let Some(e) = endpoint {
            s["revocationEndpoint"] = e.into();
        }
        let (dir, d) = with_session(s);
        let start = Instant::now();
        let (code, r) = d.cli(&["sign-out"]);
        assert_eq!((code, &r["revoked"]), (0, &Value::Bool(false)), "{r}");
        assert!(start.elapsed() < Duration::from_secs(8));
        assert!(!dir.path().join("device/state/account.json").exists());
        assert!(!dir.path().join("device/state/account.token").exists());
    }
}
