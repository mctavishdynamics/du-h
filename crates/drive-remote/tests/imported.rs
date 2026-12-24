//! The record of an import in the system folder: who may write it, and what
//! it adds to a list of versions.

#[path = "../../drive-client/tests/common/mod.rs"]
mod common;

use common::{file, open, pair, vault};
use drive_archive::model::{caps, OpKind, Operation, FLAG_SYSTEM};
use drive_archive::Id;
use drive_client::pairing::PairingKeys;
use drive_remote::imported::{read, record_id, write, Imported, Labels, Origin, IMPORTED_NAME};
use serde_json::json;

fn record(of: Id) -> Imported {
    let mut r = Imported::new(Id::random(), 5);
    let origin = Origin {
        id: of.hex(),
        revision: 7,
        at: 1_500_000_000,
    };
    r.versions.insert(Id::random().hex(), origin);
    r
}

#[test]
fn only_a_device_that_manages_says_what_was_imported() {
    let (store, mut s, _) = vault();
    let root = s.state.root();
    let id = file(&mut s, root, "a.txt", b"1");
    let version = s.catalog.nodes[&id].versions[0].version_id;
    let list = || json!({"versions": [{"version": version.hex()}, {"version": "other"}]});
    let mut labels = Labels::default();
    let mut answer = list();
    labels.mark(&s, &mut answer);
    assert_eq!(answer, list());

    // A guest that writes the file by itself.
    let keys = PairingKeys::generate();
    let state = pair(&store, &mut s, &keys, caps::READ | caps::CONTRIBUTE);
    let mut guest = open(&store, state);
    let bytes = serde_json::to_vec(&record(version)).unwrap();
    let staged = guest.stage_bytes(&bytes, 1, IMPORTED_NAME).unwrap();
    let mut op = Operation::new(OpKind::CreateFile, Id::random());
    op.parent_id = Some(guest.state.system());
    op.name = Some(IMPORTED_NAME.into());
    op.flags = FLAG_SYSTEM;
    op.version_id = Some(staged.version_id);
    op.manifest_digest = Some(staged.manifest_digest);
    guest.commit(vec![op], &[staged]).unwrap();
    s.reload().unwrap();
    assert!(read(&s).unwrap().is_none());

    let r = record(version);
    write(&mut s, &r, None).unwrap();
    assert_eq!(read(&s).unwrap(), Some(r.clone()));
    labels.mark(&s, &mut answer);
    let of = json!({"at": 1_500_000_000, "revision": 7});
    assert_eq!(answer["versions"][0]["imported"], of);
    assert!(answer["versions"][1]["imported"].is_null());
    // The one that was made from an older record does not replace it.
    assert!(write(&mut s, &r, None).is_err());
    let now = record_id(&s);
    write(&mut s, &r, now).unwrap();
}
