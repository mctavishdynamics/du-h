//! Operations on a vault whose objects are in memory. The scripts write the
//! browser fixtures with them, and tests use them. The build that the web app
//! ships does not have them: see the feature `fixtures`.

use std::cell::RefCell;
use std::sync::Arc;

use drive_client::{plan_listing, ListedEntry, Store};
use serde_json::Map;

use super::*;

thread_local! {
    /// The objects of the vault that is open.
    static STORE: RefCell<Option<MemoryStore>> = const { RefCell::new(None) };
}

pub(crate) fn dispatch(
    web: &mut Option<Web>,
    op: &str,
    req: &Value,
    clock: Clock,
) -> Result<Value> {
    match op {
        "create" => {
            let store = MemoryStore::new(opt_text(req, "location").unwrap_or("browser"));
            let created = create_vault(&store, opt_text(req, "label").unwrap_or("browser"), clock)?;
            let shared: Arc<dyn Store> = Arc::new(store.clone());
            let mut s = Session::open(shared, created.state, clock)?;
            tune(&mut s, req);
            let vault = s.state.vault_id.clone();
            STORE.set(Some(store));
            *web = Some(Web {
                session: Some(s),
                kit: Some(created.kit),
                service: None,
            });
            Ok(json!({ "vaultId": vault }))
        }
        "open" => {
            // Reopens a device from its sealed state and a copy of the store.
            let store = MemoryStore::new(opt_text(req, "location").unwrap_or("browser"));
            store.load(objects_in(req)?)?;
            let pass = secret(req, "passphrase")
                .ok_or_else(|| ArchiveError::invalid("the request needs a passphrase"))?;
            let state = DeviceState::unseal(&bytes(req, "state")?, pass)?;
            let shared: Arc<dyn Store> = Arc::new(store.clone());
            let mut s = Session::open(shared, state, clock)?;
            tune(&mut s, req);
            let vault = s.state.vault_id.clone();
            STORE.set(Some(store));
            *web = Some(Web {
                session: Some(s),
                kit: None,
                service: None,
            });
            Ok(json!({ "vaultId": vault }))
        }
        "upload" => upload(session(web)?, req),
        "mkdir" => {
            let s = session(web)?;
            let id = s.mkdir(text(req, "path")?)?;
            Ok(json!({ "id": id.hex(), "revision": s.head().0 }))
        }
        "rename" => {
            let s = session(web)?;
            s.rename(text(req, "path")?, text(req, "newName")?)?;
            Ok(json!({ "revision": s.head().0 }))
        }
        "move" => {
            let s = session(web)?;
            s.move_to(text(req, "path")?, text(req, "folder")?)?;
            Ok(json!({ "revision": s.head().0 }))
        }
        "trash" => {
            let s = session(web)?;
            s.trash(text(req, "path")?)?;
            Ok(json!({ "revision": s.head().0 }))
        }
        "objects" => {
            let store = STORE
                .with_borrow(|s| s.clone())
                .ok_or_else(|| ArchiveError::invalid("no vault is open"))?;
            let map: Map<String, Value> = store
                .objects()
                .into_iter()
                .map(|(k, v)| (k, Value::String(B64.encode(v))))
                .collect();
            Ok(Value::Object(map))
        }
        // The BLAKE3 digest of bytes, for pages and tests without BLAKE3.
        "blake3" => {
            Ok(json!({ "digest": blake3::hash(&bytes(req, "data")?).to_hex().to_string() }))
        }
        other => Err(ArchiveError::invalid(format!("unknown operation {other}"))),
    }
}

fn tune(s: &mut Session, req: &Value) {
    if let Some(n) = req["segmentBytes"].as_u64() {
        // The service takes no larger body in one request.
        s.segment_bytes = (n as usize).clamp(1, crate::connected::SEGMENT_BYTES);
    }
    if let Some(n) = req["windowBytes"].as_u64() {
        s.window_bytes = n.max(1);
    }
}

/// Uploads files that the page read: `entries` lists `{path, dir, data,
/// mtimeNs}` with `/` between names, parents before children.
fn upload(s: &mut Session, req: &Value) -> Result<Value> {
    let dest = opt_text(req, "dest").unwrap_or("/");
    let entries = req["entries"]
        .as_array()
        .ok_or_else(|| ArchiveError::invalid("the request needs entries"))?;
    let mut listed = Vec::new();
    let mut data = Vec::new();
    for e in entries {
        let path = text(e, "path")?;
        let is_dir = e["dir"].as_bool().unwrap_or(false);
        let content = if is_dir {
            Vec::new()
        } else {
            bytes(e, "data")?
        };
        listed.push(ListedEntry {
            path: path.split('/').map(|c| c.as_bytes().to_vec()).collect(),
            is_dir,
            len: content.len() as u64,
            mtime_ns: e["mtimeNs"].as_i64().unwrap_or(0),
        });
        data.push(content);
    }
    let plan = plan_listing(&listed, |e| {
        e.path
            .iter()
            .map(|c| String::from_utf8_lossy(c).into_owned())
            .collect::<Vec<_>>()
            .join("/")
    })?;
    let mut next = 0;
    let report = s.upload_plan(dest, &plan, &mut |s, entry| {
        // Plan entries keep the listing order.
        while plan[next].path != entry.path {
            next += 1;
        }
        s.stage_bytes(&data[next], entry.mtime_ns, entry.name())
    })?;
    Ok(json!({
        "files": report.files,
        "folders": report.folders,
        "newVersions": report.new_versions,
        "bytes": report.bytes,
        "revision": report.revision,
    }))
}
