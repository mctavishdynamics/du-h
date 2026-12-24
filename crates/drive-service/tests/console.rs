//! The console of the operator; see `common`. Who opens it, that nothing but
//! the role does, that the role opens nothing else, and what it shows.

mod common;

use common::*;
use drive_client::create_vault;
use serde_json::{json, Value};

const SECTIONS: [&str; 8] = [
    "accounts",
    "storage",
    "backups",
    "workers",
    "recovery",
    "maintenance",
    "diagnostics",
    "audit",
];

fn world() -> Option<World> {
    let w = World::configured(HOSTED, "");
    if w.is_none() {
        skip("no test database");
    }
    w
}

fn section(w: &World, who: &str, name: &str) -> (u16, Value) {
    ask(w, who, "GET", &format!("/admin/{name}"), json!(null))
}

#[test]
fn every_operation_of_the_console_asks_for_the_role() {
    let Some(w) = world() else { return };
    account(&w, "guest", None);
    let (_, all) = section(&w, "boss", "accounts");
    let id = all["accounts"][0]["accountId"]
        .as_str()
        .unwrap()
        .to_string();
    let mut ways: Vec<(&str, String)> = SECTIONS
        .iter()
        .map(|s| ("GET", format!("/admin/{s}")))
        .collect();
    ways.push(("POST", "/admin/invitations".into()));
    ways.push(("POST", format!("/admin/invitations/{id}/withdraw")));
    for action in ["suspend", "resume", "close", "reopen", "quota"] {
        ways.push(("POST", format!("/admin/accounts/{id}/{action}")));
    }
    let before = query(&w, "SELECT count(*)::text FROM account_audit");
    for (method, path) in &ways {
        // A stranger learns nothing, an account only that it lacks the role.
        let url = format!("{}{}{path}", w.service.url, drive_protocol::PREFIX);
        let request = ureq::request(method, &url);
        let answer = match *method {
            "GET" => request.call(),
            _ => request.send_string("{}"),
        };
        assert_eq!(answer.unwrap_err().into_response().unwrap().status(), 401);
        let (status, said) = ask(&w, "guest", method, path, json!({}));
        assert_eq!(status, 403, "{method} {path}: {said}");
        assert_eq!(said["code"], "administratorRequired");
    }
    assert_eq!(
        query(&w, "SELECT count(*)::text FROM account_audit"),
        before
    );
    for s in SECTIONS {
        assert_eq!(section(&w, "boss", s).0, 200, "{s}");
    }
    assert_eq!(section(&w, "boss", "vaults").0, 404);
}

#[test]
fn the_role_comes_from_the_server_ends_at_once_and_opens_no_vault() {
    let Some(w) = world() else { return };
    account(&w, "guest", None);
    let (mut s, _, vault) = vault_of(&w, "guest");
    add_file(&mut s, "a", b"a");
    // Neither storage nor a vault comes with the role.
    let made = create_vault(&w.store("boss"), "desk", clock).map(|_| ());
    assert!(made.unwrap_err().message.contains("accountDenied"));
    let seed: [u8; 32] = hex::decode(&*s.state.device_seed)
        .unwrap()
        .try_into()
        .unwrap();
    // Not even with the device of the owner, and there is no other way.
    let read = w
        .store("boss")
        .with_device(s.state.device(), &seed)
        .head(vault);
    assert!(read.is_err());
    let path = format!("/account/exports/{vault}");
    assert_eq!(ask(&w, "boss", "GET", &path, json!(null)).0, 404);

    let (ok, said) = service_command(&w, &["add-administrator", "helper"]);
    assert!(ok, "{said}");
    assert_eq!(section(&w, "helper", "audit").0, 200);
    let (ok, said) = service_command(&w, &["remove-administrator", "helper"]);
    assert!(ok, "{said}");
    // The same session, one request later.
    assert_eq!(section(&w, "helper", "audit").0, 403);
    // The one of the configuration goes there.
    let (ok, said) = service_command(&w, &["remove-administrator", "boss"]);
    assert!(!ok && said.contains("configuration"), "{said}");

    // The last one stays unless that is meant.
    change_config(&w, "administrators = [\"boss\"]", "administrators = []");
    assert!(service_command(&w, &["add-administrator", "helper"]).0);
    let (ok, said) = service_command(&w, &["remove-administrator", "helper"]);
    assert!(!ok && said.contains("last administrator"), "{said}");
    let last = ["remove-administrator", "helper", "--also-the-last"];
    assert!(service_command(&w, &last).0);
}

/// The cookie alone does nothing: a page of another site cannot read the
/// proof that goes with it.
#[test]
fn a_request_with_the_cookie_needs_the_proof_of_the_page() {
    let Some(w) = world() else { return };
    let session = "a session of the boss";
    w.sql(&format!(
        "INSERT INTO web_sessions (digest, account, subject) VALUES ('\\x{}', '{}|boss', 'boss')",
        blake3::hash(session.as_bytes()).to_hex(),
        w.idp.issuer
    ));
    let send = |method: &str, path: &str, proof: Option<String>| {
        let url = format!("{}{}{path}", w.service.url, drive_protocol::PREFIX);
        let mut r = ureq::request(method, &url).set("cookie", &format!("drive_session={session}"));
        if let Some(p) = &proof {
            r = r.set(drive_protocol::headers::CSRF, p);
        }
        let answer = match method {
            "GET" => r.call(),
            _ => r.send_string(&json!({ "secretDigest": "00".repeat(32) }).to_string()),
        };
        match answer {
            Ok(r) | Err(ureq::Error::Status(_, r)) => r,
            Err(e) => panic!("{e}"),
        }
    };
    for (method, path) in [("GET", "/admin/accounts"), ("POST", "/admin/invitations")] {
        assert_eq!(send(method, path, None).status(), 401);
        assert_eq!(send(method, path, Some("wrong".into())).status(), 401);
        let proof = drive_service::auth::csrf_of(session);
        let good = send(method, path, Some(proof));
        assert!(good.status() < 300, "{path}");
        assert_eq!(good.header("cache-control"), Some("no-store"));
    }
}

/// What the console shows holds no name, no reason that a person wrote and no
/// place of a customer, and every change is in the record for good.
#[test]
fn the_console_shows_identifiers_and_the_record_of_changes_stays() {
    let Some(w) = world() else { return };
    account(&w, "guest", Some(1 << 30));
    let (mut s, _, vault) = vault_of(&w, "guest");
    add_file(
        &mut s,
        "Secret holiday.txt",
        b"a plaintext that nobody sees",
    );
    w.sql(&format!(
        "INSERT INTO deletion_plans (plan_id, vault_id, number, signer_device, reason, plan, \
         signature, state, execute_after, report) VALUES ('\\x01', '\\x{vault}', 1, '\\x02', \
         'my private reason', '', '', 'done', now(), '{{}}')"
    ));
    w.sql(&format!(
        "INSERT INTO customer_targets (account, target_id, kind, place, credentials, mark, whole) \
         VALUES ('{}|guest', 'customer-1', 'mirror', '{{\"endpoint\": \"https://s3.of-a-customer.example\", \
         \"region\": \"r\", \"bucket\": \"their-bucket\", \"prefix\": \"\"}}', 'sealed', 'm', false)",
        w.idp.issuer
    ));
    let mut all = String::new();
    for name in SECTIONS {
        let (status, said) = section(&w, "boss", name);
        assert_eq!(status, 200, "{name}: {said}");
        all += &said.to_string();
    }
    assert!(all.contains(&vault.hex()));
    for hidden in [
        "holiday",
        "plaintext",
        "private reason",
        "of-a-customer",
        "their-bucket",
        "sealed",
        "0123456789abcdef0123456789abcdef",
    ] {
        assert!(!all.contains(hidden), "{hidden}");
    }

    let (_, accounts) = section(&w, "boss", "accounts");
    let id = accounts["accounts"][0]["accountId"].as_str().unwrap();
    for (action, body) in [
        ("quota", json!({ "quotaBytes": 5 })),
        ("suspend", json!({})),
        ("resume", json!({})),
        ("close", json!({ "vaults": [vault.hex()] })),
        ("reopen", json!({})),
    ] {
        let path = format!("/admin/accounts/{id}/{action}");
        assert_eq!(ask(&w, "boss", "POST", &path, body).0, 200, "{action}");
    }
    let (_, record) = section(&w, "boss", "audit");
    let done: Vec<&str> = record["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap())
        .collect();
    assert_eq!(
        done,
        ["reopen", "close", "resume", "suspend", "quota", "accept", "invite"]
    );
    assert_eq!(record["entries"][0]["actor"], "boss");
    assert_eq!(record["entries"][0]["subject"], id);
    let changed = w._rt.block_on(async {
        let pool = sqlx::PgPool::connect(&w.db).await.unwrap();
        sqlx::query("DELETE FROM account_audit")
            .execute(&pool)
            .await
    });
    assert!(changed.is_err());
}

/// What an operator does on the server without the console.
#[test]
fn the_commands_on_the_server_do_the_same() {
    let Some(w) = world() else { return };
    let (ok, said) = service_command(&w, &["invite-account"]);
    assert!(ok, "{said}");
    let line = said.lines().find(|l| l.starts_with("drive-account-"));
    let secret = drive_protocol::account::secret_of(line.unwrap()).unwrap();
    let body = json!({ "secret": secret });
    assert_eq!(ask(&w, "guest", "POST", "/account/accept", body).0, 200);
    let (_, _, vault) = vault_of(&w, "guest");
    let (_, list) = service_command(&w, &["accounts"]);
    let id = list
        .lines()
        .find(|l| l.contains("guest"))
        .and_then(|l| l.split("  ").next())
        .unwrap()
        .to_string();
    let state = || ask(&w, "guest", "GET", "/account", json!(null)).1["state"].clone();
    assert!(service_command(&w, &["suspend-account", &id]).0);
    assert_eq!(state(), "suspended");
    assert!(service_command(&w, &["resume-account", &id]).0);
    let (ok, said) = service_command(&w, &["close-account", &id]);
    assert!(!ok && said.contains("--vault"), "{said}");
    let close = ["close-account", &id, "--vault", &vault.hex()];
    assert!(service_command(&w, &close).0);
    assert_eq!(state(), "closing");
    assert!(service_command(&w, &["reopen-account", &id]).0);
    assert_eq!(state(), "active");
}
