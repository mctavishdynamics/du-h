//! The browser build of the client core. The page talks to it through one
//! call: a JSON request in, a JSON answer out. Bytes travel as base64. The
//! module holds one store in memory and at most one open session; the page
//! keeps the objects and the sealed device state where it chooses.
//!
//! The module imports four functions from the page, under `env`:
//! `drive_random(ptr, len) -> u32` fills memory from the platform's secure
//! random source and returns 0; `drive_now() -> f64` returns seconds since
//! the Unix epoch; `drive_sleep(ms)` waits; and `drive_http` sends one
//! request to the service, see [`wasm`]. The last two work only in a
//! dedicated worker. Large bytes travel beside the JSON as an attachment.

mod connected;
#[cfg(any(feature = "fixtures", not(target_arch = "wasm32")))]
mod fixtures;
mod sharing;

use std::cell::RefCell;
use std::sync::Arc;

use age::secrecy::SecretString;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use drive_archive::catalog::{Catalog, NodeKind};
use drive_archive::crypto;
use drive_archive::kit::{Kit, KitFile};
use drive_archive::model::FLAG_SYSTEM;
use drive_archive::recover::{self, finding_of, Finding, Options};
use drive_archive::source::Source;
use drive_archive::{ArchiveError, ErrorKind, Id};
use drive_client::recovery;
use drive_client::state::{DeviceState, RecoveryStatus};
use drive_client::{create_vault, Clock, MemoryStore, Session};
use drive_remote::http::Http;
use serde_json::{json, Value};
use zeroize::Zeroizing;

use connected::Connection;

type Result<T> = std::result::Result<T, ArchiveError>;

/// The scrypt work factor of passphrases when the page names none. The
/// browser cannot time scrypt without a page timer, so it is fixed.
const DEFAULT_WORK_FACTOR: u8 = crypto::PASSPHRASE_WORK_FACTOR;

struct Web {
    session: Option<Session>,
    kit: Option<Kit>,
    /// The service behind the vault.
    service: Option<connected::Service>,
}

/// Everything that the module keeps between calls.
#[derive(Default)]
struct Module {
    web: Option<Web>,
    connection: Option<Connection>,
    pairing: Option<connected::Pairing>,
    /// The chunks of a kept vault, until it opens.
    kept: Vec<u8>,
}

thread_local! {
    static MODULE: RefCell<Module> = RefCell::new(Module::default());
}

/// Answers one request. The answer is `{"ok": ...}` or `{"error":
/// {"kind", "message"}}`.
pub fn call(request: &str, clock: Clock) -> String {
    call_with(request, &[], clock).0
}

/// Answers one request with a binary attachment; the second value is the
/// attachment of the answer.
pub fn call_with(request: &str, input: &[u8], clock: Clock) -> (String, Vec<u8>) {
    let mut output = Vec::new();
    let answer = match serde_json::from_str::<Value>(request) {
        Ok(req) => MODULE.with(|m| route(&mut m.borrow_mut(), &req, input, &mut output, clock)),
        Err(e) => Err(ArchiveError::invalid(format!(
            "the request is not JSON: {e}"
        ))),
    };
    match answer {
        Ok(v) => (json!({ "ok": v }).to_string(), output),
        Err(e) => (
            json!({ "error": { "kind": kind(e.kind), "message": e.message } }).to_string(),
            Vec::new(),
        ),
    }
}

/// The operations on the account. The page names the vaults that it knows, for
/// the words about what a closure takes away.
fn account(remote: &drive_remote::RemoteStore, op: &str, req: &Value) -> Result<Value> {
    let done = match op {
        "accountAccept" => remote.accept_account(text(req, "code")?),
        "accountClose" => {
            let list = req["vaults"].as_array().into_iter().flatten();
            remote.close_account(list.filter_map(|v| Some(v.as_str()?.into())).collect())
        }
        "accountReopen" => remote.reopen_account(),
        // The text of the error could repeat what was typed.
        "accountStorage" => match serde_json::from_value(req["storage"].clone()) {
            Ok(to) => remote.set_account_storage(Some(&to)),
            Err(_) => Err(ArchiveError::invalid("the request names no whole storage")),
        },
        "accountStorageRemove" => remote.set_account_storage(None),
        _ => remote.account(),
    }?;
    Ok(drive_remote::hosting::shown(&done, |id| {
        req["names"][id].as_str().map(str::to_string)
    }))
}

/// The operations of a vault behind the service first, then those of a
/// vault in memory.
fn route(
    m: &mut Module,
    req: &Value,
    input: &[u8],
    output: &mut Vec<u8>,
    clock: Clock,
) -> Result<Value> {
    let op = text(req, "op")?;
    let attach = |state: DeviceState, kit: Option<Kit>, c: &Connection| -> Result<Web> {
        let session = connected::open_session(c, state, clock)?;
        Ok(Web {
            service: Some(connected::Service::new(c.clone(), &session.state)?),
            session: Some(session),
            kit,
        })
    };
    if op == "connect" {
        let c = Connection::new(
            text(req, "base")?,
            opt_text(req, "token").unwrap_or(""),
            opt_text(req, "csrf"),
            transport(),
        );
        if let Some(Web {
            session: Some(s),
            service: Some(svc),
            ..
        }) = m.web.as_mut()
        {
            svc.reconnect(c.clone(), s, clock)?;
        }
        m.connection = Some(c);
        return Ok(json!({}));
    }
    // The code of an invitation of an account, for the console, which has no
    // vault.
    if op == "accountCode" {
        let (code, digest) = drive_remote::hosting::new_code();
        return Ok(json!({ "code": code, "secretDigest": digest.hex() }));
    }
    if let Some(c) = &m.connection {
        match op {
            // What can be chosen for a vault that is still to be made.
            "profiles" => {
                let kinds = connected::kinds(&c.remote())?;
                return Ok(drive_remote::profile::offer(&kinds));
            }
            // The account at the service, before there is a vault or after.
            "account"
            | "accountAccept"
            | "accountClose"
            | "accountReopen"
            | "accountStorage"
            | "accountStorageRemove" => return account(&c.remote(), op, req),
            "createVault" => {
                // Refused before anything is made; the page keeps the choice
                // in the vault once that is stored.
                if let Some(id) = opt_text(req, "profile") {
                    let kinds = connected::kinds(&c.remote())?;
                    let agreed = req["agree"] == true;
                    drive_remote::profile::check(id, agreed, &kinds, false)?;
                }
                let mut remote = c.remote();
                remote.new_shared = req["shared"].as_bool() == Some(true);
                let created =
                    create_vault(&remote, opt_text(req, "label").unwrap_or("browser"), clock)?;
                let pending = created.pending;
                let web = attach(created.state, Some(created.kit), c)?;
                let vault = web.session.as_ref().map(|s| s.state.vault_id.clone());
                m.web = Some(web);
                return Ok(json!({ "vaultId": vault, "pending": pending }));
            }
            // One chunk of what `keepVault` gave, in its order, before
            // `openVault` takes them all.
            "keptVault" => {
                m.kept.extend_from_slice(input);
                return Ok(json!({}));
            }
            // A device of this browser, from its sealed state. The
            // attachment is the last head that it verified.
            "openVault" => {
                let kept = std::mem::take(&mut m.kept);
                let pass = secret(req, "passphrase")
                    .ok_or_else(|| ArchiveError::invalid("the request needs a passphrase"))?;
                let mut state = DeviceState::unseal(&bytes(req, "state")?, pass)?;
                if !input.is_empty() {
                    connected::apply_head_mark(&mut state, input)?;
                }
                let (session, cache) = connected::open_kept(c, state, clock, &kept)?;
                let mut service = connected::Service::new(c.clone(), &session.state)?;
                service.cache = cache;
                let mut web = Web {
                    service: Some(service),
                    session: Some(session),
                    kit: None,
                };
                // The kit that was not tested yet. A damaged one counts as
                // none, and never keeps the owner out of the vault.
                if let (Some(_), Some(s)) = (opt_text(req, "kit"), web.session.as_ref()) {
                    web.kit = kept_kit(s, &bytes(req, "kit")?).ok();
                }
                let vault = web.session.as_ref().map(|s| s.state.vault_id.clone());
                let warning = web.session.as_ref().and_then(|s| s.warning());
                m.web = Some(web);
                return Ok(json!({ "vaultId": vault, "warning": warning }));
            }
            // What the owner has to decide on a history that forks or lost
            // its end, and the decision. The device is the open one, or the
            // one of the sealed state and head mark, as for openVault.
            //
            // "prepareDecision" makes the new keys that a decision may need.
            // Its attachment is a head mark, which the page keeps and gives
            // to resolveHistory with the sealed state.
            "history" | "prepareDecision" | "resolveHistory" => {
                let open = m.web.as_ref().and_then(|w| w.session.as_ref());
                let state = match (opt_text(req, "state"), open) {
                    (Some(_), _) => {
                        let pass = secret(req, "passphrase").ok_or_else(|| {
                            ArchiveError::invalid("the request needs a passphrase")
                        })?;
                        let mut state = DeviceState::unseal(&bytes(req, "state")?, pass)?;
                        if !input.is_empty() {
                            connected::apply_head_mark(&mut state, input)?;
                        }
                        state
                    }
                    (None, Some(s)) => s.state.clone(),
                    (None, None) => {
                        return Err(ArchiveError::invalid("the request needs the device state"))
                    }
                };
                let store = drive_remote::VaultStore {
                    remote: c.device_remote(state.device(), &state.keys()?.device.seed()),
                    vault: state.vault(),
                };
                if op == "history" {
                    return drive_client::resolve::overview(&store, &state, clock);
                }
                let keep = drive_archive::Digest::parse_hex(text(req, "keep")?)?;
                if op == "prepareDecision" {
                    let state = drive_client::resolve::prepare(&store, &state, keep)?;
                    *output = connected::head_mark(&state)?;
                    return Ok(json!({ "prepared": true }));
                }
                let s = drive_client::resolve::resolve_history(
                    Arc::new(store),
                    state,
                    clock,
                    keep,
                    drive_client::resolve::Head::of(&req["lost"])?,
                    text(req, "confirm")?,
                    None,
                )?;
                let web = attach(s.state.clone(), None, c)?;
                let vault = web.session.as_ref().map(|s| s.state.vault_id.clone());
                m.web = Some(web);
                return Ok(json!({ "vaultId": vault }));
            }
            _ => {
                if let Some(v) = sharing::account_op(c, op, req)? {
                    return Ok(v);
                }
                match connected::pairing_op(&mut m.pairing, c, op, req, clock)? {
                    Some(connected::PairingAnswer::Value(v)) => return Ok(v),
                    Some(connected::PairingAnswer::Paired(state)) => {
                        let web = attach(*state, None, c)?;
                        let vault = web.session.as_ref().map(|s| s.state.vault_id.clone());
                        let head = web.session.as_ref().map(|s| s.head().0);
                        m.web = Some(web);
                        return Ok(json!({ "state": "paired", "vaultId": vault, "head": head,
                                      "firstSight": drive_client::pairing::FIRST_SIGHT }));
                    }
                    None => {}
                }
            }
        }
    }
    if let Some(Web {
        session: Some(s),
        service: Some(svc),
        ..
    }) = m.web.as_mut()
    {
        if let Some(v) = sharing::vault_op(s, svc.remote(), op, req)? {
            return Ok(v);
        }
        if let Some(v) = connected::dispatch(svc, s, op, req, input, output)? {
            return Ok(v);
        }
    }
    dispatch(&mut m.web, req, clock)
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
fn transport() -> Arc<dyn Http> {
    Arc::new(drive_remote::http::Native::default())
}

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
fn transport() -> Arc<dyn Http> {
    Arc::new(wasm::Worker)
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
        ErrorKind::Removed => "removed",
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

/// Opens the kit that `sealKit` closed for this device.
fn kept_kit(s: &Session, sealed: &[u8]) -> Result<Kit> {
    let text = crypto::open(sealed, &[&s.keys.device_unwrap], 1 << 16)?;
    let text = std::str::from_utf8(&text).map_err(|_| ArchiveError::malformed("the kept kit"))?;
    let kit = parse_kit(text, None)?;
    s.check_kit(&kit)?;
    Ok(kit)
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
        // The untested kit for the device itself, or null once it is tested.
        "sealKit" => {
            let w = web
                .as_ref()
                .ok_or_else(|| ArchiveError::invalid("no vault is open"))?;
            let sealed = match (&w.kit, &w.session) {
                (Some(kit), Some(s)) => {
                    let text = Zeroizing::new(kit.render(None, None));
                    let to = s.keys.device_unwrap.recipient();
                    Some(B64.encode(crypto::seal(text.as_bytes(), &[&to])))
                }
                _ => None,
            };
            Ok(json!({ "kit": sealed }))
        }
        "verifyKit" => {
            let kit = parse_kit(text(req, "kit")?, secret(req, "passphrase"))?;
            let s = session(web)?;
            s.check_kit(&kit)?;
            s.ensure_probe()?;
            recovery::round_trip(
                kit,
                // A kit of a later key opens the older history through the
                // supplementary envelopes, which a device does not read.
                vec![s.store.recovery_source(true)?],
                &Session::probe_path(),
                &s.probe_bytes(),
            )?;
            // A page reads the storage through the service only.
            s.state.kit_opened(false);
            if let Some(w) = web.as_mut() {
                w.kit = None;
            }
            Ok(
                json!({ "status": "recovery-ready", "recoveryRead": "service",
                       "note": recovery::kit_text(false) }),
            )
        }
        "refreshKit" => {
            let pass = || secret(req, "passphrase");
            let protected = matches!(Kit::parse(text(req, "kit")?)?, KitFile::Protected(_));
            let kit = parse_kit(text(req, "kit")?, pass())?;
            let s = session(web)?;
            let locations = s.store.locations()?.into_iter().map(|(_, hint)| hint);
            let kit = s.refresh_kit(kit, locations.collect())?;
            // A protected kit stays protected, with the same passphrase.
            let pass = if protected { pass() } else { None };
            Ok(json!({ "kit": kit.render(pass, work_factor(req)) }))
        }
        // -- A new recovery key, step by step. Each step can be repeated, and
        // the page keeps the device state after each.
        "recoveryKey" => session(web)?.recovery_overview(),
        "beginRecoveryKey" => {
            let locations = req["locations"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| l.as_str().map(str::to_string))
                .collect();
            let kit = session(web)?.begin_recovery_change(locations)?;
            Ok(json!({
                "text": kit.render(secret(req, "passphrase"), work_factor(req)),
                "epoch": kit.recovery_epoch,
            }))
        }
        "testRecoveryKey" => {
            let kit = parse_kit(text(req, "kit")?, secret(req, "passphrase"))?;
            session(web)?.test_recovery_kit(&kit)?;
            Ok(json!({ "tested": true }))
        }
        "continueRecoveryKey" => {
            let s = session(web)?;
            s.reload()?;
            let c = s.continue_recovery_change(req["limit"].as_u64().unwrap_or(50) as usize)?;
            Ok(json!({ "covered": c.covered, "outstanding": c.outstanding }))
        }
        "finishRecoveryKey" => {
            let kit = match opt_text(req, "kit") {
                Some(k) => Some(parse_kit(k, secret(req, "passphrase"))?),
                None => None,
            };
            session(web)?.finish_recovery_change(kit)?;
            if let Some(w) = web.as_mut() {
                w.kit = None;
            }
            Ok(json!({ "status": "recovery-ready" }))
        }
        "cancelRecoveryKey" => {
            session(web)?.cancel_recovery_change()?;
            Ok(json!({}))
        }
        // Whether a passphrase opens the stored state of this device, before
        // the state is sealed with another one.
        "checkPassphrase" => {
            let pass = secret(req, "passphrase")
                .ok_or_else(|| ArchiveError::invalid("the request needs a passphrase"))?;
            let state = DeviceState::unseal(&bytes(req, "state")?, pass)?;
            let s = session(web)?;
            if state.vault_id != s.state.vault_id || state.device_id != s.state.device_id {
                return Err(ArchiveError::invalid(
                    "the stored state is of another device",
                ));
            }
            Ok(json!({}))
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
                "recovery": drive_client::view::status_text(s.state.status),
            }))
        }
        "read" => read(req),
        #[cfg(any(feature = "fixtures", not(target_arch = "wasm32")))]
        other => fixtures::dispatch(web, other, req, clock),
        #[cfg(not(any(feature = "fixtures", not(target_arch = "wasm32"))))]
        other => {
            let _ = clock;
            Err(ArchiveError::invalid(format!("unknown operation {other}")))
        }
    }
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
                ErrorKind::Unsupported => Finding::UnsupportedFormat,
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
        from_snapshot: req["fromSnapshot"].as_u64(),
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
        fn drive_sleep(ms: f64);
        /// Sends the request whose JSON head (`method`, `url`, `headers`)
        /// and body it is given. The answer is memory from `drive_alloc`:
        /// a little-endian u32 status, a u32 length and the body. Status 0
        /// means that no whole answer arrived; the body then says why.
        fn drive_http(
            head: *const u8,
            head_len: usize,
            body: *const u8,
            body_len: usize,
            limit: usize,
        ) -> *mut u8;
    }

    /// The transport of a dedicated worker, where a request can block.
    pub struct Worker;

    impl drive_remote::http::Http for Worker {
        fn send(
            &self,
            r: &drive_remote::http::Request,
        ) -> Result<drive_remote::http::Response, String> {
            let headers: serde_json::Map<String, serde_json::Value> = r
                .headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone().into()))
                .collect();
            let head = serde_json::json!({ "method": r.method, "url": r.url, "headers": headers })
                .to_string();
            // SAFETY: the page reads both slices during the call and answers
            // with a buffer from `drive_alloc` of 8 bytes and the length.
            let (status, body) = unsafe {
                let ptr = drive_http(
                    head.as_ptr(),
                    head.len(),
                    r.body.as_ptr(),
                    r.body.len(),
                    r.limit,
                );
                let word = |at| u32::from_le_bytes(*(ptr.add(at) as *const [u8; 4]));
                let len = word(4) as usize;
                let all = Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, 8 + len));
                (
                    u32::from_le_bytes([all[0], all[1], all[2], all[3]]),
                    all[8..].to_vec(),
                )
            };
            if status == 0 {
                return Err(String::from_utf8_lossy(&body).into_owned());
            }
            if body.len() > r.limit {
                return Err("the answer is larger than its limit".into());
            }
            Ok(drive_remote::http::Response {
                status: status as u16,
                body,
            })
        }

        fn now(&self) -> f64 {
            // SAFETY: an import without arguments.
            unsafe { drive_now() }
        }

        fn sleep(&self, time: std::time::Duration) {
            // SAFETY: a plain number.
            unsafe { drive_sleep(time.as_secs_f64() * 1000.0) }
        }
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
        pack(answer, Vec::new(), false)
    }

    /// Like [`drive_call`], with an attachment of `data_len` bytes at
    /// `data` that is freed too. The answer is a little-endian u32 length
    /// and the JSON, then a u32 length and the attachment.
    ///
    /// # Safety
    /// Both buffers come from [`drive_alloc`].
    #[no_mangle]
    pub unsafe extern "C" fn drive_call_with(
        ptr: *mut u8,
        len: usize,
        data: *mut u8,
        data_len: usize,
    ) -> *mut u8 {
        let request = Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len));
        let input = Box::from_raw(std::ptr::slice_from_raw_parts_mut(data, data_len));
        let text = String::from_utf8_lossy(&request);
        let (answer, output) = super::call_with(&text, &input, clock);
        pack(answer, output, true)
    }

    fn pack(answer: String, output: Vec<u8>, attach: bool) -> *mut u8 {
        let body = answer.into_bytes();
        let mut out = Vec::with_capacity(8 + body.len() + output.len());
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        if attach {
            out.extend_from_slice(&(output.len() as u32).to_le_bytes());
            out.extend_from_slice(&output);
        }
        Box::into_raw(out.into_boxed_slice()) as *mut u8
    }
}
