//! The account in the window, against a daemon that the test plays.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use gpui::{TestAppContext, size};

use super::tests::{Fake, opened, press, spots, until, vault};
use super::*;

fn asks(fake: &Fake, op: &str) -> Vec<Value> {
    fake.asked.lock().unwrap().iter().filter(|r| text(r, "op") == op).cloned().collect()
}

fn account(state: &str) -> Value {
    json!({
        "hosted": true, "state": state, "administrator": false, "storageOffered": true,
        "usedBytes": 1024, "quotaBytes": 4096, "closing": null, "storage": null,
        "vaults": [{"vaultId": "0123456789", "shared": false}], "losses": ["The vault of this computer is lost."],
    })
}

#[gpui::test]
fn the_settings_give_the_account_a_storage_and_close_it(cx: &mut TestAppContext) {
    let step = Arc::new(AtomicU32::new(0));
    let now = step.clone();
    let fake = Fake::start(move |r| {
        match text(r, "op") {
            "account-storage" => now.store(1, Ordering::SeqCst),
            "account-close" => now.store(2, Ordering::SeqCst),
            "account-reopen" => now.store(0, Ordering::SeqCst),
            "account" => {}
            _ => return vault(r),
        }
        let mut a = account("active");
        match now.load(Ordering::SeqCst) {
            1 => a["storage"] = json!({"kind": "mirror", "bucket": "mine", "prefix": "drive", "endpoint": "https://s3.example", "region": "eu", "whole": false, "lag": 2, "pendingBytes": 2048, "problem": null}),
            2 => {
                a["state"] = json!("closing");
                a["closing"] = json!({"since": 1, "after": 4_000_000_000_u64, "by": "account"});
            }
            _ => {}
        }
        Ok(a)
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    cx.simulate_resize(size(px(1100.), px(3000.)));
    press("nav-settings", cx);
    until("the account", &drive, cx, |d| d.account.now["hosted"] == true);

    press("own-storage", cx);
    // Without credentials nothing is sent.
    drive.update(cx, |d, cx| {
        for (f, words) in [(&d.fields.source, "s3://mine/drive"), (&d.fields.endpoint, "https://s3.example"), (&d.fields.region, "eu")] {
            f.update(cx, |f, cx| f.set(words, None, cx));
        }
        d.finish_own(cx);
        assert!(d.dialogs.open().unwrap().error.contains("access key"));
    });
    assert!(asks(&fake, "account-storage").is_empty());
    drive.update(cx, |d, cx| {
        for (f, words) in [(&d.fields.access, "key"), (&d.fields.secret, "hidden")] {
            f.update(cx, |f, cx| f.set(words, None, cx));
        }
        d.finish_own(cx);
    });
    until("the storage", &drive, cx, |d| !d.dialogs.is_open() && d.account.now["storage"]["lag"] == 2);
    let sent = &asks(&fake, "account-storage")[0]["storage"];
    assert_eq!(*sent, json!({"kind": "mirror", "endpoint": "https://s3.example", "region": "eu", "bucket": "mine", "prefix": "drive", "accessKey": "key", "secretKey": "hidden"}));
    drive.read_with(cx, |d, cx| {
        assert!(d.fields.secret.read(cx).text().is_empty() && d.fields.access.read(cx).text().is_empty(), "the credentials stay in the window");
        assert_eq!(account::reaches(&d.account.now["storage"]), "A mirror. 2 revisions and 2.0 KiB are still to be copied.");
    });
    // The same place keeps its credentials; another one never gets them.
    drive.update(cx, |d, cx| {
        d.ask_own_storage(cx);
        d.fields.source.update(cx, |f, cx| f.set("other", None, cx));
        d.finish_own(cx);
        assert!(d.dialogs.open().unwrap().error.contains("access key"));
        d.dialogs.dismiss();
    });

    // The closure needs the word of the person, and names every vault.
    press("close-account", cx);
    press("modal-ok", cx);
    assert!(asks(&fake, "account-close").is_empty());
    press("know-losses", cx);
    press("modal-ok", cx);
    until("the closure", &drive, cx, |d| !d.account.now["closing"].is_null());
    assert_eq!(asks(&fake, "account-close")[0]["vaults"], json!(["0123456789"]));
    press("reopen-account", cx);
    until("the account again", &drive, cx, |d| d.account.now["closing"].is_null());
}

#[gpui::test]
fn an_export_is_followed_until_it_ends(cx: &mut TestAppContext) {
    let step = Arc::new(AtomicU32::new(0));
    let now = step.clone();
    let fake = Fake::start(move |r| match text(r, "op") {
        "account" => Ok(account("suspended")),
        "account-export" => {
            now.store(1, Ordering::SeqCst);
            Ok(json!({"state": "running", "to": r["to"], "files": 0, "bytes": 0}))
        }
        "account-export-status" => Ok(match now.load(Ordering::SeqCst) {
            0 => json!({"state": "none"}),
            1 => json!({"state": "running", "to": "/away", "files": 1, "bytes": 5}),
            _ => json!({"state": "complete", "to": "/away", "files": 2, "bytes": 9}),
        }),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    cx.simulate_resize(size(px(1100.), px(3000.)));
    press("nav-settings", cx);
    until("the account", &drive, cx, |d| text(&d.account.now, "state") == "suspended");
    drive.update(cx, |d, cx| d.export_into(Path::new("/away"), cx));
    until("some files", &drive, cx, |d| d.account.export["files"] == 1);
    assert!(!spots("export-stop", cx).is_empty(), "a running export can be stopped");
    step.store(2, Ordering::SeqCst);
    until("the end", &drive, cx, |d| text(&d.account.export, "state") == "complete");
    assert!(spots("export-stop", cx).is_empty());
}

#[gpui::test]
fn an_account_without_storage_is_asked_for_its_code(cx: &mut TestAppContext) {
    let step = Arc::new(AtomicU32::new(0));
    let now = step.clone();
    let fake = Fake::start(move |r| match text(r, "op") {
        "status" => Ok(json!({"vault": null, "account": {"signedIn": true, "service": "https://drive.example"}})),
        "service-info" => Ok(json!({"vaults": 0})),
        "account-accept" if r["code"] != "right" => Err("the code is not valid".into()),
        "account-accept" => {
            now.store(1, Ordering::SeqCst);
            Ok(account("active"))
        }
        "account" => Ok(account(if now.load(Ordering::SeqCst) == 0 { "none" } else { "active" })),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    until("the invitation", &drive, cx, |d| d.uninvited());
    assert!(spots("create", cx).is_empty(), "nothing is created without an invitation");
    for code in ["wrong", "right"] {
        drive.update(cx, |d, cx| d.fields.invite.update(cx, |f, cx| f.set(code, None, cx)));
        press("accept-account", cx);
        until("an answer", &drive, cx, |d| !d.setup_busy);
        if code == "wrong" {
            drive.read_with(cx, |d, _| assert!(d.setup_error.contains("not valid") && d.uninvited()));
        }
    }
    until("the choice", &drive, cx, |d| !d.uninvited());
    assert!(!spots("create", cx).is_empty());
}

#[test]
fn a_vault_at_the_provider_only_is_not_called_safe() {
    let provider = json!([{"targetId": "a", "role": "primary"}, {"targetId": "b", "role": "replica"}]);
    let all = provider.as_array().unwrap();
    assert!(storage::copies(all, &Value::Null, true).1.contains("depends on the service alone"));
    assert!(storage::copies(all, &Value::Null, false).1.contains("2 places"));
    let mut own = all.clone();
    own.push(json!({"targetId": "0af3", "role": "customer", "lag": 3, "pendingBytes": 10}));
    assert_eq!(storage::copies(&own, &Value::Null, true).1, "Your own storage is catching up");
}
