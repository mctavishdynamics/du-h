//! The browser client in a real Firefox against the service: the sign-in
//! with PKCE, first launch with the kit test, transfers, previews,
//! verified downloads, playback, versions, an interrupted upload and a
//! second browser that pairs. The steps are in `web/app/test/e2e.mjs`.
//! Needs DRIVE_TEST_DATABASE_URL, Firefox, FFmpeg and a build of web/app.

mod common;

use std::path::Path;
use std::process::Command;

use common::*;

#[test]
fn the_browser_client_works_end_to_end() {
    let app = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/app");
    let dist = app.join("dist");
    if !dist.join("index.html").exists() || !app.join("node_modules/puppeteer-core").exists() {
        skip("web/app is not built");
        return;
    }
    if !Path::new("/usr/bin/firefox").exists() || !Path::new("/usr/bin/ffmpeg").exists() {
        skip("Firefox or FFmpeg is missing");
        return;
    }
    let web = format!(
        "pairing_seconds = 120\n\n[web]\nroot = \"{}\"\npublic_url = \"{{url}}\"\nclient_id = \"drive-web\"\nclient_secret = \"web secret\"\n",
        dist.canonicalize().unwrap().display()
    );
    let Some((w, seen)) = World::watched(&web) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    // The program goes out compressed, and a browser keeps it; the page and
    // an unknown name are asked for again.
    let head = |path: &str| {
        let r = ureq::get(&format!("{}{path}", w.service.url))
            .set("accept-encoding", "br")
            .call()
            .unwrap();
        let of = |n: &str| r.header(n).unwrap_or_default().to_string();
        (of("cache-control"), of("content-encoding"))
    };
    let wasm = std::fs::read_dir(dist.join("assets"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|n| n.ends_with(".wasm"))
        .unwrap();
    let (cache, encoding) = head(&format!("/assets/{wasm}"));
    assert!(cache.contains("immutable") && encoding == "br");
    assert_eq!(head("/").0, "no-cache");
    // A phone can install the client: a manifest with icons of both sizes.
    let r = ureq::get(&format!("{}/manifest.webmanifest", w.service.url))
        .call()
        .unwrap();
    assert_eq!(r.header("content-type"), Some("application/manifest+json"));
    let manifest: serde_json::Value = serde_json::from_str(&r.into_string().unwrap()).unwrap();
    assert_eq!(manifest["display"], "standalone");
    // What Chromium asks of an app that can be installed: a name, a start
    // page in the scope of the app, plain icons of 192 and 512 pixels, and
    // no other app that it prefers. The policy of the page lets it read the
    // manifest, and the page links it.
    for name in ["name", "short_name"] {
        assert!(!manifest[name].as_str().unwrap().is_empty());
    }
    let place = |k: &str| manifest[k].as_str().unwrap();
    assert!(place("start_url").starts_with(place("scope")));
    assert_eq!(head(place("start_url")).0, "no-cache");
    assert!(manifest["prefer_related_applications"].as_bool() != Some(true));
    let has = |sizes: &str, purpose: &str| {
        manifest["icons"].as_array().unwrap().iter().any(|i| {
            i["type"] == "image/png"
                && i["sizes"] == sizes
                && i["purpose"].as_str().unwrap_or("any") == purpose
        })
    };
    assert!(has("192x192", "any") && has("512x512", "any") && has("512x512", "maskable"));
    let page = ureq::get(&w.service.url).call().unwrap();
    let policy = page.header("content-security-policy").unwrap().to_string();
    assert!(policy.contains("manifest-src 'self'"), "{policy}");
    let html = page.into_string().unwrap();
    for link in [
        r#"rel="manifest" href="/manifest.webmanifest""#,
        r#"rel="apple-touch-icon" href="/apple-touch-icon.png""#,
    ] {
        assert!(html.contains(link), "{link}");
    }
    for icon in manifest["icons"].as_array().unwrap() {
        let of = |k: &str| icon[k].as_str().unwrap();
        let r = ureq::get(&format!("{}{}", w.service.url, of("src")))
            .call()
            .unwrap();
        assert_eq!(r.header("content-type"), Some(of("type")));
        if of("type") == "image/png" {
            let mut png = Vec::new();
            std::io::Read::read_to_end(&mut r.into_reader(), &mut png).unwrap();
            let side = u32::from_be_bytes(png[16..20].try_into().unwrap());
            assert_eq!(of("sizes"), format!("{side}x{side}"));
            // A phone cuts this one to its own form: nothing shows through.
            if icon["purpose"] == "maskable" {
                assert_eq!(png[25], 2, "the icon has no transparency");
            }
        }
    }
    assert_eq!(head("/assets/gone.js").0, "no-cache");
    // A headless client on another computer, which makes streaming copies.
    // The browser approves it in the steps.
    let bin = workspace_bin("drive-daemon", "drive");
    let home = w.dir.path().join("worker");
    std::fs::write(w.dir.path().join("token"), w.idp.token("owner")).unwrap();
    std::fs::write(w.dir.path().join("pass"), "worker passphrase\n").unwrap();
    let orders = [("DRIVE_TEST_ORDERS_MS", "500")];
    let worker = DaemonProc::spawn_with(&bin, &home, "", &["--worker"], &orders);
    // Another computer that adds files, whose line the steps make slow.
    let second = w.dir.path().join("laptop");
    let _laptop = DaemonProc::spawn_with(&bin, &second, "", &[], &[("DRIVE_TEST_EARLY_MS", "0")]);
    let out = Command::new("node")
        .arg(app.join("test/e2e.mjs"))
        .arg(&w.service.url)
        .arg(w.dir.path())
        .env("DRIVE_BIN", &bin)
        .env("DRIVE_HOME", &home)
        .env("DRIVE_HOME_2", &second)
        .output()
        .unwrap();
    let report = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    println!("{report}");
    if !out.status.success() {
        let log = std::fs::read_to_string(home.join("daemon.log")).unwrap_or_default();
        println!(
            "the other computer: {log}\n{}",
            worker.cli(&["index", "--wait"]).1
        );
    }
    assert!(out.status.success(), "the browser steps failed, see above");
    // The browser, the worker and the service kept to the published schema.
    let done = common::schema::hold_against(&seen);
    for op in [
        "get /v1/client-config",
        "post /v1/vaults/{vault}/commits",
        "put /v1/uploads/{session}/segments/{index}",
        "post /v1/pairings",
        "get /v1/vaults/{vault}/objects/{object}",
    ] {
        assert!(done.contains(op), "{op} was not asked: {done:#?}");
    }
    // What the browser sent holds no plaintext and no name.
    let stored = every_stored_byte(&w.target);
    for marker in [
        &b"E2E-PLAINTEXT"[..],
        b"report.txt",
        b"Holiday",
        b"photo.png",
        b"Marmalade",
    ] {
        assert!(
            !contains(&stored, marker),
            "{:?}",
            String::from_utf8_lossy(marker)
        );
    }
    // The kit that the browser saved restores with the reader alone.
    let kit = std::fs::read_dir(w.dir.path().join("downloads"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.to_string_lossy().contains("recovery-kit"))
        .expect("the saved kit");
    let restored = restore_all(&w, &kit);
    assert_eq!(
        std::fs::read(restored.join("Holiday/big.bin")).unwrap(),
        std::fs::read(w.dir.path().join("files/big.bin")).unwrap()
    );
}
