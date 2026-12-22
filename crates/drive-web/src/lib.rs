//! The browser build of the client core. The page talks to it through one
//! call: a JSON request in, a JSON answer out. Bytes travel as base64. The
//! module holds one store in memory and at most one open session; the page
//! keeps the objects and the sealed device state where it chooses.
//!
//! The module imports two functions from the page, under `env`:
//! `drive_random(ptr, len) -> u32` fills memory from the platform's secure
//! random source and returns 0, and `drive_now() -> f64` returns seconds
//! since the Unix epoch. It exports `drive_alloc`, `drive_free` and
//! `drive_call`; see [`wasm`].

use std::cell::RefCell;
use std::sync::Arc;

use age::secrecy::SecretString;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use drive_archive::catalog::{Catalog, NodeKind};
use drive_archive::kit::{Kit, KitFile};
use drive_archive::model::FLAG_SYSTEM;
use drive_archive::recover::{self, finding_of, Finding, Options};
use drive_archive::source::Source;
use drive_archive::{ArchiveError, ErrorKind, Id};
use drive_client::recovery;
use drive_client::state::{DeviceState, RecoveryStatus};
use drive_client::{create_vault, plan_listing, Clock, ListedEntry, MemoryStore, Session, Store};
use serde_json::{json, Map, Value};

type Result<T> = std::result::Result<T, ArchiveError>;

/// The scrypt work factor of passphrases when the page names none. The
/// browser cannot time scrypt without a page timer, so it is fixed.
const DEFAULT_WORK_FACTOR: u8 = 18;

struct Web {
    store: MemoryStore,
    session: Option<Session>,
    kit: Option<Kit>,
}

thread_local! {
    static WEB: RefCell<Option<Web>> = const { RefCell::new(None) };
}

/// Answers one request. The answer is `{"ok": ...}` or `{"error":
/// {"kind", "message"}}`.
pub fn call(request: &str, clock: Clock) -> String {
    let answer = match serde_json::from_str::<Value>(request) {
        Ok(req) => WEB.with(|w| dispatch(&mut w.borrow_mut(), &req, clock)),
        Err(e) => Err(ArchiveError::invalid(format!(
            "the request is not JSON: {e}"
        ))),
    };
    match answer {
        Ok(v) => json!({ "ok": v }).to_string(),
        Err(e) => json!({ "error": { "kind": kind(e.kind), "message": e.message } }).to_string(),
    }
}

fn kind(k: ErrorKind) -> &'static str {
    match k {
        ErrorKind::Malformed => "malformed",
        ErrorKind::Unsupported => "unsupported",
        ErrorKind::Authentication => "authentication",
        ErrorKind::WrongKey => "wrong-key",
        ErrorKind::Access => "access",
        ErrorKind::Missing => "missing",
        ErrorKind::Invalid => "invalid",
    }
}

fn text<'a>(req: &'a Value, field: &str) -> Result<&'a str> {
    req[field]
        .as_str()
        .ok_or_else(|| ArchiveError::invalid(format!("the request needs a text field {field}")))
}

fn opt_text<'a>(req: &'a Value, field: &str) -> Option<&'a str> {
    req[field].as_str()
}

fn number(req: &Value, field: &str) -> Result<u64> {
    req[field]
        .as_u64()
        .ok_or_else(|| ArchiveError::invalid(format!("the request needs a number field {field}")))
}

fn bytes(req: &Value, field: &str) -> Result<Vec<u8>> {
    B64.decode(text(req, field)?)
        .map_err(|_| ArchiveError::invalid(format!("{field} is not base64")))
}

fn secret(req: &Value, field: &str) -> Option<SecretString> {
    opt_text(req, field).map(|p| SecretString::from(p.to_string()))
}

fn work_factor(req: &Value) -> Option<u8> {
    Some(
        req["workFactor"]
            .as_u64()
            .map_or(DEFAULT_WORK_FACTOR, |n| n.min(30) as u8),
    )
}

fn objects_in(req: &Value) -> Result<Vec<(String, Vec<u8>)>> {
    let Some(map) = req["objects"].as_object() else {
        return Ok(Vec::new());
    };
    map.iter()
        .map(|(k, v)| {
            let b = v
                .as_str()
                .and_then(|s| B64.decode(s).ok())
                .ok_or_else(|| ArchiveError::invalid(format!("object {k} is not base64")))?;
            Ok((k.clone(), b))
        })
        .collect()
}

fn session(web: &mut Option<Web>) -> Result<&mut Session> {
    web.as_mut()
        .and_then(|w| w.session.as_mut())
        .ok_or_else(|| ArchiveError::invalid("no vault is open; create or open one first"))
}

fn tune(s: &mut Session, req: &Value) {
    if let Some(n) = req["segmentBytes"].as_u64() {
        s.segment_bytes = (n as usize).clamp(1, drive_archive::crypto::MAX_SEGMENT_PLAINTEXT);
    }
    if let Some(n) = req["windowBytes"].as_u64() {
        s.window_bytes = n.max(1);
    }
}

fn parse_kit(kit_text: &str, passphrase: Option<SecretString>) -> Result<Kit> {
    match Kit::parse(kit_text)? {
        KitFile::Open(k) => Ok(k),
        protected => match passphrase {
            Some(p) => protected.unlock(p),
            None => Err(ArchiveError::wrong_key(
                "the kit is protected; give its passphrase",
            )),
        },
    }
}

fn dispatch(web: &mut Option<Web>, req: &Value, clock: Clock) -> Result<Value> {
    let op = text(req, "op")?;
    match op {
        "create" => {
            let store = MemoryStore::new(opt_text(req, "location").unwrap_or("browser"));
            let created = create_vault(&store, opt_text(req, "label").unwrap_or("browser"), clock)?;
            let shared: Arc<dyn Store> = Arc::new(store.clone());
            let mut s = Session::open(shared, created.state, clock)?;
            tune(&mut s, req);
            let vault = s.state.vault_id.clone();
            *web = Some(Web {
                store,
                session: Some(s),
                kit: Some(created.kit),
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
            *web = Some(Web {
                store,
                session: Some(s),
                kit: None,
            });
            Ok(json!({ "vaultId": vault }))
        }
        "exportKit" => {
            let w = web
                .as_mut()
                .ok_or_else(|| ArchiveError::invalid("no vault is open"))?;
            let kit = w.kit.as_ref().ok_or_else(|| {
                ArchiveError::invalid("the kit can be saved only until it is verified")
            })?;
            let text = kit.render(secret(req, "passphrase"), work_factor(req));
            if let Some(s) = w.session.as_mut() {
                if s.state.status == RecoveryStatus::Created {
                    s.state.status = RecoveryStatus::KitExported;
                }
            }
            Ok(json!({ "text": text }))
        }
        "verifyKit" => {
            let kit = parse_kit(text(req, "kit")?, secret(req, "passphrase"))?;
            let s = session(web)?;
            s.check_kit(&kit)?;
            s.ensure_probe()?;
            recovery::round_trip(
                kit,
                vec![s.store.source()?],
                &Session::probe_path(),
                &s.probe_bytes(),
            )?;
            s.state.status = RecoveryStatus::RecoveryReady;
            if let Some(w) = web.as_mut() {
                w.kit = None;
            }
            Ok(json!({ "status": "recovery-ready" }))
        }
        "sealState" => {
            let s = session(web)?;
            let pass = secret(req, "passphrase")
                .ok_or_else(|| ArchiveError::invalid("the request needs a passphrase"))?;
            Ok(json!({ "state": B64.encode(s.state.seal(pass, work_factor(req))) }))
        }
        "status" => {
            let s = session(web)?;
            let (n, d) = s.head();
            Ok(json!({
                "vaultId": s.state.vault_id,
                "deviceId": s.state.device_id,
                "head": n,
                "headDigest": d.hex(),
                "recovery": match s.state.status {
                    RecoveryStatus::Created => "created",
                    RecoveryStatus::KitExported => "kit-exported",
                    RecoveryStatus::RecoveryReady => "recovery-ready",
                },
            }))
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
        "restoreTrash" => {
            let s = session(web)?;
            s.restore_from_trash(text(req, "what")?)?;
            Ok(json!({ "revision": s.head().0 }))
        }
        "restoreVersion" => {
            let s = session(web)?;
            s.restore_version(text(req, "path")?, number(req, "revision")?)?;
            Ok(json!({ "revision": s.head().0 }))
        }
        "checkpoint" => {
            let s = session(web)?;
            Ok(json!({ "checkpoint": B64.encode(s.checkpoint()) }))
        }
        "list" => {
            let s = session(web)?;
            Ok(listing(&s.catalog, false))
        }
        "objects" => {
            let w = web
                .as_ref()
                .ok_or_else(|| ArchiveError::invalid("no vault is open"))?;
            let map: Map<String, Value> = w
                .store
                .objects()
                .into_iter()
                .map(|(k, v)| (k, Value::String(B64.encode(v))))
                .collect();
            Ok(Value::Object(map))
        }
        "read" => read(req),
        // The BLAKE3 digest of bytes, for pages and tests without BLAKE3.
        "blake3" => {
            Ok(json!({ "digest": blake3::hash(&bytes(req, "data")?).to_hex().to_string() }))
        }
        other => Err(ArchiveError::invalid(format!("unknown op {other}"))),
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

/// The catalog as the page shows it.
fn listing(catalog: &Catalog, include_system: bool) -> Value {
    let mut entries = Vec::new();
    let mut nodes: Vec<_> = catalog.nodes.values().collect();
    nodes.sort_by_key(|n| catalog.display_path(n.id));
    for n in nodes {
        if Some(n.id) == catalog.root || n.purged {
            continue;
        }
        if !include_system && in_system(catalog, n.id) {
            continue;
        }
        entries.push(json!({
            "id": n.id.hex(),
            "path": catalog.display_path(n.id),
            "kind": if n.kind == NodeKind::Folder { "folder" } else { "file" },
            "trashed": catalog.in_trash(n.id),
            "versions": n.versions.iter().filter(|v| !v.purged).map(|v| v.revision).collect::<Vec<_>>(),
            "current": n.current_version().map(|v| v.revision),
        }));
    }
    json!({ "entries": entries })
}

fn in_system(catalog: &Catalog, mut id: Id) -> bool {
    loop {
        let Some(n) = catalog.nodes.get(&id) else {
            return false;
        };
        if n.flags & FLAG_SYSTEM != 0 {
            return true;
        }
        if Some(n.id) == catalog.root || n.parent == n.id {
            return false;
        }
        id = n.parent;
    }
}

/// The browser reader: opens one or more copies of a storage root with a
/// kit alone, reports what the standalone reader would find, and reads
/// every retained version in full. Each version reports the BLAKE3 digest
/// of its plaintext, or why it cannot be read.
///
/// The request has `kit`, `passphrase`, and `sources` (a list of
/// `{location, objects}`) or one `objects`; optionally `branch`,
/// `revision`, `checkpoint` (base64) and `includeSystem`.
fn read(req: &Value) -> Result<Value> {
    let finding =
        |f: Finding, m: String| json!({ "finding": recovery::finding_name(f), "message": m });
    let kit = match parse_kit(text(req, "kit")?, secret(req, "passphrase")) {
        Ok(k) => k,
        Err(e) => {
            // A kit that does not parse or unlock is a wrong key.
            let f = match e.kind {
                ErrorKind::Access => Finding::InsufficientAccess,
                _ => Finding::WrongKey,
            };
            return Ok(json!({ "findings": [finding(f, e.message)], "files": [] }));
        }
    };
    let mut sources: Vec<Box<dyn Source>> = Vec::new();
    match req["sources"].as_array() {
        Some(list) => {
            for (i, src) in list.iter().enumerate() {
                let default = format!("source {}", i + 1);
                let store = MemoryStore::new(opt_text(src, "location").unwrap_or(&default));
                store.load(objects_in(src)?)?;
                sources.push(Box::new(store));
            }
        }
        None => {
            let store = MemoryStore::new(opt_text(req, "location").unwrap_or("objects"));
            store.load(objects_in(req)?)?;
            sources.push(Box::new(store));
        }
    }
    let checkpoint = match opt_text(req, "checkpoint") {
        Some(_) => Some(bytes(req, "checkpoint")?),
        None => None,
    };
    let options = Options {
        branch: opt_text(req, "branch").map(str::to_string),
        revision: req["revision"].as_u64(),
        checkpoint: checkpoint.as_deref(),
    };
    let r = match recover::open(kit, sources, &options) {
        Ok(r) => r,
        Err(findings) => {
            let list: Vec<Value> = findings
                .items
                .into_iter()
                .map(|(f, m)| finding(f, m))
                .collect();
            return Ok(json!({ "findings": list, "files": [] }));
        }
    };
    let include_system = req["includeSystem"].as_bool().unwrap_or(false);
    let mut files = Vec::new();
    let mut nodes: Vec<_> = r.catalog.nodes.values().collect();
    nodes.sort_by_key(|n| r.catalog.display_path(n.id));
    for n in nodes {
        if n.kind != NodeKind::File || n.purged {
            continue;
        }
        if !include_system && in_system(&r.catalog, n.id) {
            continue;
        }
        let current = n.current_version().map(|v| v.version_id);
        for v in n.versions.iter().filter(|v| !v.purged) {
            let mut entry = json!({
                "path": r.catalog.display_path(n.id),
                "revision": v.revision,
                "current": Some(v.version_id) == current,
                "trashed": r.catalog.in_trash(n.id),
            });
            match recovery::read_version(&r, v) {
                Ok(bytes) => {
                    entry["size"] = json!(bytes.len());
                    entry["digest"] = json!(blake3::hash(&bytes).to_hex().to_string());
                }
                Err(e) => {
                    entry["error"] = finding(finding_of(e.kind), e.message);
                }
            }
            files.push(entry);
        }
    }
    let list: Vec<Value> = r
        .findings
        .items
        .iter()
        .map(|(f, m)| finding(*f, m.clone()))
        .collect();
    Ok(json!({
        "vaultId": r.kit.vault_id.hex(),
        "head": r.history.head().map(|h| h.number),
        "freshness": r.freshness,
        "findings": list,
        "files": files,
        "snapshots": r.snapshots.iter().map(|s| s.line()).collect::<Vec<_>>(),
    }))
}

/// The WebAssembly interface.
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub mod wasm {
    use std::num::NonZeroU32;

    #[link(wasm_import_module = "env")]
    extern "C" {
        fn drive_random(ptr: *mut u8, len: usize) -> u32;
        fn drive_now() -> f64;
    }

    fn host_random(buf: &mut [u8]) -> Result<(), getrandom::Error> {
        // SAFETY: the page writes exactly `len` bytes at `ptr`.
        let status = unsafe { drive_random(buf.as_mut_ptr(), buf.len()) };
        if status == 0 {
            Ok(())
        } else {
            Err(getrandom::Error::from(
                NonZeroU32::new(getrandom::Error::CUSTOM_START + 1).expect("nonzero"),
            ))
        }
    }
    getrandom::register_custom_getrandom!(host_random);

    fn clock() -> u64 {
        // SAFETY: an import without arguments.
        let now = unsafe { drive_now() };
        if now.is_finite() && now > 0.0 {
            now as u64
        } else {
            0
        }
    }

    /// Reserves `len` bytes for the page to write a request into.
    #[no_mangle]
    pub extern "C" fn drive_alloc(len: usize) -> *mut u8 {
        // A boxed slice has exactly `len` bytes, the layout that
        // `drive_free` releases.
        Box::into_raw(vec![0u8; len].into_boxed_slice()) as *mut u8
    }

    /// Releases memory from [`drive_alloc`] or an answer of [`drive_call`].
    ///
    /// # Safety
    /// `ptr` and `len` come from one of those calls, and the page frees each
    /// once.
    #[no_mangle]
    pub unsafe extern "C" fn drive_free(ptr: *mut u8, len: usize) {
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)));
    }

    /// Answers the JSON request of `len` bytes at `ptr`, and frees it. The
    /// answer is a little-endian u32 length followed by the JSON bytes; the
    /// page frees it with `drive_free(answer, 4 + length)`.
    ///
    /// # Safety
    /// `ptr` and `len` come from [`drive_alloc`] and hold the request.
    #[no_mangle]
    pub unsafe extern "C" fn drive_call(ptr: *mut u8, len: usize) -> *mut u8 {
        let request = Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len));
        let answer = match std::str::from_utf8(&request) {
            Ok(text) => super::call(text, clock),
            Err(_) => {
                r#"{"error":{"kind":"invalid","message":"the request is not UTF-8"}}"#.to_string()
            }
        };
        let body = answer.into_bytes();
        let mut out = Vec::with_capacity(4 + body.len());
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        Box::into_raw(out.into_boxed_slice()) as *mut u8
    }
}
