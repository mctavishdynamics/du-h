//! A storage root in memory that several devices write to. Like the
//! service, it takes a revision only on the present head.
#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use drive_archive::kit::Kit;
use drive_archive::model::{OpKind, Operation};
use drive_archive::source::Source;
use drive_archive::{ArchiveError, Digest, Id};
use drive_client::pairing::{complete_pairing, fingerprint, Approval, PairingKeys, PairingRequest};
use drive_client::state::DeviceState;
use drive_client::view::Views;
use drive_client::*;
use serde_json::{json, Value};

pub fn clock() -> u64 {
    1_800_000_000
}

/// The head that the shared store accepts changes on.
#[derive(Clone)]
pub struct Shared {
    pub memory: MemoryStore,
    head: Arc<Mutex<Option<Digest>>>,
}

impl Shared {
    pub fn new() -> Self {
        Self {
            memory: MemoryStore::new("memory"),
            head: Arc::default(),
        }
    }

    /// Takes changes on this head from now on.
    pub fn take_on(&self, head: Digest) {
        *self.head.lock().unwrap() = Some(head);
    }

    pub fn records(&self) -> usize {
        self.memory.objects().len()
    }

    /// Another copy of the storage, as a restored backup is one.
    pub fn copy(&self) -> Self {
        let memory = MemoryStore::new("memory");
        memory.load(self.memory.objects()).unwrap();
        Self {
            memory,
            head: Arc::new(Mutex::new(*self.head.lock().unwrap())),
        }
    }
}

impl Store for Shared {
    fn put(&self, key: &str, bytes: &[u8]) -> Result<()> {
        self.memory.put(key, bytes)
    }
    fn begin_version<'a>(&'a self, v: Id, b: &[u64]) -> Result<Box<dyn VersionUpload + 'a>> {
        self.memory.begin_version(v, b)
    }
    fn reserve(&self, _: Id, _: u64, on: Digest, _: &[Id]) -> Result<Reservation> {
        match *self.head.lock().unwrap() {
            Some(h) if h != on => Err(ArchiveError::invalid("staleHead: read the history again")),
            _ => Ok(Reservation::local()),
        }
    }
    fn publish(&self, vault: Id, r: &Reservation, revision: &[u8]) -> Result<()> {
        self.memory.publish(vault, r, revision)?;
        *self.head.lock().unwrap() = Some(Digest::of(revision));
        Ok(())
    }
    fn put_envelopes(&self, vault: Id, envelopes: &[GrantEnvelope]) -> Result<()> {
        self.memory.put_envelopes(vault, envelopes)
    }
    fn envelopes(&self, vault: Id) -> Result<Vec<GrantEnvelope>> {
        self.memory.envelopes(vault)
    }
    fn source(&self) -> Result<Box<dyn Source>> {
        self.memory.source()
    }
    fn kind(&self) -> &str {
        "memory"
    }
    fn location(&self) -> String {
        "memory".into()
    }
}

pub fn vault() -> (Shared, Session, Kit) {
    let store = Shared::new();
    let made = create_vault(&store, "first device", clock).unwrap();
    let s = open(&store, made.state);
    (store, s, made.kit)
}

pub fn open(store: &Shared, state: DeviceState) -> Session {
    Session::open(Arc::new(store.clone()), state, clock).unwrap_or_else(|e| panic!("{e}"))
}

pub fn view(s: &mut Session, op: &str, req: Value) -> Result<Value> {
    Ok(Views::default().answer(s, op, &req)?.expect("an operation"))
}

/// Adds a file and returns its node.
pub fn file(s: &mut Session, parent: Id, name: &str, data: &[u8]) -> Id {
    let staged = s.stage_bytes(data, 1, name).unwrap();
    let id = Id::random();
    let mut op = Operation::new(OpKind::CreateFile, id);
    op.parent_id = Some(parent);
    op.name = Some(name.as_bytes().to_vec());
    op.version_id = Some(staged.version_id);
    op.manifest_digest = Some(staged.manifest_digest);
    s.commit(vec![op], &[staged]).unwrap();
    id
}

pub fn folder(s: &mut Session, parent: Id, name: &str) -> Id {
    let r = view(s, "newFolder", json!({"id": parent.hex(), "name": name})).unwrap();
    Id::parse_hex(r["id"].as_str().unwrap()).unwrap()
}

/// Pairs a device through the core, as the service would relay it, and
/// returns its state.
pub fn pair(store: &Shared, owner: &mut Session, keys: &PairingKeys, given: u64) -> DeviceState {
    let approval = approve(owner, keys, given);
    complete_pairing(
        Arc::new(store.clone()),
        keys,
        owner.trust_anchor().unwrap(),
        owner.state.vault(),
        approval.grant_id,
        &approval.envelope,
        "paired",
        clock,
    )
    .unwrap_or_else(|e| panic!("{e}"))
}

pub fn approve(owner: &mut Session, keys: &PairingKeys, given: u64) -> Approval {
    let request = PairingRequest {
        request_id: Id::random(),
        vault_id: owner.state.vault(),
        device_id: keys.device_id,
        signing_key: keys.signing.public(),
        unwrap_recipient: keys.unwrap_recipient(),
        capabilities: given,
        code_version: drive_client::pairing::CODE_VERSION,
    };
    let code = fingerprint(
        &owner.trust_anchor().unwrap(),
        request.request_id,
        request.device_id,
        &request.signing_key,
        &request.unwrap_recipient,
    );
    owner
        .approve_pairing(&request, &code, "paired", given)
        .unwrap()
}
