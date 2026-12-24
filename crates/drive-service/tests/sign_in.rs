//! Sign-in of both clients (AccessControl): the web session in a cookie
//! that needs its CSRF proof and ends, and the desktop through the system
//! browser with PKCE, a loopback redirect and rotating refresh tokens.
//! Needs DRIVE_TEST_DATABASE_URL; see `common`.

mod common;

use std::fs;
use std::sync::atomic::Ordering;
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
        skip("DRIVE_TEST_DATABASE_URL is not set");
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
        // The headers of a device, which the service checks with the body.
        let mut r = ureq::post(&format!("{u}/v1/vaults"))
            .set("cookie", &session)
            .set("drive-device", &"1".repeat(32))
            .set("drive-time", &clock().to_string())
            .set("drive-nonce", &"2".repeat(32))
            .set("drive-signature", &drive_protocol::b64::encode(&[0; 64]));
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
    // What does not exist is never the page of the client.
    for path in ["/v1/nothing", "/auth/nothing"] {
        let (status, _, _, body) = get(&format!("{u}{path}"), "", None);
        assert_eq!(status, 404, "{path}");
        assert!(body.contains("notFound"), "{path}: {body}");
    }
    assert_eq!(get(&format!("{u}/some/page"), "", None).0, 200);

    // Not every request writes when the session was used.
    w.sql("UPDATE web_sessions SET last_seen = now() + interval '1 hour'");
    let seen = || query(&w, "SELECT last_seen FROM web_sessions");
    let before = seen();
    for _ in 0..5 {
        assert_eq!(create(Some(&csrf)), 400);
    }
    assert_eq!(seen(), before);
    w.sql("UPDATE web_sessions SET last_seen = now()");

    // Three sign-ins began and two came back; the provider was asked for its
    // addresses once. More than a thousand never wait at a time.
    assert_eq!(get(&format!("{u}/auth/sign-in"), "", None).0, 303);
    assert_eq!(w.idp.asked[1].load(Ordering::SeqCst), 1);
    w.sql("INSERT INTO sign_ins SELECT int8send(n), '', '', now() + interval '1 minute' FROM generate_series(1, 1000) n");
    assert_eq!(get(&format!("{u}/auth/sign-in"), "", None).0, 429);
    w.sql("DELETE FROM sign_ins");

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
        skip("DRIVE_TEST_DATABASE_URL is not set");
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

    // The session of another service never replaces the one of this vault.
    let sign_in = |service: &str| {
        drive_daemon::ipc::call(
            &paths,
            serde_json::json!({"op": "sign-in", "service": service}),
        )
    };
    let before = fs::read(&file).unwrap();
    let other = sign_in("https://127.0.0.1:1").unwrap_err();
    assert!(other.contains("this computer uses"), "{other}");
    assert_eq!(fs::read(&file).unwrap(), before);

    // Of two sign-ins only the newer one counts, also when the older ends
    // after it.
    let first = sign_in(&w.service.url).unwrap();
    let second = sign_in(&w.service.url).unwrap();
    let (_, back, _, _) = get(second["url"].as_str().unwrap(), "", None);
    assert_eq!(get(&back, "", None).0, 200);
    let end = Instant::now() + Duration::from_secs(10);
    while account()["waiting"] == true {
        assert!(Instant::now() < end, "{}", account());
        std::thread::sleep(Duration::from_millis(50));
    }
    let (_, back, _, _) = get(first["url"].as_str().unwrap(), "", None);
    assert!(ureq::get(&back).call().is_err(), "the first still listens");
    std::thread::sleep(Duration::from_millis(500));
    assert!(account()["error"].is_null(), "{}", account());

    // A refused renewal ends the session once, and says what to do.
    let end = Instant::now() + Duration::from_secs(20);
    while kept("expiresAt").as_u64().unwrap() < clock() + 600 {
        assert!(Instant::now() < end, "the token was not renewed");
        std::thread::sleep(Duration::from_millis(100));
    }
    let json = home.join("state/account.json");
    let good = fs::read(&json).unwrap();
    let token = fs::read(&file).unwrap();
    let mut spent: Value = serde_json::from_slice(&good).unwrap();
    spent["refreshToken"] = "spent".into();
    spent["expiresAt"] = 0.into();
    fs::write(&json, spent.to_string()).unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while account()["signedIn"] == true {
        assert!(Instant::now() < end, "{}", account());
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        account()["error"]
            .as_str()
            .unwrap()
            .contains("sign in again"),
        "{}",
        account()
    );
    fs::write(&json, &good).unwrap();
    fs::write(&file, &token).unwrap();

    // Signed out: the service is out of reach, the vault stays unlocked, and
    // a copy of the files gives no session any more.
    let (code, r) = d.cli(&["sign-out"]);
    assert_eq!(code, 0);
    assert_eq!(r["endedAtProvider"], true, "{r}");
    let good: Value = serde_json::from_slice(&good).unwrap();
    let used = ureq::post(good["tokenEndpoint"].as_str().unwrap()).send_form(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", good["refreshToken"].as_str().unwrap()),
        ("client_id", "drive-desktop"),
    ]);
    assert!(matches!(used, Err(ureq::Error::Status(400, _))), "{used:?}");
    assert!(!file.exists());
    assert_ne!(d.cli(&["mkdir", "/Three"]).0, 0);
    assert_eq!(d.cli(&["status"]).1["locked"], false);
}

/// A token that leaves out for whom or by whom it was made is refused.
#[test]
fn a_token_says_who_made_it_and_for_whom() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let device = drive_archive::crypto::SigningKey::generate();
    let ask = |token: &str| {
        let store = drive_remote::RemoteStore::new(&w.service.url, token)
            .with_device(drive_archive::Id::random(), &device.seed());
        let path = format!("/v1/vaults/{}/head", drive_archive::Id::random());
        problem_code(store.send::<Value>("GET", &path, &[]))
    };
    assert_eq!(ask(&w.idp.token("owner")), "notFound");
    let now = clock();
    let whole =
        serde_json::json!({"iss": w.idp.issuer, "aud": AUDIENCE, "sub": "owner", "exp": now + 600});
    assert_eq!(ask(&w.idp.sign(&whole)), "notFound");
    for claim in ["iss", "aud", "sub", "exp"] {
        let mut part = whole.clone();
        part.as_object_mut().unwrap().remove(claim);
        assert_eq!(ask(&w.idp.sign(&part)), "unauthorized", "without {claim}");
    }
    let mut early = whole;
    early["nbf"] = serde_json::json!(now + 300);
    assert_eq!(ask(&w.idp.sign(&early)), "unauthorized");
}

/// A key that the provider took back stops counting, an outage of the
/// provider signs nobody out, and a flood of unknown keys asks it once.
#[test]
fn the_keys_of_the_provider_are_asked_for_again() {
    let Some(w) = World::configured("", "identity_keys_seconds = 1\n") else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (session, _kit, vault) = new_vault(&w);
    let dev = device_store(&w, &session);
    w.idp.keys.store(2, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(1500));
    dev.head(vault).expect("an outage signs nobody out");
    w.idp.keys.store(1, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(1500));
    let path = format!("/v1/vaults/{vault}/head");
    assert_eq!(
        problem_code(dev.send::<Value>("GET", &path, &[])),
        "unauthorized"
    );

    let Some(w) = World::new() else { return };
    w.idp.keys.store(2, Ordering::SeqCst);
    let token = w.idp.token("owner");
    std::thread::scope(|s| {
        for _ in 0..50 {
            s.spawn(|| {
                let store = drive_remote::RemoteStore::new(&w.service.url, &token)
                    .with_device(drive_archive::Id::random(), &[7; 32]);
                let code = problem_code(store.send::<Value>("GET", &path, &[]));
                assert_eq!(code, "identityProviderUnavailable");
            });
        }
    });
    assert_eq!(w.idp.asked[0].load(Ordering::SeqCst), 1);
}

/// The sign-in provider was lost: the owner has another subject there.
#[test]
fn an_operator_moves_the_vaults_to_a_new_account() {
    let Some(mut w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (s, _kit, vault) = new_vault(&w);
    let refused = reopen(&w, &s.state, "newcomer")
        .err()
        .expect("another account");
    assert!(refused.message.contains("nothing matches"), "{refused}");
    let from = query(&w, "SELECT account FROM vaults");
    let issuer = from.strip_suffix("|owner").expect("issuer and subject");
    let to = format!("{issuer}|newcomer");
    for account in [&from, &to] {
        w.sql(&format!(
            "INSERT INTO web_sessions (digest, account, subject, last_seen) \
             VALUES (sha256('{account}'), '{account}', 'x', now())"
        ));
    }
    w.service.stop();
    let (done, said) = service_command(&w, &["move-account", "--from", "nobody", "--to", &to]);
    assert!(!done, "{said}");
    let (done, said) = service_command(&w, &["move-account", "--from", &from, "--to", &to]);
    assert!(done && said.contains(&vault.to_string()), "{said}");
    assert_eq!(
        query(&w, "SELECT string_agg(account, ',') FROM web_sessions"),
        to
    );
    w.service.restart("");
    let mut moved = reopen(&w, &s.state, "newcomer").unwrap();
    add_file(&mut moved, "new.txt", b"new");
    assert!(reopen(&w, &s.state, "owner").is_err());
}
