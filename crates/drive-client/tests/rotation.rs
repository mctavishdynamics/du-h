//! Removing a device: the new access epoch, who can read what, and what a
//! removed or a waiting device is told.

use std::sync::Arc;

use drive_archive::model::caps;
use drive_archive::{ErrorKind, Id};
use drive_client::pairing::{self, PairingKeys, PairingRequest};
use drive_client::state::DeviceState;
use drive_client::store::{DeviceEnvelope, Store};
use drive_client::{create_vault, system_clock, MemoryStore, Session};

struct Vault {
    store: MemoryStore,
    anchor: [u8; 32],
    owner: Session,
}

fn vault() -> Vault {
    let store = MemoryStore::new("memory");
    let created = create_vault(&store, "owner", system_clock).unwrap();
    let anchor = created.kit.trust_anchor;
    let owner = Session::open(Arc::new(store.clone()), created.state, system_clock).unwrap();
    Vault {
        store,
        anchor,
        owner,
    }
}

fn open(v: &Vault, state: DeviceState) -> drive_client::Result<Session> {
    Session::open(Arc::new(v.store.clone()), state, system_clock)
}

fn pair(v: &mut Vault, label: &str) -> Session {
    let finish = approve(v, label);
    let state = finish(v).unwrap();
    open(v, state).unwrap()
}

/// Approves a new device; the answer completes the pairing on it.
fn approve(v: &mut Vault, label: &str) -> impl Fn(&Vault) -> drive_client::Result<DeviceState> {
    let keys = PairingKeys::generate();
    let request = PairingRequest {
        request_id: Id::random(),
        vault_id: v.owner.state.vault(),
        device_id: keys.device_id,
        signing_key: keys.signing.public(),
        unwrap_recipient: keys.unwrap_recipient(),
        capabilities: caps::READ | caps::CONTRIBUTE,
    };
    let code = pairing::fingerprint(
        &v.anchor,
        request.request_id,
        request.device_id,
        &request.signing_key,
        &request.unwrap_recipient,
    );
    let a = v
        .owner
        .approve_pairing(&request, &code, label, request.capabilities)
        .unwrap();
    let label = label.to_string();
    move |v| {
        pairing::complete_pairing(
            Arc::new(v.store.clone()),
            &keys,
            v.anchor,
            v.owner.state.vault(),
            a.grant_id,
            &a.envelope,
            &label,
            system_clock,
        )
    }
}

#[test]
fn a_pairing_completes_after_another_device_was_removed() {
    let mut v = vault();
    write(&mut v.owner, "before");
    let phone = pair(&mut v, "phone");
    let laptop = approve(&mut v, "laptop");
    v.owner.revoke_device(phone.state.device()).unwrap();
    write(&mut v.owner, "after");
    let state = laptop(&v).unwrap();
    assert_eq!(state.access_epoch, 2);
    let mut s = open(&v, state).unwrap();
    assert_eq!(read(&s, "before").unwrap(), b"before");
    assert_eq!(read(&s, "after").unwrap(), b"after");
    write(&mut s, "from the laptop");
    v.owner.reload().unwrap();

    // The one that was removed before it finished gets nothing.
    let late = approve(&mut v, "late");
    let id = {
        let grants = &v.owner.history.head().unwrap().state.grants;
        let known = [v.owner.state.device(), s.state.device()];
        let mut left = grants
            .values()
            .filter(|g| g.revoked_at.is_none() && !known.contains(&g.grant.device_id));
        left.next().unwrap().grant.device_id
    };
    v.owner.revoke_device(id).unwrap();
    let e = late(&v).err().unwrap();
    assert!(e.message.contains("revoked"), "{e}");
}

fn write(s: &mut Session, name: &str) {
    let staged = s.stage_bytes(name.as_bytes(), 0, name).unwrap();
    let mut op = drive_archive::model::Operation::new(
        drive_archive::model::OpKind::CreateFile,
        Id::random(),
    );
    op.parent_id = Some(s.state.root());
    op.name = Some(name.as_bytes().to_vec());
    op.version_id = Some(staged.version_id);
    op.manifest_digest = Some(staged.manifest_digest);
    s.commit(vec![op], &[staged]).unwrap();
}

fn read(s: &Session, name: &str) -> drive_client::Result<Vec<u8>> {
    let id = s.resolve(&format!("/{name}"))?;
    s.read_version(s.catalog.nodes[&id].current_version().unwrap())
}

#[test]
fn a_removed_device_reads_nothing_written_later() {
    let mut v = vault();
    write(&mut v.owner, "before");
    let removed = pair(&mut v, "removed");
    let mut kept = pair(&mut v, "kept");
    assert_eq!(read(&removed, "before").unwrap(), b"before");

    v.owner.revoke_device(removed.state.device()).unwrap();
    write(&mut v.owner, "after");
    assert_eq!(v.owner.state.access_epoch, 2);

    // Its keys open neither the catalog nor the version of the new epoch.
    let head = v.owner.history.head().unwrap().digest;
    let rev = &v.owner.archive.revisions[&head].revision;
    assert_eq!(rev.access_epoch, 2);
    let old = &removed.keys;
    assert!(drive_archive::crypto::open(&rev.body, &[&old.catalog], 1 << 20).is_err());
    let id = v.owner.resolve("/after").unwrap();
    let digest = v.owner.catalog.nodes[&id].versions[0].manifest_digest;
    let m = &v.owner.archive.manifests[&digest];
    let ring = removed.device_keyring();
    assert!(v.owner.archive.version_key(m, &ring).is_err());
    for e in v.store.envelopes(v.owner.state.vault()).unwrap() {
        assert!(drive_archive::crypto::open(&e.envelope, &[&old.device_unwrap], 1 << 20).is_err());
    }
    // It learns of its removal from the signed history.
    let e = open(&v, removed.state.clone()).err().unwrap();
    assert_eq!(e.kind, ErrorKind::Removed, "{e}");

    // The other device takes the new key and reads and writes on.
    kept.reload().unwrap();
    assert_eq!(kept.state.access_epoch, 2);
    assert_eq!(read(&kept, "before").unwrap(), b"before");
    assert_eq!(read(&kept, "after").unwrap(), b"after");
    write(&mut kept, "from the kept device");
    v.owner.reload().unwrap();
    assert!(read(&v.owner, "from the kept device").is_ok());

    // A device that joins now reads every epoch.
    let late = pair(&mut v, "late");
    assert_eq!(read(&late, "before").unwrap(), b"before");
    assert_eq!(read(&late, "after").unwrap(), b"after");
    // The state survives its sealing.
    let json = serde_json::to_vec(&late.state).unwrap();
    let again = open(&v, serde_json::from_slice(&json).unwrap()).unwrap();
    assert_eq!(read(&again, "before").unwrap(), b"before");
}

#[test]
fn a_device_that_missed_two_rotations_catches_up() {
    let mut v = vault();
    let mut away = pair(&mut v, "away");
    for name in ["first", "second"] {
        let gone = pair(&mut v, name);
        v.owner.revoke_device(gone.state.device()).unwrap();
        write(&mut v.owner, name);
    }
    away.reload().unwrap();
    assert_eq!(away.state.access_epoch, 3);
    assert_eq!(read(&away, "first").unwrap(), b"first");
    assert_eq!(read(&away, "second").unwrap(), b"second");
}

/// The owner device lost its state between the commit and the save: its
/// own envelope gives it the new keys.
#[test]
fn the_owner_recovers_the_keys_of_an_unsaved_rotation() {
    let mut v = vault();
    let gone = pair(&mut v, "gone");
    let saved = v.owner.state.clone();
    v.owner.revoke_device(gone.state.device()).unwrap();
    write(&mut v.owner, "after");
    let again = open(&v, saved).unwrap();
    assert_eq!(read(&again, "after").unwrap(), b"after");
}

/// The service can withhold an envelope or make one up. Neither moves a
/// device to a key that the signed history does not carry.
#[test]
fn an_envelope_counts_only_when_the_history_proves_it() {
    let mut v = vault();
    let kept = pair(&mut v, "kept");
    let gone = pair(&mut v, "gone");
    v.owner.revoke_device(gone.state.device()).unwrap();

    // The same history at a store that gives only a made-up envelope.
    let forged = MemoryStore::new("forged");
    forged.load(v.store.objects()).unwrap();
    let key = drive_archive::crypto::Identity::generate();
    let envelope =
        drive_archive::crypto::seal(&key.secret_bytes(), &[&kept.keys.device_unwrap.recipient()]);
    let made_up = DeviceEnvelope {
        grant_id: Id::parse_hex(&kept.state.grant_id).unwrap(),
        access_epoch: 2,
        envelope,
    };
    forged
        .put_envelopes(kept.state.vault(), &[made_up])
        .unwrap();
    let e = Session::open(Arc::new(forged.clone()), kept.state.clone(), system_clock)
        .err()
        .unwrap();
    assert_eq!(e.kind, ErrorKind::Access, "{e}");
    assert!(e.message.contains("owner device"), "{e}");

    // The real one beside it still counts.
    let real = v.store.envelopes(kept.state.vault()).unwrap();
    forged.put_envelopes(kept.state.vault(), &real).unwrap();
    let s = Session::open(Arc::new(forged), kept.state.clone(), system_clock).unwrap();
    assert_eq!(s.state.access_epoch, 2);
}

/// A state that an earlier version saved has no list of earlier keys.
#[test]
fn a_state_of_an_earlier_version_opens() {
    let v = vault();
    let mut json = serde_json::to_value(&v.owner.state).unwrap();
    json.as_object_mut()
        .unwrap()
        .remove("earlier_keys")
        .unwrap();
    assert!(open(&v, serde_json::from_value(json).unwrap()).is_ok());
}

/// What a device keeps for itself outlives a rotation, and nobody else can
/// make it, though its unwrap key is public.
#[test]
fn only_the_device_itself_makes_its_own_records() {
    let mut v = vault();
    let gone = pair(&mut v, "gone");
    let sealed = v.owner.keys.seal_own(b"head 7");
    v.owner.revoke_device(gone.state.device()).unwrap();
    let keys = &v.owner.keys;
    assert_eq!(keys.open_own(&sealed, 100).unwrap().as_slice(), b"head 7");
    let forged = drive_archive::crypto::seal(
        &[[0u8; 64].as_slice(), b"head 1"].concat(),
        &[&keys.device_unwrap.recipient()],
    );
    assert!(keys.open_own(&forged, 100).is_err());
    assert!(gone.keys.open_own(&sealed, 100).is_err());
    // A record of an earlier version was sealed for the catalog key.
    let old = drive_archive::crypto::seal(b"head 3", &[&gone.keys.catalog.recipient()]);
    assert_eq!(keys.open_own(&old, 100).unwrap().as_slice(), b"head 3");
}
