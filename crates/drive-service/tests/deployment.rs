//! The deployment profile of a vault (DeploymentProfiles): chosen and agreed
//! to when the vault is made, kept in the vault for every device, and never
//! taken for a proof. Needs DRIVE_TEST_DATABASE_URL and, for the bucket,
//! DRIVE_TEST_S3FS; see `common`.

mod common;

use std::fs;

use common::*;
use serde_json::{json, Value};

fn make(d: &DaemonProc, w: &World, more: &[&str]) -> (i32, Value) {
    let at = |n: &str| w.dir.path().join(n).display().to_string();
    fs::write(at("token"), w.idp.token("owner")).unwrap();
    fs::write(at("pass"), "a passphrase\n").unwrap();
    let mut args = vec!["create-vault".to_string(), "--service".into()];
    args.push(w.service.url.clone());
    for (k, v) in [
        ("--token-file", "token"),
        ("--passphrase-file", "pass"),
        ("--kit-out", "kit"),
    ] {
        args.extend([k.into(), at(v)]);
    }
    let args: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .chain(more.iter().copied())
        .collect();
    d.cli(&args)
}

#[test]
fn a_vault_is_made_only_with_consent_to_what_its_deployment_promises() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let bin = workspace_bin("drive-daemon", "drive");
    let d = DaemonProc::spawn(&bin, &w.dir.path().join("device"), "");
    let kit = w.dir.path().join("kit");
    // Without consent, with a deployment that the storage is not, or with one
    // that nobody built, there is no vault and no kit.
    let (code, r) = make(&d, &w, &["--profile", "localEncryptedStore"]);
    assert!(
        code != 0 && r["error"].as_str().unwrap().contains("agree"),
        "{r}"
    );
    for (id, why) in [
        ("selfHostedOwnerS3", "does not fit"),
        ("hostedWithMirror", "does not fit"),
        ("ofTheMoon", "no deployment"),
    ] {
        let (code, r) = make(&d, &w, &["--profile", id, "--accept-dependence"]);
        assert!(
            code != 0 && r["error"].as_str().unwrap().contains(why),
            "{r}"
        );
    }
    assert!(!kit.exists());
    assert_eq!(d.cli(&["status"]).1["vault"], Value::Null);

    let (code, r) = make(
        &d,
        &w,
        &["--profile", "localEncryptedStore", "--accept-dependence"],
    );
    assert_eq!((code, &r["profileWaits"]), (0, &json!(false)), "{r}");
    let (_, p) = d.cli(&["profile"]);
    let shown =
        |p: &Value| [&p["profile"], &p["agreed"], &p["waits"], &p["independent"]].map(Value::clone);
    assert_eq!(
        shown(&p),
        [
            json!("localEncryptedStore"),
            json!(true),
            json!(false),
            json!(false)
        ],
        "{p}"
    );
    assert!(p["depends"]
        .as_str()
        .unwrap()
        .contains("whoever runs this service"));
    // It is in the vault, not on this computer: hidden from the lists, and
    // unknown to the service.
    assert_eq!(d.cli(&["ls", "/"]).1["entries"], json!([]));
    let stored = every_stored_byte(&w.target);
    assert!(
        !contains(&stored, b"localEncryptedStore") && !contains(&stored, b"deployment-profile")
    );

    // A check that passed, and nothing else, makes it independent.
    let copy = w.target.display().to_string();
    assert_eq!(d.cli(&["access", "add", "copy", "--source", &copy]).0, 0);
    assert_eq!(d.cli(&["profile"]).1["independent"], false);
    assert_eq!(d.cli(&["access", "check"]).0, 0);
    assert_eq!(d.cli(&["profile"]).1["independent"], true);
    // Then the consent can be taken back, and it is asked for again when the
    // way is gone.
    assert_eq!(d.cli(&["profile", "localEncryptedStore"]).0, 0);
    let (_, p) = d.cli(&["profile"]);
    assert_eq!(
        (&p["agreed"], &p["waits"]),
        (&json!(false), &json!(false)),
        "{p}"
    );
    assert_eq!(d.cli(&["access", "remove", "copy"]).0, 0);
    assert_eq!(d.cli(&["profile"]).1["waits"], true);
    let (code, r) = d.cli(&["profile", "localEncryptedStore"]);
    assert!(
        code != 0 && r["error"].as_str().unwrap().contains("agree"),
        "{r}"
    );
}

#[test]
fn a_vault_from_before_the_choice_works_and_asks() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let d = Desk::new(&w);
    let p = d.ok(&["profile"]);
    let expected = (&Value::Null, &json!(true), &json!("localEncryptedStore"));
    assert_eq!((&p["profile"], &p["waits"], &p["suggested"]), expected);
    let file = d.file("a.txt", b"a");
    let job = d.ok(&["upload", &file, "/"])["job"].as_i64().unwrap();
    d.wait(job, "complete");
    d.ok(&["profile", "localEncryptedStore", "--accept-dependence"]);
    // The choice outlives this computer: a new session reads it from the
    // vault. The readers of the archive restore it like any system file.
    d.ok(&["lock"]);
    d.unlock();
    assert_eq!(d.ok(&["profile"])["waits"], false);
    let out = restore_all(&w, d.dir.join("kit").as_path());
    assert_eq!(
        restored(&out).get("a.txt").map(Vec::as_slice),
        Some(&b"a"[..])
    );
}

#[test]
fn a_bucket_is_offered_only_where_the_service_uses_one() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(s3) = S3Server::start(tmp.path()) else {
        skip("DRIVE_TEST_S3FS is not set");
        return;
    };
    let Some(w) = World::with_targets(&s3.target("s3-mirror", "mirror", "root", true)) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let d = Desk::new(&w);
    let token = d.at("token");
    let p = d
        .call(json!({"op": "profile", "service": w.service.url, "tokenFile": token}))
        .unwrap();
    // The first place of the service is its disk.
    assert_eq!(p["suggested"], "localEncryptedStore");
    let fits: Vec<bool> = p["choices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["fits"] == true)
        .collect();
    // Those of a provider are for a service with several accounts.
    assert_eq!(fits, [true, true, false, false, false], "{p}");
    d.ok(&["profile", "selfHostedOwnerS3", "--accept-dependence"]);
    assert_eq!(d.ok(&["profile"])["differs"], false);
}
