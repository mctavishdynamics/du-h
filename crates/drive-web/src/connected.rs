//! The browser client behind the drive service. Control requests run
//! through the client core and its synchronous transport, in a dedicated
//! worker. Bodies of segments do not: the core seals and signs, the page
//! sends the bytes and hands the receipt back, so that a long transfer
//! never blocks the catalog. Reads work the same way: the page fetches a
//! whole segment with a signed request, and the core authenticates it
//! before any plaintext leaves this module.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use drive_archive::archive::Archive;
use drive_archive::catalog::{Node, NodeKind, VersionEntry};
use drive_archive::crypto::{self, Identity};
use drive_archive::model::{
    caps, segment_object_bound, Bootstrap, ManifestSecret, OpKind, Operation, SegmentRef,
    SegmentSecret, SidecarContent,
};
use drive_archive::{names, ArchiveError, Digest, Id};
use drive_client::media::{recipe, recipe_for};
use drive_client::pairing::{complete_pairing, fingerprint, PairingKeys, PAIRABLE};
use drive_client::search::SearchIndex;
use drive_client::state::{DeviceState, RecoveryStatus};
use drive_client::{seal_segment, Clock, Session, SourceHasher, StagedVersion};
use drive_protocol as wire;
use drive_remote::http::Http;
use drive_remote::{media_job, Backoff, RemoteStore, VaultStore};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::{number, opt_text, text, Result};

/// The plaintext segment size of a browser upload. A browser holds a few
/// segments in memory at once, so it uses smaller ones than the desktop.
pub const SEGMENT_BYTES: usize = 8 << 20;
/// The trash period of the retention defaults.
const TRASH_DAYS: u64 = 30;

/// Where the service is and the account session that requests carry.
#[derive(Clone)]
pub struct Connection {
    base: String,
    token: String,
    http: Arc<dyn Http>,
}

impl Connection {
    pub fn new(base: &str, token: &str, http: Arc<dyn Http>) -> Self {
        Self {
            base: base.into(),
            token: token.into(),
            http,
        }
    }

    pub fn remote(&self) -> RemoteStore {
        let mut r = RemoteStore::with_http(&self.base, &self.token, self.http.clone());
        // A page answers quickly and says what failed; the owner retries.
        r.backoff = Backoff {
            base: Duration::from_millis(250),
            cap: Duration::from_secs(1),
            attempts: 3,
        };
        r
    }

    fn device_remote(&self, device: Id, seed: &[u8; 32]) -> RemoteStore {
        self.remote().with_device(device, seed)
    }
}

fn state_seed(state: &DeviceState) -> Result<Zeroizing<[u8; 32]>> {
    hex::decode(&state.device_seed)
        .ok()
        .and_then(|b| b.try_into().ok())
        .map(Zeroizing::new)
        .ok_or_else(|| ArchiveError::malformed("the device seed"))
}

/// Opens the vault of a device state through the service.
pub fn open_session(c: &Connection, state: DeviceState, clock: Clock) -> Result<Session> {
    let store = VaultStore {
        remote: c.device_remote(state.device(), &*state_seed(&state)?),
        vault: state.vault(),
    };
    let mut s = Session::open(Arc::new(store), state, clock)?;
    s.segment_bytes = SEGMENT_BYTES;
    Ok(s)
}

/// One upload whose segments the page sends.
struct Upload {
    operation: Id,
    session: Id,
    version: Id,
    key: Identity,
    folder: Id,
    name: String,
    size: u64,
    mtime_ns: i64,
    segment_bytes: u64,
    /// The sealed attempt of each segment, and whether it has a receipt.
    segments: Vec<Option<(SegmentRef, SegmentSecret, Id, bool)>>,
    /// Hashes the plaintext in order; `next` is the next segment it wants.
    hasher: Option<SourceHasher>,
    next: u64,
    /// The signed manifest, once every segment has a receipt.
    manifest: Option<(Vec<u8>, Digest)>,
}

impl Upload {
    fn plain_len(&self, i: u64) -> u64 {
        self.size
            .saturating_sub(i * self.segment_bytes)
            .min(self.segment_bytes)
    }

    fn hash(&mut self, i: u64, plain: &[u8]) -> Result<()> {
        if i != self.next {
            return Err(ArchiveError::invalid(format!(
                "segment {i} came before segment {}",
                self.next
            )));
        }
        self.hasher
            .as_mut()
            .ok_or_else(|| ArchiveError::invalid("the upload is finished"))?
            .update(plain);
        self.next += 1;
        Ok(())
    }

    /// What a later page needs to resume the upload, as JSON. It holds the
    /// version key, so it leaves the module only encrypted.
    fn save(&self) -> Value {
        use age::secrecy::ExposeSecret;
        json!({
            "operation": self.operation.hex(), "session": self.session.hex(),
            "version": self.version.hex(), "key": self.key.secret().expose_secret(),
            "folder": self.folder.hex(), "name": self.name, "size": self.size,
            "mtimeNs": self.mtime_ns.to_string(), "segmentBytes": self.segment_bytes,
            "segments": self.segments.iter().map(|s| s.as_ref().filter(|s| s.3).map(|(r, p, a, _)| json!([
                r.object_id.hex(), r.ciphertext_length, r.ciphertext_digest.hex(),
                p.plaintext_length, p.plaintext_digest.hex(), a.hex(),
            ]))).collect::<Vec<_>>(),
        })
    }

    fn restore(v: &Value, window: u64) -> Result<Self> {
        let bad = || ArchiveError::malformed("a saved upload does not parse");
        let id = |x: &Value| Id::parse_hex(x.as_str().ok_or_else(bad)?);
        let digest = |x: &Value| Digest::parse_hex(x.as_str().ok_or_else(bad)?);
        let segments = v["segments"]
            .as_array()
            .ok_or_else(bad)?
            .iter()
            .map(|s| {
                if s.is_null() {
                    return Ok(None);
                }
                Ok(Some((
                    SegmentRef {
                        object_id: id(&s[0])?,
                        ciphertext_length: s[1].as_u64().ok_or_else(bad)?,
                        ciphertext_digest: digest(&s[2])?,
                    },
                    SegmentSecret {
                        plaintext_length: s[3].as_u64().ok_or_else(bad)?,
                        plaintext_digest: digest(&s[4])?,
                    },
                    id(&s[5])?,
                    true,
                )))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            operation: id(&v["operation"])?,
            session: id(&v["session"])?,
            version: id(&v["version"])?,
            key: Identity::parse(v["key"].as_str().ok_or_else(bad)?)?,
            folder: id(&v["folder"])?,
            name: v["name"].as_str().ok_or_else(bad)?.into(),
            size: v["size"].as_u64().ok_or_else(bad)?,
            mtime_ns: v["mtimeNs"]
                .as_str()
                .and_then(|t| t.parse().ok())
                .ok_or_else(bad)?,
            segment_bytes: v["segmentBytes"]
                .as_u64()
                .filter(|n| *n > 0)
                .ok_or_else(bad)?,
            segments,
            hasher: Some(SourceHasher::new(window)),
            next: 0,
            manifest: None,
        })
    }
}

/// A new device that waits for an owner device to approve it.
pub struct Pairing {
    keys: PairingKeys,
    request: Id,
    vault: Id,
    anchor: [u8; 32],
    label: String,
}

/// What the module keeps for a vault behind the service.
pub struct Service {
    pub connection: Connection,
    remote: RemoteStore,
    uploads: BTreeMap<String, Upload>,
    secrets: HashMap<Digest, (ManifestSecret, Identity)>,
    index: Option<SearchIndex>,
    /// Whole files that the page reads back, by a number.
    verifies: HashMap<u64, blake3::Hasher>,
    counter: u64,
}

impl Service {
    pub fn new(connection: Connection, state: &DeviceState) -> Result<Self> {
        Ok(Self {
            remote: connection.device_remote(state.device(), &*state_seed(state)?),
            connection,
            uploads: BTreeMap::new(),
            secrets: HashMap::new(),
            index: None,
            verifies: HashMap::new(),
            counter: 0,
        })
    }

    /// A fresh account session after the last one expired.
    pub fn reconnect(
        &mut self,
        connection: Connection,
        s: &mut Session,
        clock: Clock,
    ) -> Result<()> {
        *s = open_session(&connection, s.state.clone(), clock)?;
        self.remote = connection.device_remote(s.state.device(), &*state_seed(&s.state)?);
        self.connection = connection;
        Ok(())
    }

    /// The secret part of a version's manifest and its key, from memory
    /// after the first use.
    fn secret(&mut self, s: &Session, v: &VersionEntry) -> Result<&(ManifestSecret, Identity)> {
        if let Entry::Vacant(slot) = self.secrets.entry(v.manifest_digest) {
            let m = s
                .archive
                .manifest(&v.manifest_digest, &s.history, v.revision)?;
            let key = s.archive.version_key(m, &s.device_keyring())?;
            let secret = m.manifest.open_secret(&key)?;
            slot.insert((secret, key));
        }
        Ok(&self.secrets[&v.manifest_digest])
    }

    fn upload(&mut self, req: &Value) -> Result<&mut Upload> {
        self.uploads
            .get_mut(text(req, "upload")?)
            .ok_or_else(|| ArchiveError::missing("no such upload in this page"))
    }

    /// A signed request that the page sends itself.
    fn signed(&self, method: &str, path: &str, digest: &Digest) -> Value {
        let (url, head) = self.remote.prepare(method, path, digest);
        let head: serde_json::Map<String, Value> = head
            .into_iter()
            .map(|(k, v)| (k.to_string(), Value::String(v)))
            .collect();
        json!({ "method": method, "url": url, "headers": head })
    }
}

/// The revision times of the verified chain, for versions and trash.
fn times(s: &Session) -> HashMap<u64, (u64, Id)> {
    s.history
        .chain
        .iter()
        .map(|&i| &s.history.nodes[i])
        .filter_map(|n| {
            s.archive
                .revisions
                .get(&n.digest)
                .map(|r| (n.number, (r.revision.created_at, r.revision.signer_device)))
        })
        .collect()
}

fn node<'a>(s: &'a Session, req: &Value) -> Result<&'a Node> {
    let id = match opt_text(req, "id") {
        Some(t) if !t.is_empty() => Id::parse_hex(t)?,
        _ => s.state.root(),
    };
    s.catalog
        .nodes
        .get(&id)
        .filter(|n| !n.purged && !n.is_system())
        .ok_or_else(|| ArchiveError::missing("the item is no longer in the vault"))
}

/// The version that a request names: by version id, else the current one.
fn version(s: &Session, req: &Value) -> Result<(Node, VersionEntry)> {
    let n = node(s, req)?;
    let v = match opt_text(req, "version") {
        Some(t) => {
            let id = Id::parse_hex(t)?;
            n.versions.iter().find(|v| v.version_id == id && !v.purged)
        }
        None => n.current_version(),
    }
    .ok_or_else(|| ArchiveError::missing("the version is no longer retained"))?;
    Ok((n.clone(), v.clone()))
}

fn has_caps(s: &Session, need: u64) -> bool {
    s.history.head().is_some_and(|h| {
        h.state.capabilities(
            s.state.device(),
            &s.keys.device.public(),
            h.number,
            (s.clock)(),
        ) & need
            == need
    })
}

/// `name (2).ext`, with the first number whose name is free.
fn numbered(name: &str, taken: &HashSet<String>) -> String {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    };
    (2..)
        .map(|n| format!("{stem} ({n}){ext}"))
        .find(|c| !taken.contains(&names::collision_key(c)))
        .expect("a free number")
}

/// The live siblings below a folder: collision key, exact name and node.
fn siblings(s: &Session, folder: Id) -> Vec<(String, Vec<u8>, Id, NodeKind)> {
    s.catalog
        .children(folder)
        .into_iter()
        .filter(|n| !n.purged && n.trashed.is_none())
        .map(|n| {
            (
                names::collision_key(&n.name_text()),
                n.name.clone(),
                n.id,
                n.kind,
            )
        })
        .collect()
}

fn entry(n: &Node, similar: bool) -> Value {
    let v = n.current_version();
    json!({
        "id": n.id.hex(),
        "name": n.name_text(),
        "kind": if n.kind == NodeKind::Folder { "folder" } else { "file" },
        "version": v.map(|v| v.version_id.hex()),
        "revision": v.map(|v| v.revision).unwrap_or(n.created_revision),
        "versions": n.versions.iter().filter(|v| !v.purged).count(),
        "similar": similar,
        "media": v.and_then(|_| recipe_for(&n.name, "")).map(|r| r.id),
    })
}

/// Commits one change, repeating it on the new head when another device
/// moved the head first.
fn commit(
    s: &mut Session,
    staged: &[StagedVersion],
    mut build: impl FnMut(&mut Session) -> Result<Operation>,
) -> Result<u64> {
    let mut attempt = 0;
    loop {
        let op = build(s)?;
        match s.commit(vec![op], staged) {
            Ok(n) => return Ok(n),
            Err(e) if e.message.contains("staleHead") && attempt < 3 => {
                attempt += 1;
                s.reload()?;
            }
            Err(e) => {
                // The answer may be lost: the manifest decides.
                if let Some(m) = staged.first().map(|v| v.manifest_digest) {
                    if s.reload().is_ok() {
                        if let Some(v) = s
                            .catalog
                            .nodes
                            .values()
                            .flat_map(|n| &n.versions)
                            .find(|v| v.manifest_digest == m)
                        {
                            return Ok(v.revision);
                        }
                    }
                }
                return Err(e);
            }
        }
    }
}

/// Operations that need no vault: pairing a new device. `Ok(None)` when
/// the operation is none of them.
pub fn pairing_op(
    pairing: &mut Option<Pairing>,
    c: &Connection,
    op: &str,
    req: &Value,
    clock: Clock,
) -> Result<Option<PairingAnswer>> {
    match op {
        "pair" => {
            let keys = PairingKeys::generate();
            let created = c
                .device_remote(keys.device_id, &keys.signing.seed())
                .create_pairing(&wire::CreatePairing {
                    vault_id: None,
                    device_id: keys.device_id.hex(),
                    signing_key: hex::encode(keys.signing.public()),
                    unwrap_recipient: keys.unwrap_recipient(),
                    platform: "browser".into(),
                    capabilities: PAIRABLE & (caps::READ | caps::CONTRIBUTE | caps::DERIVE),
                })?;
            let (bootstrap, _) = Bootstrap::open(&created.bootstrap)?;
            let request = Id::parse_hex(&created.request_id)?;
            let code = fingerprint(
                &bootstrap.trust_anchor,
                request,
                keys.device_id,
                &keys.signing.public(),
                &keys.unwrap_recipient(),
            );
            *pairing = Some(Pairing {
                keys,
                request,
                vault: Id::parse_hex(&created.vault_id)?,
                anchor: bootstrap.trust_anchor,
                label: opt_text(req, "label").unwrap_or("browser").into(),
            });
            Ok(Some(PairingAnswer::Value(json!({
                "request": request.hex(), "fingerprint": code, "expiresAt": created.expires_at,
            }))))
        }
        "pairStatus" => {
            let p = pairing
                .as_ref()
                .ok_or_else(|| ArchiveError::invalid("no pairing is in progress"))?;
            let seed = p.keys.signing.seed();
            let info = c
                .device_remote(p.keys.device_id, &seed)
                .get_pairing(p.request)?;
            match info.state.as_str() {
                "approved" => {}
                "pending" => return Ok(Some(PairingAnswer::Value(json!({ "state": "pending" })))),
                other => {
                    let other = other.to_string();
                    *pairing = None;
                    return Ok(Some(PairingAnswer::Value(json!({ "state": other }))));
                }
            }
            let missing = || ArchiveError::malformed("the approval is incomplete");
            let envelope = wire::b64::decode(info.envelope.as_deref().ok_or_else(missing)?)
                .map_err(ArchiveError::malformed)?;
            let grant = Id::parse_hex(info.grant_id.as_deref().ok_or_else(missing)?)?;
            let state = complete_pairing(
                Arc::new(VaultStore {
                    remote: c.device_remote(p.keys.device_id, &seed),
                    vault: p.vault,
                }),
                &p.keys,
                p.anchor,
                p.vault,
                grant,
                &envelope,
                &p.label,
                clock,
            )?;
            *pairing = None;
            Ok(Some(PairingAnswer::Paired(Box::new(state))))
        }
        _ => Ok(None),
    }
}

pub enum PairingAnswer {
    Value(Value),
    Paired(Box<DeviceState>),
}

/// Answers the operations of a vault behind the service. `input` is the
/// binary attachment of the request; `output` receives the one of the
/// answer. `Ok(None)` when the operation is none of these.
pub fn dispatch(
    svc: &mut Service,
    s: &mut Session,
    op: &str,
    req: &Value,
    input: &[u8],
    output: &mut Vec<u8>,
) -> Result<Option<Value>> {
    let vault = s.state.vault();
    let answer = match op {
        "refresh" => {
            let before = s.head().0;
            s.reload()?;
            json!({ "head": s.head().0, "changed": s.head().0 != before })
        }
        // The last verified head, for a page that opens this device again:
        // a store that shows an older history is then a rollback. Only this
        // device can read or make it.
        "sealHead" => {
            let (n, d) = s.head();
            let mark = json!({ "n": n, "d": d.hex(), "t": s.state.last_verified_at,
                               "r": crate::status_text(s.state.status) });
            *output = crypto::seal(mark.to_string().as_bytes(), &[&s.keys.catalog.recipient()]);
            json!({ "head": n })
        }
        "vault" => {
            let h = s.history.head().expect("open session");
            json!({
                "vaultId": s.state.vault_id, "deviceId": s.state.device_id,
                "label": s.state.device_label, "head": h.number,
                "headDigest": h.digest.hex(), "verifiedAt": s.state.last_verified_at,
                "owner": s.keys.owner.is_some() && has_caps(s, caps::MANAGE),
                "contribute": has_caps(s, caps::CONTRIBUTE),
                "derive": has_caps(s, caps::DERIVE),
                "recoveryEpoch": s.state.recovery_epoch,
                "recovery": crate::status_text(s.state.status),
                "root": s.state.root().hex(),
                "witnesses": h.state.witness_keys.len(),
            })
        }
        // -- the tree -------------------------------------------------------------
        "folder" => {
            let folder = node(s, req)?;
            if folder.kind != NodeKind::Folder {
                return Err(ArchiveError::invalid("the item is not a folder"));
            }
            let mut crumbs = Vec::new();
            let mut at = folder;
            while at.id != s.state.root() {
                crumbs.push(json!({ "id": at.id.hex(), "name": at.name_text() }));
                match s.catalog.nodes.get(&at.parent) {
                    Some(p) => at = p,
                    None => break,
                }
            }
            crumbs.reverse();
            let kids: Vec<&Node> = s
                .catalog
                .children(folder.id)
                .into_iter()
                .filter(|n| !n.purged && n.trashed.is_none() && !n.is_system())
                .collect();
            let mut seen: HashMap<String, usize> = HashMap::new();
            for n in &kids {
                *seen
                    .entry(names::collision_key(&n.name_text()))
                    .or_default() += 1;
            }
            json!({
                "id": folder.id.hex(), "path": crumbs, "head": s.head().0,
                "trashed": s.catalog.in_trash(folder.id),
                "entries": kids.iter().map(|n| {
                    entry(n, seen[&names::collision_key(&n.name_text())] > 1)
                }).collect::<Vec<_>>(),
            })
        }
        // Sizes and times are in the encrypted manifests: the page asks for
        // the rows that it shows.
        "facts" => {
            let ids = req["ids"].as_array().cloned().unwrap_or_default();
            let mut out = serde_json::Map::new();
            for id in ids.iter().filter_map(|v| v.as_str()) {
                let Ok((_, v)) = version(s, &json!({ "id": id })) else {
                    continue;
                };
                out.insert(
                    id.into(),
                    match svc.secret(s, &v) {
                        Ok((m, _)) => json!({
                            "size": m.size, "mtimeMs": m.mtime_ns / 1_000_000,
                            "contentType": m.content_type,
                        }),
                        Err(e) => json!({ "error": e.message }),
                    },
                );
            }
            Value::Object(out)
        }
        "folders" => {
            let mut list: Vec<Value> = s
                .catalog
                .nodes
                .values()
                .filter(|n| {
                    n.kind == NodeKind::Folder
                        && !n.purged
                        && !n.is_system()
                        && !s.catalog.in_trash(n.id)
                })
                .map(|n| {
                    json!({ "id": n.id.hex(), "name": n.name_text(),
                            "parent": if n.id == s.state.root() { Value::Null } else { json!(n.parent.hex()) } })
                })
                .collect();
            list.sort_by_key(|v| v["name"].as_str().map(names::collision_key));
            json!({ "folders": list })
        }
        "versions" => {
            let n = node(s, req)?.clone();
            let times = times(s);
            let labels = labels(s);
            let mut out = Vec::new();
            for v in n.versions.iter().rev() {
                let (at, device) = times.get(&v.revision).copied().unwrap_or((0, Id::ZERO));
                let size = if v.purged {
                    None
                } else {
                    svc.secret(s, v).ok().map(|(m, _)| m.size)
                };
                out.push(json!({
                    "version": v.version_id.hex(), "revision": v.revision, "at": at,
                    "device": labels.get(&device).cloned().unwrap_or_else(|| device.hex()[..8].to_string()),
                    "size": size, "purged": v.purged,
                    "current": n.current_version().is_some_and(|c| c.version_id == v.version_id),
                }));
            }
            json!({ "id": n.id.hex(), "name": n.name_text(), "versions": out })
        }
        "trashList" => {
            let times = times(s);
            let now = (s.clock)();
            let mut out: Vec<Value> = Vec::new();
            for n in s.catalog.nodes.values().filter(|n| !n.purged) {
                let Some(t) = &n.trashed else { continue };
                let at = times.get(&t.revision).map_or(0, |x| x.0);
                out.push(json!({
                    "id": n.id.hex(), "name": n.name_text(),
                    "kind": if n.kind == NodeKind::Folder { "folder" } else { "file" },
                    "from": s.catalog.display_path(t.original_parent), "at": at,
                    "daysLeft": (TRASH_DAYS * 86400).saturating_sub(now.saturating_sub(at)).div_ceil(86400),
                }));
            }
            out.sort_by_key(|v| std::cmp::Reverse(v["at"].as_u64()));
            json!({ "items": out })
        }
        "search" => {
            if svc
                .index
                .as_ref()
                .is_none_or(|i| i.coverage().revision != s.catalog.revision)
            {
                svc.index = Some(SearchIndex::build(&s.catalog));
            }
            let index = svc.index.as_ref().expect("built");
            let c = index.coverage();
            let hits = index.query(text(req, "query")?, false, 200);
            json!({
                "entries": hits.iter().filter_map(|h| s.catalog.nodes.get(&h.id).map(|n| {
                    let mut e = entry(n, false);
                    e["path"] = json!(h.path);
                    e["parent"] = json!(n.parent.hex());
                    e
                })).collect::<Vec<_>>(),
                "coverage": { "indexed": c.indexed, "total": c.total },
            })
        }
        // -- changes --------------------------------------------------------------
        "newFolder" => {
            let folder = node(s, req)?.id;
            let name = text(req, "name")?.to_string();
            let id = Id::random();
            let n = commit(s, &[], |s| {
                s.check_name(folder, name.as_bytes(), None, &[])?;
                let mut op = Operation::new(OpKind::CreateFolder, id);
                op.parent_id = Some(folder);
                op.name = Some(name.as_bytes().to_vec());
                Ok(op)
            })?;
            json!({ "id": id.hex(), "revision": n })
        }
        "renameItem" => {
            let id = node(s, req)?.id;
            let name = text(req, "name")?.to_string();
            let n = commit(s, &[], |s| {
                let parent = node(s, req)?.parent;
                s.check_name(parent, name.as_bytes(), Some(id), &[])?;
                let mut op = Operation::new(OpKind::Rename, id);
                op.name = Some(name.as_bytes().to_vec());
                Ok(op)
            })?;
            json!({ "revision": n })
        }
        "moveItem" => {
            let id = node(s, req)?.id;
            let folder = node(s, &json!({ "id": text(req, "folder")? }))?.id;
            let n = commit(s, &[], |s| {
                if s.catalog.is_ancestor_or_self(id, folder) {
                    return Err(ArchiveError::invalid("a folder cannot move into itself"));
                }
                let name = s.catalog.nodes[&id].name.clone();
                s.check_name(folder, &name, Some(id), &[])?;
                let mut op = Operation::new(OpKind::Move, id);
                op.parent_id = Some(folder);
                Ok(op)
            })?;
            json!({ "revision": n })
        }
        "trashItem" => {
            let id = node(s, req)?.id;
            let n = commit(s, &[], |_| Ok(Operation::new(OpKind::Trash, id)))?;
            json!({ "revision": n })
        }
        "untrashItem" => {
            let id = node(s, req)?.id;
            let n = commit(s, &[], |s| {
                let n = &s.catalog.nodes[&id];
                let t = n
                    .trashed
                    .as_ref()
                    .ok_or_else(|| ArchiveError::invalid("the item is not in the trash"))?;
                let home = t.original_parent;
                let gone =
                    s.catalog.nodes.get(&home).is_none_or(|p| p.purged) || s.catalog.in_trash(home);
                // Its folder may be gone: then it returns to the top.
                let parent = if gone { s.state.root() } else { home };
                s.check_name(parent, &n.name, Some(id), &[])?;
                let mut op = Operation::new(OpKind::RestoreFromTrash, id);
                if gone {
                    op.parent_id = Some(parent);
                }
                Ok(op)
            })?;
            json!({ "revision": n })
        }
        "purgeItem" => {
            let id = node(s, req)?.id;
            let n = commit(s, &[], |_| Ok(Operation::new(OpKind::Purge, id)))?;
            json!({ "revision": n })
        }
        "restoreItemVersion" => {
            let (n, v) = version(s, req)?;
            let r = commit(s, &[], |_| {
                let mut op = Operation::new(OpKind::RestoreVersion, n.id);
                op.version_id = Some(v.version_id);
                op.manifest_digest = Some(v.manifest_digest);
                Ok(op)
            })?;
            json!({ "revision": r })
        }
        // -- uploads --------------------------------------------------------------
        "preflight" => {
            let folder = node(s, req)?.id;
            let have = siblings(s, folder);
            let mut batch: HashSet<String> = HashSet::new();
            let list = req["names"].as_array().cloned().unwrap_or_default();
            json!({ "names": list.iter().filter_map(|v| v.as_str()).map(|name| {
                if let Err(p) = names::check(name.as_bytes()) {
                    return json!({ "name": name, "state": "invalid", "reason": p.text() });
                }
                let key = names::collision_key(name);
                if !batch.insert(key.clone()) {
                    return json!({ "name": name, "state": "duplicate" });
                }
                match have.iter().find(|x| x.1 == name.as_bytes()).or_else(|| have.iter().find(|x| x.0 == key)) {
                    None => json!({ "name": name, "state": "ok" }),
                    Some((_, exact, id, kind)) => json!({
                        "name": name,
                        "state": if exact == name.as_bytes() { "identical" } else { "similar" },
                        "existing": { "id": id.hex(), "name": String::from_utf8_lossy(exact),
                                      "kind": if *kind == NodeKind::Folder { "folder" } else { "file" } },
                    }),
                }
            }).collect::<Vec<_>>() })
        }
        "uploadStart" => {
            let folder = node(s, req)?.id;
            let name = text(req, "name")?;
            names::validate(name.as_bytes())?;
            let size = number(req, "size")?;
            let seg = s.segment_bytes as u64;
            let count = size.div_ceil(seg);
            let bounds: Vec<u64> = (0..count)
                .map(|i| segment_object_bound((size - i * seg).min(seg)))
                .collect();
            let operation = Id::random();
            let info = svc.remote.start_upload(vault, operation, &bounds)?;
            let id = operation.hex();
            svc.uploads.insert(
                id.clone(),
                Upload {
                    operation,
                    session: Id::parse_hex(&info.session_id)?,
                    version: Id::random(),
                    key: Identity::generate(),
                    folder,
                    name: name.into(),
                    size,
                    mtime_ns: (req["mtimeMs"].as_f64().unwrap_or(0.0) * 1e6) as i64,
                    segment_bytes: seg,
                    segments: (0..count).map(|_| None).collect(),
                    hasher: Some(SourceHasher::new(s.window_bytes)),
                    next: 0,
                    manifest: None,
                },
            );
            json!({ "upload": id, "segmentBytes": seg, "segments": count })
        }
        // Seals the next segment; the answer is the signed request and, as
        // the attachment, the body to send.
        "uploadSeal" => {
            let index = number(req, "index")?;
            let u = svc.upload(req)?;
            if input.len() as u64 != u.plain_len(index) || input.is_empty() {
                return Err(ArchiveError::invalid(
                    "source changed: a segment has another length",
                ));
            }
            u.hash(index, input)?;
            let sealed = seal_segment(&u.key, input);
            let attempt = Id::random();
            let digest = sealed.reference.ciphertext_digest;
            let path = RemoteStore::segment_path(
                u.session,
                index,
                attempt,
                sealed.reference.object_id,
                sealed.object.len() as u64,
                &digest,
            );
            u.segments[index as usize] = Some((sealed.reference, sealed.secret, attempt, false));
            *output = sealed.object;
            svc.signed("PUT", &path, &digest)
        }
        // The same sealed bytes again, with a fresh signature.
        "uploadSign" => {
            let index = number(req, "index")?;
            let u = svc.upload(req)?;
            let (r, _, attempt, _) = u
                .segments
                .get(index as usize)
                .and_then(|x| x.as_ref())
                .ok_or_else(|| ArchiveError::invalid("the segment is not sealed"))?;
            let digest = r.ciphertext_digest;
            let path = RemoteStore::segment_path(
                u.session,
                index,
                *attempt,
                r.object_id,
                r.ciphertext_length,
                &digest,
            );
            svc.signed("PUT", &path, &digest)
        }
        "uploadConfirm" => {
            let index = number(req, "index")?;
            let receipt: wire::Receipt = serde_json::from_value(req["receipt"].clone())
                .map_err(|e| ArchiveError::malformed(format!("the receipt: {e}")))?;
            let u = svc.upload(req)?;
            let slot = u
                .segments
                .get_mut(index as usize)
                .and_then(|x| x.as_mut())
                .ok_or_else(|| ArchiveError::invalid("the segment is not sealed"))?;
            if receipt.segment_index != index
                || receipt.object_id != slot.0.object_id.hex()
                || receipt.digest != slot.0.ciphertext_digest.hex()
                || receipt.length != slot.0.ciphertext_length
            {
                return Err(ArchiveError::invalid(
                    "the service confirmed other bytes for this segment",
                ));
            }
            slot.3 = true;
            let done = u.segments.iter().flatten().filter(|x| x.3).count();
            *output = crypto::seal(
                &Zeroizing::new(u.save().to_string().into_bytes()),
                &[&s.keys.catalog.recipient()],
            );
            json!({ "confirmed": done })
        }
        // An upload of an earlier page, from its saved state. The owner
        // chose the file again; its confirmed segments are read back first.
        "uploadResume" => {
            let saved = Zeroizing::new(
                crypto::open(input, &[&s.keys.catalog], 64 << 20)
                    .map_err(|e| e.context("the saved upload"))?
                    .to_vec(),
            );
            let v: Value = serde_json::from_slice(&saved)
                .map_err(|_| ArchiveError::malformed("a saved upload does not parse"))?;
            let u = Upload::restore(&v, s.window_bytes)?;
            let id = u.operation.hex();
            let answer = json!({
                "upload": id, "name": u.name, "size": u.size, "folder": u.folder.hex(),
                "mtimeMs": u.mtime_ns / 1_000_000, "segmentBytes": u.segment_bytes,
                "confirmed": u.segments.iter().map(|x| x.is_some()).collect::<Vec<_>>(),
            });
            svc.uploads.insert(id, u);
            answer
        }
        "uploadRehash" => {
            let index = number(req, "index")?;
            let u = svc.upload(req)?;
            let same = u
                .segments
                .get(index as usize)
                .and_then(|x| x.as_ref())
                .is_some_and(|x| {
                    x.1.plaintext_length == input.len() as u64
                        && x.1.plaintext_digest == Digest::of(input)
                });
            if !same {
                return Err(ArchiveError::invalid(
                    "source changed: a confirmed segment differs from the chosen file",
                ));
            }
            u.hash(index, input)?;
            json!({})
        }
        "uploadFinish" => {
            let id = text(req, "upload")?.to_string();
            let policy = opt_text(req, "collision").unwrap_or("ask").to_string();
            let u = svc.upload(req)?;
            if u.next != u.segments.len() as u64
                || u.segments.iter().any(|x| x.as_ref().is_none_or(|x| !x.3))
            {
                return Err(ArchiveError::invalid("a segment has no receipt"));
            }
            let (refs, secrets): (Vec<_>, Vec<_>) = u
                .segments
                .iter()
                .flatten()
                .map(|(r, p, _, _)| (r.clone(), p.clone()))
                .unzip();
            // The manifest is built once, so that a commit that failed can
            // run again with the same version.
            if u.manifest.is_none() {
                let hasher = u
                    .hasher
                    .take()
                    .ok_or_else(|| ArchiveError::invalid("the upload is finished"))?;
                u.manifest = Some(s.build_manifest(
                    &u.key,
                    u.version,
                    refs,
                    secrets,
                    hasher.finish(),
                    u.mtime_ns,
                    &u.name,
                )?);
            }
            let (manifest, digest) = u.manifest.clone().expect("built");
            let staged = StagedVersion {
                version_id: u.version,
                manifest_digest: digest,
            };
            let (folder, name, session, mtime) = (u.folder, u.name.clone(), u.session, u.mtime_ns);
            svc.remote.put_manifest(session, &manifest)?;
            let new_node = Id::random();
            let version_id = staged.version_id;
            let revision = commit(s, std::slice::from_ref(&staged), |s| {
                let have = siblings(s, folder);
                let key = names::collision_key(&name);
                let same = have.iter().find(|x| x.1 == name.as_bytes());
                let alike = same.or_else(|| have.iter().find(|x| x.0 == key));
                let mut create = Operation::new(OpKind::CreateFile, new_node);
                create.parent_id = Some(folder);
                create.version_id = Some(version_id);
                create.manifest_digest = Some(digest);
                create.mtime_ns = Some(mtime);
                create.name = Some(name.as_bytes().to_vec());
                match (alike, policy.as_str()) {
                    (None, _) => Ok(create),
                    (Some((_, _, id, NodeKind::File)), "newVersion") => {
                        let mut op = Operation::new(OpKind::AddVersion, *id);
                        op.version_id = Some(version_id);
                        op.manifest_digest = Some(digest);
                        Ok(op)
                    }
                    // Names that differ in bytes stay exact.
                    (Some(_), "keepBoth") if same.is_none() => Ok(create),
                    (Some(_), "keepBoth") => {
                        let taken = have.iter().map(|x| x.0.clone()).collect();
                        create.name = Some(numbered(&name, &taken).into_bytes());
                        Ok(create)
                    }
                    (Some((_, n, _, _)), _) => Err(ArchiveError::invalid(format!(
                        "name collision: {} exists",
                        String::from_utf8_lossy(n)
                    ))),
                }
            })?;
            svc.uploads.remove(&id);
            let node = s
                .catalog
                .nodes
                .values()
                .find(|n| n.versions.iter().any(|v| v.version_id == version_id));
            json!({ "revision": revision, "version": version_id.hex(),
                    "id": node.map(|n| n.id.hex()),
                    "media": node.and_then(|n| recipe_for(&n.name, "")).map(|r| r.id) })
        }
        "uploadCancel" => {
            let u = svc.upload(req)?;
            let (session, operation) = (u.session, u.operation);
            svc.remote.cancel_upload(session, operation)?;
            svc.uploads.remove(text(req, "upload")?);
            json!({})
        }
        // -- reads ----------------------------------------------------------------
        "readPlan" => {
            let (n, v) = version(s, req)?;
            let (m, _) = svc.secret(s, &v)?;
            json!({
                "name": n.name_text(), "size": m.size, "contentType": m.content_type,
                "version": v.version_id.hex(),
                "segments": m.segments.iter().map(|x| x.plaintext_length).collect::<Vec<_>>(),
            })
        }
        "segmentRequest" => {
            let (_, v) = version(s, req)?;
            let seg = segment(s, &v, number(req, "index")?)?;
            svc.signed(
                "GET",
                &RemoteStore::object_path(vault, v.version_id, seg.object_id),
                &Digest::of(&[]),
            )
        }
        // Authenticates a fetched segment and answers its plaintext.
        "segmentOpen" => {
            let (_, v) = version(s, req)?;
            let index = number(req, "index")?;
            let seg = segment(s, &v, index)?;
            let (m, key) = svc.secret(s, &v)?;
            let plain = Archive::open_segment(input, &seg, &m.segments[index as usize], key)?;
            output.extend_from_slice(&plain);
            json!({})
        }
        // A whole version read back, compared with the digest of its source.
        "verifyStart" => {
            svc.counter += 1;
            svc.verifies.insert(svc.counter, blake3::Hasher::new());
            json!({ "verify": svc.counter })
        }
        "verifyUpdate" => {
            svc.verifies
                .get_mut(&number(req, "verify")?)
                .ok_or_else(|| ArchiveError::invalid("no such verification"))?
                .update(input);
            json!({})
        }
        "verifyFinish" => {
            let h = svc
                .verifies
                .remove(&number(req, "verify")?)
                .ok_or_else(|| ArchiveError::invalid("no such verification"))?;
            let (_, v) = version(s, req)?;
            let want = svc.secret(s, &v)?.0.file_digest;
            json!({ "matches": want.0 == *h.finalize().as_bytes() })
        }
        // -- previews -------------------------------------------------------------
        "sidecarsRequest" => {
            let (_, v) = version(s, req)?;
            svc.signed(
                "GET",
                &RemoteStore::path(&format!(
                    "/vaults/{vault}/sidecars?version={}",
                    v.version_id
                )),
                &Digest::of(&[]),
            )
        }
        "sidecarOpen" => {
            let (_, v) = version(s, req)?;
            let list: wire::Sidecars = serde_json::from_slice(input)
                .map_err(|_| ArchiveError::malformed("the derivatives do not parse"))?;
            let records: Vec<Vec<u8>> = list.sidecars.into_iter().map(|x| x.record).collect();
            match s.best_sidecar(&records, &v, text(req, "role")?) {
                Some((_, c)) => {
                    *output = c.payload;
                    json!({ "state": "ready", "width": c.width, "height": c.height, "contentType": c.content_type })
                }
                None => json!({ "state": "pending" }),
            }
        }
        // Previews that the page made, as one attachment of the payloads.
        "publishPreviews" => {
            let (n, v) = version(s, req)?;
            let r = recipe_for(&n.name, "")
                .ok_or_else(|| ArchiveError::invalid("the file has no preview recipe"))?;
            let job = media_job(&v, r).key();
            let mut at = 0;
            let mut records = Vec::new();
            for item in req["items"].as_array().cloned().unwrap_or_default() {
                let role = text(&item, "role")?;
                if !r.roles.contains(&role) || recipe(r.id).is_none() {
                    return Err(ArchiveError::invalid("the recipe has no such role"));
                }
                let len = number(&item, "length")? as usize;
                let payload = input
                    .get(at..at + len)
                    .ok_or_else(|| ArchiveError::invalid("the previews are cut short"))?
                    .to_vec();
                at += len;
                records.push(s.seal_sidecar(
                    &v,
                    r,
                    role,
                    job,
                    &SidecarContent {
                        content_type: text(&item, "contentType")?.into(),
                        width: number(&item, "width")?,
                        height: number(&item, "height")?,
                        payload,
                    },
                ));
            }
            svc.remote.publish_sidecars(vault, records)?;
            json!({})
        }
        "requestPreviews" => {
            let (n, v) = version(s, req)?;
            if let Some(r) = recipe_for(&n.name, "") {
                svc.remote.request_derivatives(s, &v, r)?;
            }
            json!({})
        }
        // -- devices --------------------------------------------------------------
        // A device that does not own the vault sees its own grant only,
        // from the history that it verified.
        "devices" if !has_caps(s, caps::MANAGE) => {
            let h = s.history.head().expect("open session");
            let held = h.state.capabilities(
                s.state.device(),
                &s.keys.device.public(),
                h.number,
                (s.clock)(),
            );
            json!({ "devices": [{
                "device": s.state.device_id, "label": s.state.device_label, "state": "current",
                "capabilities": caps::names(held), "lastSeen": (s.clock)(), "thisDevice": true,
            }] })
        }
        "devices" => {
            let list = svc.remote.devices(vault)?;
            let labels = labels(s);
            json!({ "devices": list.iter().map(|d| json!({
                "device": d.device_id,
                "label": Id::parse_hex(&d.device_id).ok().and_then(|i| labels.get(&i).cloned()),
                "state": d.state, "capabilities": caps::names(d.capabilities),
                "lastSeen": d.last_seen, "thisDevice": d.device_id == s.state.device_id,
            })).collect::<Vec<_>>() })
        }
        "pairings" => {
            let list = svc.remote.list_pairings(vault)?;
            json!({ "pairings": list.iter().map(|p| json!({
                "request": p.request_id, "platform": p.platform, "device": p.device_id,
                "capabilities": caps::names(p.capabilities), "expiresAt": p.expires_at,
            })).collect::<Vec<_>>() })
        }
        // The owner types the code that the new device shows; the core
        // compares it with the code of the request it received.
        "approvePairing" => {
            let request = Id::parse_hex(text(req, "request")?)?;
            let info = svc.remote.get_pairing(request)?;
            let asked = drive_remote::pairing_request(&info)?;
            let a = s.approve_pairing(
                &asked,
                text(req, "code")?,
                text(req, "label")?,
                asked.capabilities & PAIRABLE,
            )?;
            svc.remote.decide_pairing(
                request,
                &wire::DecidePairing {
                    decision: "approve".into(),
                    grant_id: Some(a.grant_id.hex()),
                    access_epoch: Some(a.access_epoch),
                    envelope: Some(wire::b64::encode(&a.envelope)),
                },
            )?;
            json!({ "state": "approved" })
        }
        "rejectPairing" => {
            svc.remote.decide_pairing(
                Id::parse_hex(text(req, "request")?)?,
                &wire::DecidePairing {
                    decision: "reject".into(),
                    grant_id: None,
                    access_epoch: None,
                    envelope: None,
                },
            )?;
            json!({ "state": "rejected" })
        }
        "revokeDevice" => {
            let n = s.revoke_device(Id::parse_hex(text(req, "device")?)?)?;
            json!({ "revoked": n })
        }
        // -- maintenance ------------------------------------------------------------
        "coverage" => serde_json::to_value(svc.remote.coverage(vault)?)
            .map_err(|e| ArchiveError::malformed(e.to_string()))?,
        "plans" => serde_json::to_value(svc.remote.plans(vault)?)
            .map_err(|e| ArchiveError::malformed(e.to_string()))?,
        "cancelPlan" => serde_json::to_value(svc.remote.cancel_plan(vault, text(req, "plan")?)?)
            .map_err(|e| ArchiveError::malformed(e.to_string()))?,
        "snapshot" => {
            let snap = svc.remote.put_record(vault, &s.snapshot()?)?;
            svc.remote.put_record(vault, &s.checkpoint())?;
            json!({ "revision": snap.number })
        }
        _ => return Ok(None),
    };
    Ok(Some(answer))
}

/// Raises the last verified head and the recovery status of a state to a
/// mark that `sealHead` made.
pub fn apply_head_mark(state: &mut DeviceState, sealed: &[u8]) -> Result<()> {
    let key = Identity::parse(&state.catalog_key)?;
    let plain = crypto::open(sealed, &[&key], 4096)?;
    let bad = || ArchiveError::malformed("the head mark does not parse");
    let v: Value = serde_json::from_slice(&plain).map_err(|_| bad())?;
    let n = v["n"].as_u64().ok_or_else(bad)?;
    if n > state.last_head_number {
        state.last_head_number = n;
        state.last_head_digest = v["d"].as_str().ok_or_else(bad)?.into();
        state.last_verified_at = v["t"].as_u64().unwrap_or(0);
    }
    match v["r"].as_str() {
        Some("recovery-ready") => state.status = RecoveryStatus::RecoveryReady,
        Some("kit-exported") if state.status == RecoveryStatus::Created => {
            state.status = RecoveryStatus::KitExported;
        }
        _ => {}
    }
    Ok(())
}

fn segment(s: &Session, v: &VersionEntry, index: u64) -> Result<SegmentRef> {
    s.archive
        .manifest(&v.manifest_digest, &s.history, v.revision)?
        .manifest
        .segments
        .get(index as usize)
        .cloned()
        .ok_or_else(|| ArchiveError::invalid("the version has no such segment"))
}

/// The labels of every device that ever had a grant.
fn labels(s: &Session) -> HashMap<Id, String> {
    let Some(head) = s.history.head() else {
        return HashMap::new();
    };
    head.state
        .grants
        .values()
        .filter_map(|g| {
            let label = crypto::open(&g.grant.label, &[&s.keys.catalog], 4096).ok()?;
            Some((
                g.grant.device_id,
                String::from_utf8_lossy(&label).into_owned(),
            ))
        })
        .collect()
}
