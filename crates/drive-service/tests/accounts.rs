//! Accounts with storage of their own; see `common`. How one comes, is
//! suspended, closes and takes everything along, and that none of it reaches
//! another account.

mod common;

use std::collections::BTreeSet;
use std::fs;

use common::*;
use drive_archive::{layout, Digest, Id};
use drive_client::{create_vault, Session};
use serde_json::{json, Value};

const QUICK: &str = "staging_cleanup_seconds = 1\n";

fn world() -> Option<World> {
    let w = World::configured(HOSTED, QUICK);
    if w.is_none() {
        skip("no test database");
    }
    w
}

fn code(answer: &(u16, Value)) -> &str {
    answer.1["code"].as_str().unwrap_or_default()
}

fn account_id(w: &World, subject: &str) -> String {
    let (_, said) = ask(w, "boss", "GET", "/admin/accounts", json!(null));
    let all = said["accounts"].as_array().unwrap();
    let one = all.iter().find(|a| a["subject"] == subject);
    one.unwrap_or_else(|| panic!("{said}"))["accountId"]
        .as_str()
        .unwrap()
        .into()
}

fn change(w: &World, subject: &str, action: &str, body: Value) -> (u16, Value) {
    let path = format!("/admin/accounts/{}/{action}", account_id(w, subject));
    ask(w, "boss", "POST", &path, body)
}

fn try_file(s: &mut Session, name: &str, data: &[u8]) -> Result<(), String> {
    use drive_archive::model::{OpKind, Operation};
    let staged = s
        .stage_bytes(data, 1_700_000_000_000_000_000, name)
        .map_err(|e| e.message)?;
    let mut op = Operation::new(OpKind::CreateFile, Id::random());
    op.parent_id = Some(s.state.root());
    op.name = Some(name.as_bytes().to_vec());
    op.version_id = Some(staged.version_id);
    op.manifest_digest = Some(staged.manifest_digest);
    s.commit(vec![op], &[staged])
        .map(|_| ())
        .map_err(|e| e.message)
}

/// The files that the account export lists, each fetched and compared.
fn export(w: &World, subject: &str, vault: Id, to: &std::path::Path) -> usize {
    let mut after = String::new();
    let mut n = 0;
    loop {
        let path = format!("/account/exports/{vault}{after}");
        let (status, page) = ask(w, subject, "GET", &path, json!(null));
        assert_eq!(status, 200, "{page}");
        for f in page["files"].as_array().unwrap() {
            let key = f["key"].as_str().unwrap();
            let url = format!(
                "{}{}/account/exports/{vault}/file?key={key}",
                w.service.url,
                drive_protocol::PREFIX
            );
            let mut bytes = Vec::new();
            let got = ureq::get(&url)
                .set("authorization", &format!("Bearer {}", w.idp.token(subject)))
                .call()
                .unwrap();
            std::io::Read::read_to_end(&mut got.into_reader(), &mut bytes).unwrap();
            assert_eq!(Digest::of(&bytes).hex(), f["digest"].as_str().unwrap());
            let path = to.join(key);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
            n += 1;
        }
        match page["next"].as_str() {
            Some(k) => after = format!("?after={k}"),
            None => return n,
        }
    }
}

#[test]
fn an_invitation_works_once_and_every_wrong_code_gets_one_refusal() {
    let Some(w) = world() else { return };
    // Without an invitation nothing is made and nothing is learned.
    let refused = create_vault(&w.store("guest"), "desk", clock).map(|_| ());
    assert!(refused.unwrap_err().message.contains("accountDenied"));
    let hidden = ask(&w, "guest", "GET", "/storage", json!(null));
    assert_eq!((hidden.0, code(&hidden)), (403, "accountDenied"));
    let info = ask(&w, "guest", "GET", "/account", json!(null)).1;
    assert_eq!(
        (&info["state"], &info["hosted"]),
        (&json!("none"), &json!(true))
    );

    let secret = invite_account(&w, Some(5_000_000));
    // Only the digest is kept.
    let raw = hex::decode(&secret).unwrap();
    let kept = query(
        &w,
        "SELECT string_agg(i::text, ' ') FROM account_invitations i",
    );
    assert!(!kept.contains(&secret) && kept.contains(&Digest::of(&raw).hex()));

    let late = invite_account(&w, None);
    w.sql(&format!(
        "UPDATE account_invitations SET expires_at = now() WHERE secret_digest = '\\x{}'",
        Digest::of(&hex::decode(&late).unwrap()).hex()
    ));
    let withdrawn = invite_account(&w, None);
    let open = ask(&w, "boss", "GET", "/admin/accounts", json!(null)).1;
    let newest = open["invitations"].as_array().unwrap().last().unwrap();
    let id = newest["invitationId"].as_str().unwrap();
    let path = format!("/admin/invitations/{id}/withdraw");
    assert_eq!(ask(&w, "boss", "POST", &path, json!({})).0, 200);

    let accept = |who: &str, secret: &str| {
        ask(
            &w,
            who,
            "POST",
            "/account/accept",
            json!({ "secret": secret }),
        )
    };
    let mut refusals = BTreeSet::new();
    for wrong in [&"00".repeat(32), &late, &withdrawn, "short"] {
        refusals.insert(format!("{:?}", accept("guest", wrong)));
    }
    assert_eq!(accept("guest", &secret).1["quotaBytes"], 5_000_000);
    // A repeat of the same account is the same; another account gets nothing.
    assert_eq!(accept("guest", &secret).0, 200);
    refusals.insert(format!("{:?}", accept("stranger", &secret)));
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    assert!(refusals.first().unwrap().contains("notFound"));

    // Somebody with an account does not use a code up.
    let next = invite_account(&w, None);
    let again = accept("guest", &next);
    assert_eq!((again.0, code(&again)), (409, "alreadyAccount"));
    assert_eq!(accept("friend", &next).0, 200);

    // The invited one stores, and the quota is of the account: two vaults
    // together do not hold more.
    let (mut one, _, _) = vault_of(&w, "guest");
    let (mut two, _, _) = vault_of(&w, "guest");
    add_file(&mut one, "a", &sample(3_000_000, "a"));
    let full = try_file(&mut two, "b", &sample(3_000_000, "b")).unwrap_err();
    assert!(full.contains("quotaExceeded"), "{full}");
}

#[test]
fn a_suspended_account_reads_exports_and_revokes_but_stores_nothing() {
    let Some(w) = world() else { return };
    account(&w, "guest", None);
    let (mut s, kit, vault) = vault_of(&w, "guest");
    add_file(&mut s, "kept", &sample(5000, "kept"));
    assert_eq!(change(&w, "guest", "suspend", json!({})).0, 200);
    assert_eq!(
        ask(&w, "guest", "GET", "/account", json!(null)).1["state"],
        "suspended"
    );

    let refused = try_file(&mut s, "new", b"new").unwrap_err();
    assert!(refused.contains("accountSuspended"), "{refused}");
    let vault_too = create_vault(&w.store("guest"), "desk", clock).map(|_| ());
    assert!(vault_too.unwrap_err().message.contains("accountSuspended"));
    // Its own files stay in reach, and so does every change without a file.
    s.mkdir("/still").unwrap();
    s.rename("/kept", "renamed").unwrap();
    s.trash("/renamed").unwrap();
    s.restore_from_trash("/renamed").unwrap();
    assert_eq!(restore_from_root(&w, &kit, "renamed"), sample(5000, "kept"));
    let to = w.dir.path().join("export");
    assert!(export(&w, "guest", vault, &to) >= 4);

    assert_eq!(change(&w, "guest", "resume", json!({})).0, 200);
    try_file(&mut s, "new", b"new").unwrap();
}

#[test]
fn a_member_of_a_folder_is_no_account_with_storage() {
    let Some(w) = world() else { return };
    account(&w, "guest", None);
    let (_, _, vault) = vault_of(&w, "guest");
    // The second line of the service, without the pairing of a device.
    w.sql("UPDATE vaults SET shared = true");
    w.sql(&format!(
        "INSERT INTO vault_members (member_id, vault_id, role, \
         label, secret_digest, state, account, expires_at) VALUES ('\\x{}', '\\x{vault}', \
         'contribute', '', '\\x01', 'active', '{}|friend', now())",
        Id::random().hex(),
        w.idp.issuer
    ));
    // A member is no account with storage, and needs no invitation to be one.
    let friend = ask(&w, "friend", "GET", "/account", json!(null)).1;
    assert_eq!(friend["state"], "none");
    let there = ask(&w, "friend", "GET", "/memberships", json!(null)).1;
    assert_eq!(there["vaults"].as_array().unwrap().len(), 1);
    // The folder is not theirs to export.
    let path = format!("/account/exports/{vault}");
    assert_eq!(ask(&w, "friend", "GET", &path, json!(null)).0, 404);
}

/// Every table that names a vault loses the rows of a closed account, and no
/// row and no object of another account changes.
#[test]
fn a_closure_waits_deletes_all_of_one_account_and_nothing_of_another() {
    let Some(w) = world() else { return };
    account(&w, "guest", None);
    account(&w, "other", None);
    let (mut s, kit, vault) = vault_of(&w, "guest");
    let (mut o, other_kit, other) = vault_of(&w, "other");
    add_file(&mut s, "mine", &sample(50_000, "mine"));
    add_file(&mut o, "theirs", &sample(50_000, "theirs"));

    // It names what is lost.
    let wrong = ask(
        &w,
        "guest",
        "POST",
        "/account/close",
        json!({ "vaults": [] }),
    );
    assert_eq!((wrong.0, code(&wrong)), (409, "vaultsChanged"));
    let theirs = json!({ "vaults": [vault.hex(), other.hex()] });
    assert_eq!(ask(&w, "guest", "POST", "/account/close", theirs).0, 409);
    let mine = json!({ "vaults": [vault.hex()] });
    let closing = ask(&w, "guest", "POST", "/account/close", mine.clone()).1;
    assert_eq!(closing["state"], "closing");
    let days = closing["closing"]["after"].as_u64().unwrap()
        - closing["closing"]["since"].as_u64().unwrap();
    assert_eq!(days, 30 * 86400);

    // It waits: everything is there and readable, and it can be taken back.
    w.service.rounds("staging", 2);
    assert!(try_file(&mut s, "new", b"new")
        .unwrap_err()
        .contains("accountClosing"));
    assert_eq!(restore_from_root(&w, &kit, "mine"), sample(50_000, "mine"));
    let back = ask(&w, "guest", "POST", "/account/reopen", json!({})).1;
    assert_eq!(back["state"], "active");
    try_file(&mut s, "new", b"new").unwrap();

    // One that an administrator asked for is not taken back by the account.
    assert_eq!(change(&w, "guest", "close", mine).0, 200);
    let no = ask(&w, "guest", "POST", "/account/reopen", json!({}));
    assert_eq!((no.0, code(&no)), (403, "administratorClosed"));

    let count = |vault: Id| -> usize {
        let all = every_file(&w.target);
        all.iter().filter(|p| p.contains(&vault.hex())).count()
    };
    let before = count(other);
    assert!(count(vault) > 4);
    w.sql("UPDATE accounts SET close_after = now() WHERE closing_since IS NOT NULL");
    until("the objects of the closed account are gone", || {
        count(vault) == 0
    });
    assert_eq!(count(other), before);
    assert!(s.refresh().is_err());

    // No table keeps a row of the vault, but for the record of what was
    // deleted and the keys that are looked for once more.
    let tables = query(
        &w,
        "SELECT string_agg(table_name, ' ' ORDER BY table_name) FROM information_schema.columns \
         WHERE column_name = 'vault_id' AND table_schema = 'public'",
    );
    for t in tables.split(' ') {
        let n = query(
            &w,
            &format!("SELECT count(*)::text FROM {t} WHERE vault_id = '\\x{vault}'"),
        );
        let stays = ["deletion_log", "closure_keys", "staging_removed"].contains(&t);
        assert!(n == "0" || stays, "{t} keeps {n} rows");
    }
    assert_eq!(query(&w, "SELECT count(*)::text FROM segment_attempts a WHERE NOT EXISTS (SELECT 1 FROM upload_sessions s WHERE s.session_id = a.session_id)"), "0");
    try_file(&mut o, "more", b"more").unwrap();
    assert_eq!(
        restore_from_root(&w, &other_kit, "theirs"),
        sample(50_000, "theirs")
    );
    // Closed is like never invited, until a new invitation.
    let now = ask(&w, "guest", "GET", "/account", json!(null)).1;
    assert_eq!(now["state"], "none");
    account(&w, "guest", None);
    assert_eq!(
        ask(&w, "guest", "GET", "/account", json!(null)).1["vaults"],
        json!([])
    );

    // A copy that was on its way is found an hour later.
    let late = w.target.join(layout::bootstrap_key(&vault));
    fs::create_dir_all(late.parent().unwrap()).unwrap();
    fs::write(&late, b"late").unwrap();
    w.sql("UPDATE closure_keys SET gone_at = now() - interval '2 hours'");
    until("the late copy is gone", || !late.exists());
    until("nothing is left to look for", || {
        query(&w, "SELECT count(*)::text FROM closure_keys") == "0"
    });
}

fn every_file(root: &std::path::Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut open = vec![root.to_path_buf()];
    while let Some(d) = open.pop() {
        for e in fs::read_dir(d).into_iter().flatten().flatten() {
            if e.path().is_dir() {
                open.push(e.path());
            } else {
                out.push(e.path().display().to_string());
            }
        }
    }
    out
}

/// A closure that was taken back after the last backup does not run because
/// the database is older than that.
#[test]
fn a_restored_database_begins_the_waiting_time_again() {
    let Some(mut w) = world() else { return };
    account(&w, "guest", None);
    let (_, _, vault) = vault_of(&w, "guest");
    ask(
        &w,
        "guest",
        "POST",
        "/account/close",
        json!({ "vaults": [vault.hex()] }),
    );
    w.sql(
        "UPDATE accounts SET closing_since = now() - interval '31 days', \
         close_after = now() - interval '1 day' WHERE closing_since IS NOT NULL",
    );
    w.service.stop();
    // The service sees another timeline of the database.
    w.sql("UPDATE service_state SET value = 'another' WHERE name = 'timeline'");
    w.service.restart("");
    w.service.wait_ready();
    w.service.rounds("staging", 2);
    let now = ask(&w, "guest", "GET", "/account", json!(null)).1;
    assert_eq!(now["state"], "closing", "{now}");
    assert!(now["closing"]["after"].as_u64().unwrap() > clock() + 29 * 86400);
}

/// Without the setting for several accounts nobody can take a closure back, so
/// none ends, and the whole waiting time begins when the setting is back.
#[test]
fn a_closure_does_not_end_where_nobody_can_take_it_back() {
    let Some(mut w) = world() else { return };
    account(&w, "guest", None);
    let (_, _, vault) = vault_of(&w, "guest");
    let mine = json!({ "vaults": [vault.hex()] });
    assert_eq!(ask(&w, "guest", "POST", "/account/close", mine).0, 200);
    w.service.stop();
    w.sql(
        "UPDATE accounts SET closing_since = now() - interval '31 days', \
         close_after = now() - interval '1 day' WHERE closing_since IS NOT NULL",
    );
    let with = fs::read_to_string(&w.service.config).unwrap();
    assert!(with.contains(HOSTED));
    fs::write(&w.service.config, with.replace(HOSTED, "")).unwrap();
    w.service.restart("");
    w.service.wait_ready();
    w.service.rounds("staging", 2);
    let there = "SELECT count(*)::text FROM vaults";
    assert_eq!(query(&w, there), "1");

    fs::write(&w.service.config, with).unwrap();
    w.service.restart("");
    w.service.wait_ready();
    w.service.rounds("staging", 2);
    let now = ask(&w, "guest", "GET", "/account", json!(null)).1;
    assert_eq!(now["state"], "closing", "{now}");
    assert!(now["closing"]["after"].as_u64().unwrap() > clock() + 29 * 86400);
}

/// The export of an account restores with the published readers and the kit
/// alone, and its records hold no secret.
#[test]
fn the_data_export_restores_with_the_kit_alone() {
    let Some(w) = world() else { return };
    account(&w, "guest", None);
    account(&w, "other", None);
    let (mut s, kit, vault) = vault_of(&w, "guest");
    let (_, _, other) = vault_of(&w, "other");
    add_file(&mut s, "letter", &sample(2_500_000, "letter"));
    let to = w.dir.path().join("export");
    export(&w, "guest", vault, &to);

    // The service, its database and its storage are gone.
    let kit_path = w.dir.path().join("kit");
    fs::write(&kit_path, kit.render(None, None)).unwrap();
    for (what, out) in [
        ("rust", restore_from(&reader(), &w, &kit_path, &to)),
        (
            "go",
            go_reader(&w).and_then(|g| restore_from(&g, &w, &kit_path, &to)),
        ),
    ] {
        let Some(out) = out else { continue };
        let all = restored(&out);
        let letter = all.iter().find(|(name, _)| name.ends_with("letter"));
        assert_eq!(letter.unwrap().1, &sample(2_500_000, "letter"), "{what}");
    }

    // Nobody else gets it, and no path leads out of the vault.
    let path = |v: Id| format!("/account/exports/{v}");
    assert_eq!(ask(&w, "other", "GET", &path(vault), json!(null)).0, 404);
    assert_eq!(ask(&w, "guest", "GET", &path(other), json!(null)).0, 404);
    for key in [
        layout::bootstrap_key(&other),
        "../../service.toml".into(),
        "archive/target.json".into(),
    ] {
        let one = format!("/account/exports/{vault}/file?key={key}");
        assert_eq!(ask(&w, "guest", "GET", &one, json!(null)).0, 404, "{key}");
    }

    let (status, records) = ask(&w, "guest", "GET", "/account/records", json!(null));
    assert_eq!(status, 200);
    assert_eq!(records["subject"], "guest");
    assert_eq!(records["vaults"][0]["vaultId"], vault.hex());
    assert!(!records["revisions"].as_array().unwrap().is_empty());
    let text = records.to_string();
    assert!(
        !text.contains(&other.hex()) && !text.contains("boss"),
        "{text}"
    );
}

fn restore_from(
    bin: &std::path::Path,
    w: &World,
    kit: &std::path::Path,
    root: &std::path::Path,
) -> Option<std::path::PathBuf> {
    let out = w
        .dir
        .path()
        .join(format!("restored-{}", Id::random().hex()));
    let done = std::process::Command::new(bin)
        .args(["restore", "--key-file"])
        .arg(kit)
        .arg("--source")
        .arg(root)
        .arg("--output")
        .arg(&out)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&done.stderr).to_string();
    assert!(done.status.success(), "{said}");
    Some(out)
}

/// A deployment of one owner has nothing of all this, also when its database
/// comes from before the step.
#[test]
fn a_deployment_of_one_owner_stays_as_it_was() {
    let Some(mut w) = World::new() else {
        return skip("no test database");
    };
    let (mut s, kit, vault) = new_vault(&w);
    add_file(&mut s, "old", &sample(5000, "old"));
    w.service.stop();
    for sql in [
        "DROP TABLE accounts, account_invitations, administrators, account_audit, \
         customer_targets, closure_keys, fetch_files, fetches",
        "DROP FUNCTION keep_account_audit",
        "DROP INDEX vaults_by_account",
        "UPDATE service_state SET value = '18' WHERE name = 'schema_step'",
    ] {
        w.sql(sql);
    }
    w.service.restart("");
    w.service.wait_ready();
    try_file(&mut s, "new", b"new").unwrap();
    assert_eq!(restore_from_root(&w, &kit, "old"), sample(5000, "old"));
    let storage = ask(&w, "owner", "GET", "/storage", json!(null)).1;
    assert!(storage.get("arrangement").is_none(), "{storage}");
    let info = ask(&w, "owner", "GET", "/account", json!(null)).1;
    assert_eq!(
        (&info["hosted"], &info["state"], &info["administrator"]),
        (&json!(false), &json!("active"), &json!(false))
    );
    let stranger = create_vault(&w.store("guest"), "desk", clock).map(|_| ());
    assert!(stranger.unwrap_err().message.contains("accountDenied"));
    // The first account is no administrator, and nothing here closes it.
    let console = ask(&w, "owner", "GET", "/admin/accounts", json!(null));
    assert_eq!((console.0, code(&console)), (403, "administratorRequired"));
    let close = ask(
        &w,
        "owner",
        "POST",
        "/account/close",
        json!({ "vaults": [vault.hex()] }),
    );
    assert_eq!((close.0, code(&close)), (409, "notHosted"));
    // The export is for every account.
    assert!(export(&w, "owner", vault, &w.dir.path().join("export")) >= 4);

    // With the setting the owner keeps everything and is an account.
    w.service.stop();
    change_config(&w, "[limits]", &format!("{HOSTED}[limits]"));
    w.service.restart("");
    w.service.wait_ready();
    try_file(&mut s, "newer", b"newer").unwrap();
    let info = ask(&w, "owner", "GET", "/account", json!(null)).1;
    assert_eq!(
        (&info["hosted"], &info["state"]),
        (&json!(true), &json!("active"))
    );
}
