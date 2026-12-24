//! The hosted arrangements; see `common`. A customer who loses the operator
//! has the stated outcome with each of them: with a bucket of their own every
//! saved change, with a mirror what it covers, and with neither what was taken
//! along before. The storages are stand-ins on this computer.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::*;
use drive_archive::model::{OpKind, Operation};
use drive_archive::{layout, Id};
use drive_client::Session;
use drive_protocol as wire;
use drive_remote::cleanup::Trigger;
use serde_json::{json, Value};

const LIMITS: &str =
    "staging_cleanup_seconds = 1\ndeletion_grace_seconds = 1\nabandoned_staging_seconds = 1\n";

/// A hosted service with a customer "guest", and the storage of customers.
fn world() -> Option<(World, S3Server, tempfile::TempDir)> {
    let tmp = tempfile::tempdir().unwrap();
    let made = S3Server::start(tmp.path())
        .and_then(|s3| Some((World::configured(HOSTED, LIMITS)?, s3, tmp)));
    match made {
        Some(all) => {
            account(&all.0, "guest", None);
            Some(all)
        }
        None => {
            skip("no test database or no S3 server");
            None
        }
    }
}

fn place(s3: &S3Server, kind: &str, bucket: &str) -> Value {
    s3.bucket(bucket);
    json!({
        "kind": kind, "endpoint": s3.endpoint, "region": "us-east-1", "bucket": bucket,
        "prefix": "vault", "accessKey": S3_ACCESS, "secretKey": S3_SECRET,
    })
}

fn set(w: &World, who: &str, place: Value) -> (u16, Value) {
    ask(w, who, "PUT", "/account/storage", place)
}

fn own(w: &World, who: &str) -> Value {
    ask(w, who, "GET", "/account", json!(null)).1["storage"].clone()
}

fn device(w: &World, s: &Session) -> drive_remote::RemoteStore {
    let seed: [u8; 32] = hex::decode(&*s.state.device_seed)
        .unwrap()
        .try_into()
        .unwrap();
    w.store("guest").with_device(s.state.device(), &seed)
}

fn line(w: &World, s: &Session) -> wire::TargetCoverage {
    let c = device(w, s).coverage(s.state.vault()).unwrap();
    let own = c.targets.into_iter().find(|t| t.role == "customer");
    own.expect("the storage of the customer")
}

fn covers(w: &World, s: &Session) {
    let head = s.head().0;
    until("the storage of the customer covers the head", || {
        let t = line(w, s);
        t.covered == head && t.pending_bytes == 0
    });
}

/// Restores with one reader from a folder with nothing but the kit.
fn restore(w: &World, bin: &Path, kit: &str, root: &Path) -> Result<PathBuf, String> {
    let key = w.dir.path().join(format!("{}.kit", Id::random().hex()));
    fs::write(&key, kit).unwrap();
    let out = w.dir.path().join(format!("out-{}", Id::random().hex()));
    let r = Command::new(bin)
        .args(["restore", "--key-file"])
        .arg(&key)
        .arg("--source")
        .arg(root)
        .arg("--output")
        .arg(&out)
        .output()
        .unwrap();
    match r.status.success() {
        true => Ok(out),
        false => Err(String::from_utf8_lossy(&r.stderr).into()),
    }
}

/// Whether the storage of a customer takes anything. A bucket that is only
/// moved away would be made again by the stand-in, which no provider does.
fn takes(dir: &Path, writes: bool) {
    let mode = if writes { 0o755 } else { 0o555 };
    for e in fs::read_dir(dir).unwrap().flatten() {
        if e.file_type().unwrap().is_dir() {
            takes(&e.path(), writes);
        }
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(mode)).unwrap();
}

/// The operator is gone: the service, its database and its storage.
fn lose_the_operator(w: &mut World) {
    w.service.stop();
    fs::remove_dir_all(&w.target).unwrap();
}

#[test]
fn with_a_bucket_of_their_own_a_customer_keeps_every_saved_change() {
    let Some((mut w, s3, _tmp)) = world() else {
        return;
    };
    let (status, said) = set(&w, "guest", place(&s3, "bucket", "theirs"));
    assert_eq!(status, 200, "{said}");
    assert_eq!(said["storage"]["whole"], true);
    let storage: wire::Storage =
        serde_json::from_value(ask(&w, "guest", "GET", "/storage", json!(null)).1).unwrap();
    assert_eq!(storage.arrangement.as_deref(), Some("bucket"));
    assert!(storage.targets[0].location.contains("theirs"));

    let (mut s, kit, vault) = vault_of(&w, "guest");
    add_file(&mut s, "first", &sample(1_500_000, "first"));
    // What the client was told is saved is in the bucket at that moment.
    let bucket = s3.root.join("theirs/vault");
    let out = restore(&w, &reader(), &kit.render(None, None), &bucket).unwrap();
    assert_eq!(
        fs::read(out.join("first")).unwrap(),
        sample(1_500_000, "first")
    );

    // While the bucket is away a change is not said to be saved, and another
    // account does not wait.
    takes(&s3.root, false);
    account(&w, "other", None);
    let head = s.head().0;
    let mut remote = device(&w, &s);
    remote.patience = std::time::Duration::from_secs(1);
    s.store = std::sync::Arc::new(drive_remote::VaultStore { remote, vault });
    let change = s.mkdir("/waits");
    let there = device(&w, &s).head(vault).unwrap();
    assert_eq!(there.visible.unwrap().number, head, "{change:?}");
    let (mut o, _, _) = vault_of(&w, "other");
    add_file(&mut o, "quick", b"quick");
    until("the customer sees why", || {
        own(&w, "guest")["problem"].is_string()
    });
    takes(&s3.root, true);
    until("the change is saved", || {
        device(&w, &s).head(vault).unwrap().visible.unwrap().number > head
    });

    lose_the_operator(&mut w);
    for bin in [Some(reader()), go_reader(&w)].into_iter().flatten() {
        let out = restore(&w, &bin, &kit.render(None, None), &bucket).unwrap();
        assert_eq!(
            fs::read(out.join("first")).unwrap(),
            sample(1_500_000, "first")
        );
        assert!(out.join("waits").is_dir());
    }
}

#[test]
fn with_a_mirror_a_customer_keeps_what_it_covers() {
    let Some((mut w, s3, _tmp)) = world() else {
        return;
    };
    let (mut s, kit, _) = vault_of(&w, "guest");
    add_file(&mut s, "old", &sample(300_000, "old"));
    assert_eq!(set(&w, "guest", place(&s3, "mirror", "theirs")).0, 200);
    covers(&w, &s);
    let covered = line(&w, &s).covered;

    // The mirror is away: changes go on, and the client says what is missing.
    takes(&s3.root, false);
    add_file(&mut s, "new", &sample(700_000, "new"));
    let behind = line(&w, &s);
    assert_eq!((behind.covered, behind.lag), (covered, 1));
    assert!(behind.pending_bytes > 700_000, "{behind:?}");
    let shown = own(&w, "guest");
    assert_eq!(shown["lag"], 1);
    assert_eq!(shown["pendingBytes"], behind.pending_bytes);

    lose_the_operator(&mut w);
    let mirror = s3.root.join("theirs/vault");
    for bin in [Some(reader()), go_reader(&w)].into_iter().flatten() {
        let out = restore(&w, &bin, &kit.render(None, None), &mirror).unwrap();
        assert_eq!(fs::read(out.join("old")).unwrap(), sample(300_000, "old"));
        assert!(!out.join("new").exists());
    }
    takes(&s3.root, true);
}

#[test]
fn with_the_provider_alone_a_customer_keeps_what_was_taken_along() {
    let Some((mut w, _s3, _tmp)) = world() else {
        return;
    };
    let storage = ask(&w, "guest", "GET", "/storage", json!(null)).1;
    assert_eq!(storage["arrangement"], "provider");
    let (mut s, kit, vault) = vault_of(&w, "guest");
    add_file(&mut s, "taken", &sample(300_000, "taken"));
    let to = w.dir.path().join("export");
    let page = ask(
        &w,
        "guest",
        "GET",
        &format!("/account/exports/{vault}"),
        json!(null),
    )
    .1;
    for f in page["files"].as_array().unwrap() {
        let key = f["key"].as_str().unwrap();
        let from = w.target.join(key);
        fs::create_dir_all(to.join(key).parent().unwrap()).unwrap();
        fs::copy(from, to.join(key)).unwrap();
    }
    add_file(&mut s, "later", b"later");
    // No client is told of a copy that the customer has.
    assert!(device(&w, &s)
        .coverage(vault)
        .unwrap()
        .targets
        .iter()
        .all(|t| t.role != "customer" && t.confirmed.is_none()));

    lose_the_operator(&mut w);
    assert!(restore(&w, &reader(), &kit.render(None, None), &w.target).is_err());
    let out = restore(&w, &reader(), &kit.render(None, None), &to).unwrap();
    assert_eq!(
        fs::read(out.join("taken")).unwrap(),
        sample(300_000, "taken")
    );
    assert!(!out.join("later").exists());
}

/// A bucket that is added to a vault is filled before anything waits for it.
#[test]
fn a_bucket_for_a_vault_that_exists_is_filled_first() {
    let Some((w, s3, _tmp)) = world() else { return };
    let (mut s, _, _) = vault_of(&w, "guest");
    add_file(&mut s, "old", &sample(100_000, "old"));
    let (_, said) = set(&w, "guest", place(&s3, "bucket", "theirs"));
    assert_eq!(said["storage"]["whole"], false);
    until("it is filled", || own(&w, "guest")["whole"] == true);
    covers(&w, &s);
    // Turned into a mirror it holds up nothing, also while it is away.
    let mut as_mirror = place(&s3, "mirror", "theirs");
    for key in ["accessKey", "secretKey"] {
        as_mirror.as_object_mut().unwrap().remove(key);
    }
    assert_eq!(set(&w, "guest", as_mirror).0, 200);
    takes(&s3.root, false);
    add_file(&mut s, "goes on", b"goes on");
    assert!(line(&w, &s).lag > 0);
    takes(&s3.root, true);
}

/// Neither a cleanup nor a closure nor its removal touches the storage of a
/// customer, and no other account gets into it.
#[test]
fn the_service_never_deletes_at_a_customer() {
    let Some((w, s3, _tmp)) = world() else { return };
    assert_eq!(set(&w, "guest", place(&s3, "mirror", "theirs")).0, 200);
    let (mut s, kit, vault) = vault_of(&w, "guest");
    add_file(&mut s, "a", &sample(200_000, "a"));
    add_file(&mut s, "gone", &sample(100_000, "gone"));
    covers(&w, &s);
    let bucket = s3.root.join("theirs/vault");
    // A cleanup frees the storage of the operator and none of the customer.
    let dead = device(&w, &s).cleanup_outlook(&s, Trigger::Owner { expire_trash: true });
    assert!(dead.unwrap().is_empty());
    let mut op = Operation::new(OpKind::Purge, s.resolve("/gone").unwrap());
    op.version_id = None;
    s.commit(vec![op], &[]).unwrap();
    covers(&w, &s);
    let files = || every_stored_byte(&bucket).len();
    let had = files();
    let operator = || every_stored_byte(&w.target).len();
    let there = operator();
    let (_, plans) = device(&w, &s)
        .clean_up(&mut s, Trigger::Owner { expire_trash: true })
        .unwrap();
    assert_eq!(plans.len(), 1);
    until("the operator deleted it", || operator() + 90_000 < there);
    covers(&w, &s);
    assert_eq!(files(), had);
    let before = files();

    // The same folder is not given to another account.
    account(&w, "other", None);
    let (status, said) = set(&w, "other", place(&s3, "mirror", "theirs"));
    assert_eq!((status, &said["code"]), (422, &json!("storageRefused")));
    let (mut o, _, other) = vault_of(&w, "other");
    add_file(&mut o, "b", b"b");

    let body = json!({ "vaults": [vault.hex()] });
    assert_eq!(ask(&w, "guest", "POST", "/account/close", body).0, 200);
    w.sql("UPDATE accounts SET close_after = now() WHERE closing_since IS NOT NULL");
    until("the operator has nothing of it", || {
        !w.target.join(layout::bootstrap_key(&vault)).exists()
            && query(
                &w,
                "SELECT count(*)::text FROM closure_keys WHERE gone_at IS NULL",
            ) == "0"
    });
    assert_eq!(files(), before);
    let out = restore(&w, &reader(), &kit.render(None, None), &bucket).unwrap();
    assert_eq!(fs::read(out.join("a")).unwrap(), sample(200_000, "a"));
    let all = every_stored_byte(&s3.root);
    assert!(!contains(&all, other.hex().as_bytes()));
    assert_eq!(
        query(&w, "SELECT count(*)::text FROM customer_targets"),
        "0"
    );
}

/// The credentials are in no answer, no log and no row, and what fails says
/// so without the text of the provider.
#[test]
fn credentials_are_sealed_and_never_told() {
    let Some((w, s3, _tmp)) = world() else { return };
    let mut wrong = place(&s3, "mirror", "theirs");
    wrong["secretKey"] = json!("a-wrong-secret-of-a-customer");
    let (status, said) = set(&w, "guest", wrong);
    assert_eq!(status, 422, "{said}");
    assert!(
        said["title"].as_str().unwrap().contains("credentials"),
        "{said}"
    );
    assert!(own(&w, "guest").is_null());

    assert_eq!(set(&w, "guest", place(&s3, "mirror", "theirs")).0, 200);
    let (s, _, vault) = vault_of(&w, "guest");
    covers(&w, &s);
    let mut all = String::new();
    for path in ["/account", "/account/records", "/storage"] {
        all += &ask(&w, "guest", "GET", path, json!(null)).1.to_string();
    }
    all += &query(
        &w,
        "SELECT string_agg(t::text, ' ') FROM customer_targets t",
    );
    all += &query(&w, "SELECT string_agg(t::text, ' ') FROM account_audit t");
    all += &format!("{:?}", device(&w, &s).coverage(vault).unwrap());
    all += &fs::read_to_string(w.dir.path().join("service.log")).unwrap();
    for secret in [
        S3_SECRET.to_string(),
        hex::encode(S3_SECRET),
        S3_ACCESS.into(),
        hex::encode(S3_ACCESS),
        "a-wrong-secret".into(),
    ] {
        assert!(!all.contains(&secret), "{secret}");
    }
    // Another place needs credentials of its own: nobody turns those that are
    // there against an address of their choice.
    let mut elsewhere = place(&s3, "mirror", "another");
    for key in ["accessKey", "secretKey"] {
        elsewhere.as_object_mut().unwrap().remove(key);
    }
    assert_eq!(set(&w, "guest", elsewhere).0, 422);
}

/// Without the setting of the operator no address inside is reached.
#[test]
fn an_address_inside_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(s3) = S3Server::start(tmp.path()) else {
        return skip("no S3 server");
    };
    let hosted = HOSTED.replace("private_storage = true", "private_storage = false");
    let Some(w) = World::configured(&hosted, "") else {
        return skip("no test database");
    };
    account(&w, "guest", None);
    let port = s3.endpoint.rsplit(':').next().unwrap();
    for endpoint in [
        s3.endpoint.clone(),
        format!("https://127.0.0.1:{port}"),
        format!("https://localhost:{port}"),
        format!("https://[::ffff:127.0.0.1]:{port}"),
        "https://169.254.169.254".into(),
        "file:///etc".into(),
    ] {
        let mut p = place(&s3, "mirror", "theirs");
        p["endpoint"] = json!(endpoint);
        let (status, said) = set(&w, "guest", p);
        assert_eq!(status, 422, "{endpoint}: {said}");
        assert_eq!(said["code"], "storageRefused");
    }
    assert!(!s3.root.join("theirs/vault").exists());
    // Without the key for the credentials nobody can name a storage at all.
    let info = ask(&w, "guest", "GET", "/account", json!(null)).1;
    assert_eq!(info["storageOffered"], true);
}
