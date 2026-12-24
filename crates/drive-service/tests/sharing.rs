//! Shared folders through the service; see `common`. What a person may do is
//! in signed grants, the list of the service is a second line, and nothing
//! about the other vaults of the owner shows.

mod common;

use std::sync::Arc;

use common::*;
use drive_archive::model::{caps, AuthorityChange, Bootstrap, OpKind, Operation};
use drive_archive::{ErrorKind, Id};
use drive_client::pairing::{complete_pairing, fingerprint, PairingKeys, CODE_VERSION};
use drive_client::sharing::Role;
use drive_client::{create_vault, Session};
use drive_protocol as wire;
use drive_remote::sharing::{approve_member, people, remove_person};
use drive_remote::{Failure, RemoteStore, VaultStore};

fn store_of(w: &World, account: &str, s: &Session) -> RemoteStore {
    let seed: [u8; 32] = hex::decode(&*s.state.device_seed)
        .unwrap()
        .try_into()
        .unwrap();
    w.store(account).with_device(s.state.device(), &seed)
}

fn session_of(remote: RemoteStore, state: drive_client::state::DeviceState) -> Session {
    let vault = state.vault();
    let mut s = Session::open(Arc::new(VaultStore { remote, vault }), state, clock).unwrap();
    s.segment_bytes = 1024 * 1024;
    s
}

/// A shared vault of the account "owner".
fn shared_vault(w: &World) -> (Session, drive_archive::kit::Kit, Id) {
    let mut store = w.store("owner");
    store.new_shared = true;
    let made = create_vault(&store, "desk", clock).unwrap();
    let vault = made.state.vault();
    let seed: [u8; 32] = hex::decode(&*made.state.device_seed)
        .unwrap()
        .try_into()
        .unwrap();
    let remote = w.store("owner").with_device(made.state.device(), &seed);
    (session_of(remote, made.state), made.kit, vault)
}

fn invite(w: &World, owner: &Session, name: &str, role: Role) -> (Id, String) {
    let i = owner.invite(name, role).unwrap();
    store_of(w, "owner", owner)
        .invite(owner.state.vault(), &i)
        .unwrap();
    (i.member, i.code())
}

/// A device of `account` asks to join and shows its code.
fn ask(
    w: &World,
    account: &str,
    vault: Id,
    keys: &PairingKeys,
    capabilities: u64,
) -> Result<(Id, [u8; 32], String), Failure> {
    let remote = w
        .store(account)
        .with_device(keys.device_id, &keys.signing.seed());
    let body = serde_json::to_vec(&wire::CreatePairing {
        vault_id: Some(vault.hex()),
        device_id: keys.device_id.hex(),
        signing_key: hex::encode(keys.signing.public()),
        unwrap_recipient: keys.unwrap_recipient(),
        platform: "linux".into(),
        capabilities,
        code_version: CODE_VERSION,
    })
    .unwrap();
    let created: wire::PairingCreated =
        remote.send("POST", &RemoteStore::path("/pairings"), &body)?;
    let anchor = Bootstrap::open(&created.bootstrap).unwrap().0.trust_anchor;
    let request = Id::parse_hex(&created.request_id).unwrap();
    let code = fingerprint(
        &anchor,
        request,
        keys.device_id,
        &keys.signing.public(),
        &keys.unwrap_recipient(),
    );
    Ok((request, anchor, code))
}

fn finish(
    w: &World,
    account: &str,
    vault: Id,
    keys: &PairingKeys,
    (request, anchor): (Id, [u8; 32]),
) -> Session {
    let remote = || {
        w.store(account)
            .with_device(keys.device_id, &keys.signing.seed())
    };
    let info = remote().get_pairing(request).unwrap();
    let store = Arc::new(VaultStore {
        remote: remote(),
        vault,
    });
    let state = complete_pairing(
        store,
        keys,
        anchor,
        vault,
        Id::parse_hex(info.grant_id.as_deref().unwrap()).unwrap(),
        &wire::b64::decode(info.envelope.as_deref().unwrap()).unwrap(),
        "device",
        clock,
    )
    .unwrap();
    session_of(remote(), state)
}

fn join(w: &World, owner: &mut Session, account: &str, role: Role, device: &str) -> Session {
    let vault = owner.state.vault();
    let keys = PairingKeys::generate();
    let (request, anchor, code) = ask(w, account, vault, &keys, role.caps()).unwrap();
    let remote = store_of(w, "owner", owner);
    approve_member(owner, &remote, request, &code, device).unwrap();
    finish(w, account, vault, &keys, (request, anchor))
}

fn code_of<T: std::fmt::Debug>(r: Result<T, Failure>) -> String {
    problem_code(r)
}

fn get(remote: &RemoteStore, vault: Id, what: &str) -> Result<serde_json::Value, Failure> {
    remote.send(
        "GET",
        &RemoteStore::path(&format!("/vaults/{vault}{what}")),
        &[],
    )
}

#[test]
fn a_person_uses_the_shared_folder_and_finds_nothing_else() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut own, _, main) = new_vault(&w);
    add_file(&mut own, "private.txt", &sample(70_000, "private"));
    let (mut owner, kit, vault) = shared_vault(&w);
    add_file(&mut owner, "plan.txt", b"the plan");

    // Without an invitation there is nothing, and no vault can be made.
    let stranger = w.store("anna");
    assert!(stranger.memberships().unwrap().is_empty());
    let e = create_vault(&w.store("anna"), "x", clock).err().unwrap();
    assert!(e.message.contains("accountDenied"), "{}", e.message);
    let keys = PairingKeys::generate();
    for v in [main, vault] {
        assert_eq!(code_of(ask(&w, "anna", v, &keys, caps::READ)), "notFound");
    }

    // The main vault takes no people.
    let i = own.invite("Anna", Role::Read).unwrap();
    let e = store_of(&w, "owner", &own).invite(main, &i).unwrap_err();
    assert!(e.message.contains("only a shared folder"), "{}", e.message);

    let (_, code) = invite(&w, &owner, "Anna", Role::Contribute);
    let (_, bobs) = invite(&w, &owner, "Bob", Role::Read);
    // The own account needs no invitation, and does not use it up.
    let e = w.store("owner").accept_invitation(&code).unwrap_err();
    assert!(e.message.contains("already"), "{}", e.message);
    let joined = w.store("anna").accept_invitation(&code).unwrap();
    assert_eq!(
        (joined.vault_id, joined.role),
        (vault.hex(), "contribute".into())
    );
    // Again after a lost answer, and never for another account.
    w.store("anna").accept_invitation(&code).unwrap();
    let e = w.store("eve").accept_invitation(&code).unwrap_err();
    assert!(
        e.message.contains("wrong, was used or has ended"),
        "{}",
        e.message
    );
    w.store("bob").accept_invitation(&bobs).unwrap();
    let seen = w.store("anna").memberships().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].vault_id, vault.hex());

    // Membership alone opens nothing: not even with a device of the vault.
    let lone = PairingKeys::generate();
    let remote = w
        .store("anna")
        .with_device(lone.device_id, &lone.signing.seed());
    assert_eq!(code_of(get(&remote, vault, "/head")), "grantDenied");
    let borrowed = store_of(&w, "anna", &owner);
    assert_eq!(code_of(get(&borrowed, vault, "/head")), "grantDenied");
    // Nobody asks for more than the role.
    assert_eq!(
        code_of(ask(&w, "bob", vault, &lone, Role::Contribute.caps())),
        "grantDenied"
    );

    let mut anna = join(&w, &mut owner, "anna", Role::Contribute, "laptop");
    let mut bob = join(&w, &mut owner, "bob", Role::Read, "tablet");
    assert!(bob.catalog.lookup("/plan.txt").is_some());
    anna.reload().unwrap();
    add_file(&mut anna, "from-anna.txt", b"by anna");
    anna.rename("/plan.txt", "plan 2.txt").unwrap();
    anna.trash("/plan 2.txt").unwrap();
    anna.restore_from_trash("/plan 2.txt").unwrap();
    assert_eq!(restore_from_root(&w, &kit, "from-anna.txt"), b"by anna");

    // What stays with an owner device is refused before it is signed.
    let node = anna.resolve("/from-anna.txt").unwrap();
    let e = anna.commit(vec![Operation::new(OpKind::Purge, node)], &[]);
    assert!(e.unwrap_err().message.contains("manage"));
    assert!(anna.invite("Eve", Role::Read).is_err());
    assert!(anna.revoke_device(bob.state.device()).is_err());
    let remote = store_of(&w, "anna", &anna);
    let e = remote.end_membership(vault, Id::random()).unwrap_err();
    assert!(e.message.contains("grantDenied"), "{}", e.message);
    let e = remote.submit_plan(vault, b"x", &[0; 64]).unwrap_err();
    assert!(e.message.contains("grantDenied"), "{}", e.message);
    // A viewer changes nothing.
    bob.reload().unwrap();
    assert!(bob
        .trash("/plan 2.txt")
        .unwrap_err()
        .message
        .contains("contribute"));
    let b = store_of(&w, "bob", &bob);
    let e = b.start_upload(vault, Id::random(), &[100]).unwrap_err();
    assert!(e.to_string().contains("grantDenied"), "{e}");

    // Neither the other vault nor how much the owner stores shows.
    for path in ["/head", "/devices", "/members", "/usage", "/coverage"] {
        assert_eq!(code_of(get(&remote, main, path)), "notFound", "{path}");
        let none = code_of(get(&remote, Id::random(), path));
        assert_eq!(none, "notFound", "{path}");
    }
    let usage = remote.usage(vault).unwrap();
    assert_eq!(
        (usage.used_bytes, usage.quota_bytes),
        (0, wire::UNTOLD_QUOTA)
    );
    let c = remote.coverage(vault).unwrap();
    assert!(c.placement.is_none() && c.database_backup.is_none());
    for t in &c.targets {
        assert!(t.space.is_none() && t.stored.is_none() && t.check.is_none());
        assert!(t.quotas.is_empty() && t.report.is_none());
    }
    // The owner sees both together.
    let together = store_of(&w, "owner", &owner).usage(vault).unwrap();
    assert!(together.used_bytes > 70_000, "{}", together.used_bytes);
    let own_view = store_of(&w, "owner", &own).usage(main).unwrap();
    assert_eq!(own_view.used_bytes, together.used_bytes);

    // Who has access, for everyone who can read.
    let list = people(&bob, &b).unwrap();
    assert_eq!(list["role"], "read");
    let names: Vec<&str> = list["people"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Anna", "Bob"]);

    // A new device of the owner still finds the one main vault by itself.
    let info: wire::ProtocolInfo = w
        .store("owner")
        .send("GET", &RemoteStore::path("/protocol"), &[])
        .unwrap();
    assert_eq!(info.vaults, Some(1));
    // Nothing of the names is at the service.
    let kept = query(
        &w,
        "SELECT string_agg(encode(label, 'escape'), '') FROM vault_members",
    );
    assert!(!kept.contains("Anna"));
}

#[test]
fn the_storage_of_the_owner_counts_shared_folders() {
    let Some(w) = World::configured("", "quota_bytes = 400000\n") else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut own, _, main) = new_vault(&w);
    add_file(&mut own, "a", &sample(250_000, "a"));
    let (mut owner, _, vault) = shared_vault(&w);
    let (_, code) = invite(&w, &owner, "Anna", Role::Contribute);
    w.store("anna").accept_invitation(&code).unwrap();
    let anna = join(&w, &mut owner, "anna", Role::Contribute, "laptop");
    let e = store_of(&w, "anna", &anna)
        .start_upload(vault, Id::random(), &[300_000])
        .unwrap_err();
    let said = e.to_string();
    assert!(said.contains("quotaExceeded"), "{said}");
    assert!(
        !said.contains("400000") && !format!("{e:?}").contains("usedBytes"),
        "{e:?}"
    );
    // The other way round too.
    store_of(&w, "anna", &anna)
        .start_upload(vault, Id::random(), &[100_000])
        .unwrap();
    let e = store_of(&w, "owner", &own)
        .start_upload(main, Id::random(), &[100_000])
        .unwrap_err();
    assert!(e.to_string().contains("quotaExceeded"), "{e}");
}

/// A person in the folder of an owner whose account is suspended reads on, adds
/// nothing, and is not told why. Their own vault is none of it.
#[test]
fn the_people_of_a_suspended_owner_read_and_add_nothing() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut owner, _, vault) = shared_vault(&w);
    let (_, code) = invite(&w, &owner, "Anna", Role::Contribute);
    w.store("anna").accept_invitation(&code).unwrap();
    let anna = join(&w, &mut owner, "anna", Role::Contribute, "laptop");
    let remote = store_of(&w, "anna", &anna);
    w.sql("UPDATE accounts SET suspended_at = now()");
    let refused = remote.start_upload(vault, Id::random(), &[1000]);
    let said = format!("{:?}", refused.unwrap_err());
    assert!(said.contains("ownerStorageClosed"), "{said}");
    assert!(!said.to_lowercase().contains("suspend"), "{said}");
    assert!(remote.head(vault).is_ok());
    // The owner still removes a person, and invites nobody.
    let i = owner.invite("Ben", Role::Read).unwrap();
    let refused = store_of(&w, "owner", &owner).invite(vault, &i);
    assert!(refused.unwrap_err().message.contains("accountSuspended"));
    let there = people(&owner, &store_of(&w, "owner", &owner)).unwrap();
    let member = there["people"][0]["member"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let member = Id::parse_hex(&member).unwrap_or_else(|_| panic!("{there}"));
    let remote = store_of(&w, "owner", &owner);
    remove_person(&mut owner, &remote, member).unwrap();
}

/// The outcome of a forged pairing, for a shared folder.
#[test]
fn forged_pairings_and_replaced_roles_are_refused() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut owner, _, vault) = shared_vault(&w);
    let remote = store_of(&w, "owner", &owner);
    let (_, code) = invite(&w, &owner, "Anna", Role::Read);
    let (_, bobs) = invite(&w, &owner, "Bob", Role::Contribute);
    w.store("anna").accept_invitation(&code).unwrap();
    w.store("bob").accept_invitation(&bobs).unwrap();
    let before = owner.head();

    // The service puts keys of its own in the place of those of the device.
    let (keys, forged) = (PairingKeys::generate(), PairingKeys::generate());
    let (request, _, shown) = ask(&w, "anna", vault, &keys, caps::READ).unwrap();
    w.sql(&format!(
        "UPDATE pairings SET signing_key = '\\x{}', unwrap_recipient = '{}'",
        hex::encode(forged.signing.public()),
        forged.unwrap_recipient()
    ));
    let e = approve_member(&mut owner, &remote, request, &shown, "x").unwrap_err();
    assert!(e.message.contains("codes did not match"), "{}", e.message);

    // It presents a request of its own as one of Anna.
    let (theirs, _, _) = ask(&w, "bob", vault, &forged, Role::Contribute.caps()).unwrap();
    w.sql(
        "UPDATE pairings SET member_id = (SELECT member_id FROM vault_members WHERE role = 'read')",
    );
    let e = approve_member(&mut owner, &remote, theirs, &shown, "x").unwrap_err();
    assert!(e.message.contains("other rights"), "{}", e.message);

    // It raises the role of Anna.
    w.sql("UPDATE vault_members SET role = 'manage' WHERE role = 'read'");
    let more = PairingKeys::generate();
    let (request, _, shown) = ask(&w, "anna", vault, &more, caps::ALL).unwrap();
    let e = approve_member(&mut owner, &remote, request, &shown, "x").unwrap_err();
    assert!(
        e.message.contains("another role or person"),
        "{}",
        e.message
    );

    // None of it changed the vault, and the entry of the service alone gives
    // nothing to a device.
    owner.reload().unwrap();
    assert_eq!(owner.head(), before);
    w.sql("UPDATE pairings SET state = 'approved'");
    let lone = w
        .store("anna")
        .with_device(more.device_id, &more.signing.seed());
    assert_eq!(code_of(get(&lone, vault, "/head")), "grantDenied");

    // An invitation that ended or was taken back lets nobody in.
    let (member, late) = invite(&w, &owner, "Carl", Role::Read);
    remote.end_membership(vault, member).unwrap();
    assert!(w.store("carl").accept_invitation(&late).is_err());
    let (_, old) = invite(&w, &owner, "Carl", Role::Read);
    w.sql(
        "UPDATE vault_members SET expires_at = now() - interval '1 second' WHERE state = 'invited'",
    );
    assert!(w.store("carl").accept_invitation(&old).is_err());
}

/// The outcomes of a removed person and of an old catalog, for a shared
/// folder.
#[test]
fn a_removed_person_loses_every_device_and_an_old_catalog_is_a_rollback() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut owner, _, vault) = shared_vault(&w);
    add_file(&mut owner, "one.txt", b"one");
    let remote = store_of(&w, "owner", &owner);
    for (name, account) in [("Anna", "anna"), ("Bob", "bob")] {
        let (_, code) = invite(&w, &owner, name, Role::Contribute);
        w.store(account).accept_invitation(&code).unwrap();
    }
    let mut laptop = join(&w, &mut owner, "anna", Role::Contribute, "laptop");
    let mut phone = join(&w, &mut owner, "anna", Role::Contribute, "phone");
    let mut bob = join(&w, &mut owner, "bob", Role::Contribute, "pc");
    let anna = owner
        .people()
        .into_iter()
        .find(|p| p.name == "Anna")
        .unwrap();
    assert_eq!(anna.devices.len(), 2);
    let (epoch, number) = (owner.state.access_epoch, owner.head().0);

    assert_eq!(remove_person(&mut owner, &remote, anna.member).unwrap(), 2);
    // One revision for both, with new keys.
    assert_eq!(owner.head().0, number + 1);
    assert_eq!(owner.state.access_epoch, epoch + 1);
    add_file(&mut owner, "two.txt", b"two");
    bob.reload().unwrap();
    assert!(bob.catalog.lookup("/two.txt").is_some());

    // Both devices learn it from the signed history.
    for s in [&mut laptop, &mut phone] {
        let e = s.reload().unwrap_err();
        assert_eq!(e.kind, ErrorKind::Removed, "{}", e.message);
    }
    // The word of the service brings nobody back.
    w.sql("UPDATE vault_members SET state = 'active'");
    let r = store_of(&w, "anna", &laptop);
    assert_eq!(code_of(get(&r, vault, "/head")), "grantDenied");
    assert_eq!(code_of(get(&r, vault, "/envelopes")), "grantDenied");
    let list = people(&owner, &remote).unwrap();
    assert_eq!(list["people"].as_array().unwrap().len(), 2);
    w.sql("UPDATE vault_members SET state = 'removed' WHERE account LIKE '%anna'");
    let list = people(&owner, &remote).unwrap();
    assert_eq!(list["people"].as_array().unwrap().len(), 1);

    // A person who leaves has no more answers, and the owner is told.
    w.store("bob").leave(vault).unwrap();
    assert_eq!(
        code_of(get(&store_of(&w, "bob", &bob), vault, "/head")),
        "notFound"
    );
    let list = people(&owner, &remote).unwrap();
    assert_eq!(list["people"][0]["mustRemove"], true);
    w.sql("UPDATE vault_members SET state = 'active' WHERE account LIKE '%bob'");

    // The service hides the newest revision: who saw it calls it a rollback.
    bob.reload().unwrap();
    add_file(&mut owner, "three.txt", b"three");
    bob.reload().unwrap();
    let head = owner.head().0;
    w.sql(&format!("DELETE FROM export_jobs WHERE number = {head}"));
    w.sql(&format!("DELETE FROM revisions WHERE number = {head}"));
    let e = Session::open(
        Arc::new(VaultStore {
            remote: store_of(&w, "bob", &bob),
            vault,
        }),
        bob.state.clone(),
        clock,
    )
    .err()
    .expect("a rollback");
    assert!(e.message.contains("security warning"), "{}", e.message);
}

#[test]
fn a_person_with_manage_acts_for_the_owner_but_not_against_them() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut owner, _, vault) = shared_vault(&w);
    for (name, account, role) in [("Mia", "mia", Role::Manage), ("Bob", "bob", Role::Read)] {
        let (_, code) = invite(&w, &owner, name, role);
        w.store(account).accept_invitation(&code).unwrap();
    }
    let mut mia = join(&w, &mut owner, "mia", Role::Manage, "laptop");
    let mut bob = join(&w, &mut owner, "bob", Role::Read, "phone");
    let remote = store_of(&w, "mia", &mia);
    mia.reload().unwrap();
    // She invites, and removes people.
    let i = mia.invite("Carl", Role::Read).unwrap();
    remote.invite(vault, &i).unwrap();
    let member = bob.own_person().unwrap().1;
    assert_eq!(remove_person(&mut mia, &remote, member).unwrap(), 1);
    assert!(bob.reload().is_err());

    // Not the owner, and not the recovery key; also past the own client.
    let desk = owner.state.device();
    let e = mia.revoke_device(desk).unwrap_err();
    assert!(e.message.contains("only the owner"), "{}", e.message);
    let e = mia.begin_recovery_change(Vec::new()).err().unwrap();
    assert!(e.message.contains("only the owner"), "{}", e.message);
    let grant = mia
        .history
        .head()
        .unwrap()
        .state
        .grants
        .values()
        .find(|g| g.grant.device_id == desk)
        .unwrap()
        .grant
        .grant_id;
    let head = mia.head();
    for change in [
        AuthorityChange::Revocation {
            vault_id: vault,
            grant_id: grant,
        },
        AuthorityChange::RecoveryPin {
            vault_id: vault,
            recovery_epoch: 9,
            recipient: drive_archive::crypto::Identity::generate()
                .recipient()
                .text(),
        },
    ] {
        let e = mia.commit_authority(vec![change]).unwrap_err();
        assert!(e.message.contains("only the owner"), "{}", e.message);
        mia.reload().unwrap();
        assert_eq!(mia.head(), head);
    }

    // The owner removes her, and the keys of the folder change hands.
    owner.reload().unwrap();
    let before = owner.history.head().unwrap().state.owner_key;
    let her = mia.own_person().unwrap().1;
    let own = store_of(&w, "owner", &owner);
    remove_person(&mut owner, &own, her).unwrap();
    assert_ne!(owner.history.head().unwrap().state.owner_key, before);
    assert_eq!(mia.reload().unwrap_err().kind, ErrorKind::Removed);
}

/// Workers, provisional previews and the content index of a shared folder:
/// each needs the grant, and a person learns nothing of the owner's worker.
#[test]
fn a_person_gives_no_orders_and_publishes_no_derivatives() {
    use drive_client::pending::Pending;
    use drive_protocol::worker::{Kind, Note, Order};
    use drive_remote::workers::send_order;
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (own, _, main) = new_vault(&w);
    let (mut owner, _, vault) = shared_vault(&w);
    for (who, role) in [
        ("anna", Role::Contribute),
        ("bob", Role::Read),
        ("mia", Role::Manage),
    ] {
        let (_, code) = invite(&w, &owner, who, role);
        w.store(who).accept_invitation(&code).unwrap();
    }
    let anna = join(&w, &mut owner, "anna", Role::Contribute, "laptop");
    let mut bob = join(&w, &mut owner, "bob", Role::Read, "tablet");
    let mut mia = join(&w, &mut owner, "mia", Role::Manage, "desk");
    // A worker of the owner joins the folder as every device does.
    let keys = PairingKeys::generate();
    let derive = caps::READ | caps::DERIVE;
    let (request, anchor, code) = ask(&w, "owner", vault, &keys, derive).unwrap();
    let mine = store_of(&w, "owner", &owner);
    drive_remote::approve_pairing(&mut owner, &mine, request, &code, "cellar", Some(derive))
        .unwrap();
    let worker = finish(&w, "owner", vault, &keys, (request, anchor));
    let cellar = worker.state.device();
    for s in [&mut bob, &mut mia] {
        s.refresh().unwrap();
    }

    let pause = serde_json::json!({"mode": "pause"});
    let (n, _) = send_order(&owner, &mine, cellar, &pause).unwrap();
    assert_eq!(mine.workers(vault).unwrap().len(), 1);
    let order = |s: &Session, number: u64| {
        let (note, signature) = Note::write(
            Kind::Order,
            (vault, cellar, s.state.device()),
            number,
            &Order::default().encode(),
            &s.keys.device,
            &s.keys.scope_access.recipient(),
        )
        .unwrap();
        serde_json::to_vec(&wire::SignedNote { note, signature }).unwrap()
    };
    let put = |remote: &RemoteStore, body: &[u8]| {
        let path = format!("/vaults/{vault}/workers/{cellar}/order");
        remote.send::<serde_json::Value>("PUT", &RemoteStore::path(&path), body)
    };
    for (who, s) in [("anna", &anna), ("bob", &bob)] {
        let remote = store_of(&w, who, s);
        let refused = code_of(put(&remote, &order(s, n + 1)));
        assert_eq!(refused, "grantDenied", "{who}");
        // Not even that there is a worker.
        assert!(remote.workers(vault).unwrap().is_empty(), "{who}");
        // The own vault of the owner is none for them, by these ways too.
        for what in ["/workers", "/pending-previews", "/fragments?after="] {
            assert_eq!(code_of(get(&remote, main, what)), "notFound", "{what}");
        }
    }
    // The devices of a person with manage are owner devices of the folder.
    let theirs = store_of(&w, "mia", &mia);
    send_order(&mia, &theirs, cellar, &pause).unwrap();
    assert_eq!(theirs.workers(vault).unwrap().len(), 1);

    // A contributor uploads, and has no right to publish a derivative.
    let operation = Id::random();
    let remote = store_of(&w, "anna", &anna);
    let info = remote.start_upload(vault, operation, &[1000]).unwrap();
    let upload = Id::parse_hex(&info.session_id).unwrap();
    let preview = |s: &Session| {
        s.seal_pending(&Pending {
            operation,
            version: Id::random(),
            folder: s.state.root(),
            name: "beach.jpg".into(),
            size: 1000,
            device: s.state.device(),
            width: 320,
            height: 200,
            jpeg: [&[0xff, 0xd8, 0xff][..], &[7; 500]].concat(),
        })
        .unwrap()
    };
    let e = remote.put_pending(upload, preview(&anna)).unwrap_err();
    assert!(e.message.contains("derive"), "{e}");
    let b = store_of(&w, "bob", &bob);
    assert!(b.put_pending(upload, preview(&bob)).is_err());
    assert!(mine.pending_previews(vault).unwrap().is_empty());

    // What a reader may read ends with the removal.
    b.pending_previews(vault).unwrap();
    b.fragments(vault, "").unwrap();
    owner.reload().unwrap();
    let person = owner.people().into_iter().find(|p| p.name == "bob");
    remove_person(&mut owner, &mine, person.unwrap().member).unwrap();
    for what in ["/workers", "/pending-previews", "/fragments?after="] {
        let code = code_of(get(&b, vault, what));
        assert!(
            ["notFound", "grantDenied"].contains(&code.as_str()),
            "{what}: {code}"
        );
    }
    drop(own);
}
