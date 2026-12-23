//! A computer moves to another vault and back: nothing of the first one is
//! lost, an upload in the middle goes on, and a crash at any point of the
//! move continues it.

mod common;

use std::fs;
use std::path::Path;

use common::*;

#[test]
fn a_vault_set_aside_comes_back_with_its_transfers() {
    // Paused uploads need time to be paused in the middle.
    let Some(w) = World::new() else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let bin = workspace_bin("drive-daemon", "drive");
    let home = w.dir.path().join("device");
    let state = home.join("state");
    let s = |p: &Path| p.display().to_string();
    let file = |name: &str, bytes: &[u8]| {
        let p = w.dir.path().join(name);
        fs::write(&p, bytes).unwrap();
        s(&p)
    };
    let pass = file("pass", b"the first passphrase\n");
    let other = file("other", b"the second passphrase\n");
    let big = file("big.bin", &sample(4 * 1024 * 1024, "kept"));
    let mut d = DaemonProc::spawn(&bin, &home, "");
    let create = |d: &DaemonProc, who: &str, pass: &str| {
        let token = file(&format!("token-{who}"), w.idp.token(who).as_bytes());
        let kit = s(&w
            .dir
            .path()
            .join(format!("kit-{}", drive_archive::Id::random().hex())));
        let (code, v) = d.cli(&[
            "create-vault",
            "--service",
            &w.service.url,
            "--token-file",
            &token,
            "--passphrase-file",
            pass,
            "--kit-out",
            &kit,
            "--label",
            who,
        ]);
        assert_eq!(code, 0, "{v}");
        v["vault"].as_str().unwrap().to_string()
    };
    assert_ne!(d.cli(&["set-aside"]).0, 0, "there is nothing to set aside");
    let first = create(&d, "owner", &pass);
    assert_eq!(d.cli(&["mkdir", "/First"]).0, 0);
    // The daemon dies in the middle of an upload.
    d.restart("after-receipts=2");
    assert_eq!(d.cli(&["unlock", "--passphrase-file", &pass]).0, 0);
    let job = d.cli(&["upload", &big, "/First"]).1["job"].to_string();
    assert_eq!(d.expect_exit(), 87);
    d.restart("");

    let (code, r) = d.cli(&["set-aside"]);
    assert_eq!((code, r["vault"].is_null()), (0, true), "{r}");
    let kept = d.cli(&["vaults"]).1["vaults"].clone();
    assert_eq!(kept[0]["vault"], first.as_str());
    assert_eq!(kept[0]["service"], w.service.url.as_str());
    assert_eq!(d.cli(&["jobs"]).1["jobs"].as_array().unwrap().len(), 0);

    // The same process serves another vault.
    let second = create(&d, "owner", &other);
    assert_ne!(first, second);
    assert_eq!(d.cli(&["mkdir", "/Second"]).0, 0);
    let (code, r) = d.cli(&["use-vault", &first[..8]]);
    assert_eq!((code, r["vault"].as_str()), (0, Some(&first[..])), "{r}");
    assert_eq!(r["locked"], true);
    // Each keystore opens with its own passphrase only.
    assert_ne!(d.cli(&["unlock", "--passphrase-file", &other]).0, 0);
    assert_eq!(d.cli(&["unlock", "--passphrase-file", &pass]).0, 0);
    let (code, done) = d.cli(&["wait", &job, "--timeout", "60"]);
    assert_eq!(code, 0, "{done}");
    let (_, there) = d.cli(&["ls", "/First"]);
    assert_eq!(there["entries"][0]["name"], "big.bin", "{there}");

    // A crash while the files move: some left already, then some are back.
    let id = d.cli(&["vaults"]).1["vaults"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let aside = format!("{first}-77");
    drop(d);
    let half = state.join("kept").join(&aside);
    fs::create_dir_all(&half).unwrap();
    fs::rename(state.join("keystore.sealed"), half.join("keystore.sealed")).unwrap();
    fs::write(
        state.join("switch.json"),
        format!(r#"{{"leave":true,"aside":"{aside}","back":"{id}"}}"#),
    )
    .unwrap();
    let d = DaemonProc::spawn(&bin, &home, "");
    assert_eq!(d.cli(&["status"]).1["vault"], second.as_str());
    assert_eq!(d.cli(&["unlock", "--passphrase-file", &other]).0, 0);
    drop(d);
    let kept = state.join("kept");
    fs::create_dir_all(kept.join(&id)).unwrap();
    fs::rename(
        state.join("settings.json"),
        kept.join(&id).join("settings.json"),
    )
    .unwrap();
    fs::write(
        state.join("switch.json"),
        format!(r#"{{"leave":false,"aside":null,"back":"{id}"}}"#),
    )
    .unwrap();
    let d = DaemonProc::spawn(&bin, &home, "");
    assert_eq!(d.cli(&["status"]).1["vault"], second.as_str());
    assert!(!state.join("switch.json").exists());
    // The first one is whole.
    assert_eq!(d.cli(&["use-vault", &aside]).0, 0);
    assert_eq!(d.cli(&["unlock", "--passphrase-file", &pass]).0, 0);
    let (_, there) = d.cli(&["ls", "/First"]);
    assert_eq!(there["entries"][0]["name"], "big.bin", "{there}");
}
