//! A second device of a vault, paired through the service.

use std::sync::Arc;

use drive_archive::model::Bootstrap;
use drive_archive::Id;
use drive_client::pairing::{complete_pairing, fingerprint, PairingKeys, CODE_VERSION};
use drive_client::Session;
use drive_protocol as wire;
use drive_remote::{RemoteStore, VaultStore};

use super::{clock, device_store, World};

pub fn as_device(w: &World, keys: &PairingKeys) -> RemoteStore {
    w.store("owner")
        .with_device(keys.device_id, &keys.signing.seed())
}

pub fn ask(
    w: &World,
    keys: &PairingKeys,
    capabilities: u64,
) -> (wire::PairingCreated, [u8; 32], String) {
    let created = as_device(w, keys)
        .create_pairing(&wire::CreatePairing {
            vault_id: None,
            device_id: keys.device_id.hex(),
            signing_key: hex::encode(keys.signing.public()),
            unwrap_recipient: keys.unwrap_recipient(),
            platform: "linux".into(),
            capabilities,
            code_version: CODE_VERSION,
        })
        .expect("a pairing request");
    let (bootstrap, _) = Bootstrap::open(&created.bootstrap).unwrap();
    let anchor = bootstrap.trust_anchor;
    let shown = fingerprint(
        &anchor,
        Id::parse_hex(&created.request_id).unwrap(),
        keys.device_id,
        &keys.signing.public(),
        &keys.unwrap_recipient(),
    );
    (created, anchor, shown)
}

/// Pairs a device through the service and returns its keys and session.
pub fn join(
    w: &World,
    owner: &mut Session,
    vault: Id,
    capabilities: u64,
    given: Option<u64>,
) -> (PairingKeys, Session) {
    let keys = PairingKeys::generate();
    let (req, anchor, code) = ask(w, &keys, capabilities);
    let id = Id::parse_hex(&req.request_id).unwrap();
    let remote = device_store(w, owner);
    drive_remote::approve_pairing(owner, &remote, id, &code, "joined", given).unwrap();
    let store = || {
        Arc::new(VaultStore {
            remote: as_device(w, &keys),
            vault,
        })
    };
    let info = as_device(w, &keys).get_pairing(id).unwrap();
    let envelope = wire::b64::decode(info.envelope.as_deref().unwrap()).unwrap();
    let grant = Id::parse_hex(info.grant_id.as_deref().unwrap()).unwrap();
    let state = complete_pairing(
        store(),
        &keys,
        anchor,
        vault,
        grant,
        &envelope,
        "joined",
        clock,
    )
    .unwrap();
    let mut s = Session::open(store(), state, clock).unwrap();
    s.segment_bytes = 1024 * 1024;
    (keys, s)
}
