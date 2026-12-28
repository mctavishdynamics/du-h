//! The browser client behind the drive service. Control requests run
//! through the client core and its synchronous transport, in a dedicated
//! worker. Bodies of segments do not: the core seals and signs, the page
//! sends the bytes and hands the receipt back, so that a long transfer
//! never blocks the catalog. Reads work the same way: the page fetches a
//! whole segment with a signed request, and the core authenticates it
//! before any plaintext leaves this module.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use drive_archive::archive::Archive;
use drive_archive::catalog::{NodeKind, VersionEntry};
use drive_archive::crypto::{self, Identity};
use drive_archive::model::{
    caps, segment_object_bound, Bootstrap, OpKind, Operation, SegmentRef, SegmentSecret,
    SidecarContent,
};
use drive_archive::{names, ArchiveError, Digest, Id};
use drive_client::cache::{Cache, Write};
use drive_client::conflict::is_conflict;
use drive_client::content::{extract_for, versions, Added, ContentIndex, CONTENT_INDEX};
use drive_client::media::{
    beside_previews, outdated, recipe, recipe_for, ProxyIndex, PROXY, PROXY_LOW,
};
use drive_client::pairing::{complete_pairing, fingerprint, PairingKeys, CODE_VERSION, PAIRABLE};
use drive_client::state::{DeviceState, RecoveryStatus};
use drive_client::view::{
    alike, commit_all, destination, has_caps, labels, node, numbered, siblings, version, Views,
};
use drive_client::{seal_segment, Clock, Session, SourceHasher, StagedVersion, Store};
use drive_protocol as wire;
use drive_remote::cleanup::Trigger;
use drive_remote::conversion::Lent;
use drive_remote::fetch::{
    fetches_open, found_shown, source_of, start, Choice, Due, Fetching, Finishing, Looking, Step,
    Subject,
};
use drive_remote::http::Http;
use drive_remote::{media_job, profile, Backoff, RemoteStore, VaultStore};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::{number, opt_text, text, Result, B64};

/// The plaintext segment size of a browser upload. A browser holds a few
/// segments in memory at once, so it uses smaller ones than the desktop.
pub const SEGMENT_BYTES: usize = 8 << 20;

/// The longest note that the page keeps with `sealNotes`.
const NOTE_LIMIT: usize = 64 << 10;

/// Where the service is and the account session that requests carry.
#[derive(Clone)]
pub struct Connection {
    base: String,
    token: String,
    /// A page signed in with a cookie sends its CSRF proof instead.
    csrf: Option<String>,
    http: Arc<dyn Http>,
}

impl Connection {
    pub fn new(base: &str, token: &str, csrf: Option<&str>, http: Arc<dyn Http>) -> Self {
        Self {
            base: base.into(),
            token: token.into(),
            csrf: csrf.map(Into::into),
            http,
        }
    }

    pub fn remote(&self) -> RemoteStore {
        let mut r = match &self.csrf {
            Some(c) => RemoteStore::with_web_session(&self.base, c, self.http.clone()),
            None => RemoteStore::with_http(&self.base, &self.token, self.http.clone()),
        };
        // A page answers quickly and says what failed; the owner retries.
        r.backoff = Backoff {
            base: Duration::from_millis(250),
            cap: Duration::from_secs(1),
            attempts: 3,
        };
        // The worker of the page does nothing else while it waits. After
        // this the change is pending, and the page asks with `saving`.
        r.patience = Duration::from_secs(10);
        r
    }

    pub(crate) fn device_remote(&self, device: Id, seed: &[u8; 32]) -> RemoteStore {
        self.remote().with_device(device, seed)
    }
}

fn state_seed(state: &DeviceState) -> Result<Zeroizing<[u8; 32]>> {
    hex::decode(&*state.device_seed)
        .ok()
        .and_then(|b| b.try_into().ok())
        .map(Zeroizing::new)
        .ok_or_else(|| ArchiveError::malformed("the device seed"))
}

/// Opens the vault of a device state through the service.
pub fn open_session(c: &Connection, state: DeviceState, clock: Clock) -> Result<Session> {
    open_kept(c, state, clock, &[]).map(|x| x.0)
}

/// The same, going on from what the page kept of an earlier session. What is
/// of no use, or incomplete, only makes it slower.
pub fn open_kept(
    c: &Connection,
    state: DeviceState,
    clock: Clock,
    kept: &[u8],
) -> Result<(Session, Option<Cache>)> {
    let store: Arc<dyn Store> = Arc::new(VaultStore {
        remote: c.device_remote(state.device(), &*state_seed(&state)?),
        vault: state.vault(),
    });
    let new = Cache::new(&state);
    let before = Cache::open(kept, store.clone(), state.clone(), clock);
    let source = drive_client::session::read_source(store.as_ref(), &state)?;
    let session = before.as_ref().map(|o| &o.session);
    let state = session.map_or(state, |b| b.state.clone());
    let mut s = Session::open_on(store, source, state, clock, session)?;
    let cache = match before {
        Some(o) if o.length == kept.len() => Some(o.cache),
        _ => new,
    };
    s.segment_bytes = SEGMENT_BYTES;
    // Another device may wait for its keys. A failure here keeps nobody out;
    // the next page tries it again.
    let remote = c.device_remote(s.state.device(), &*state_seed(&s.state)?);
    let _ = drive_remote::send_missing_keys(&s, &remote);
    Ok((s, cache))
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
    /// The head that this page knew when the upload began. A version that
    /// another device made after it is a conflict. Uploads that an earlier
    /// page saved may not have it, and go on top.
    started: Option<u64>,
    segment_bytes: u64,
    /// The sealed attempt of each segment, and whether it has a receipt.
    segments: Vec<Option<(SegmentRef, SegmentSecret, Id, bool)>>,
    /// Hashes the plaintext in order; `next` is the next segment it wants.
    hasher: Option<SourceHasher>,
    next: u64,
    /// Whether the service has the manifest.
    stored: bool,
    /// A commit of it was tried, so the history may hold it already.
    tried: bool,
    /// The signed manifest, once every segment has a receipt.
    /// With the mark of the keys that it is wrapped for.
    manifest: Option<(Vec<u8>, Digest, Digest)>,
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
            "started": self.started, "mtimeNs": self.mtime_ns.to_string(), "segmentBytes": self.segment_bytes,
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
            started: v["started"].as_u64(),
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
            stored: false,
            tried: false,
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
    views: Views,
    /// The original times of imported versions.
    imported: drive_remote::imported::Labels,
    /// What the page keeps of the vault for its next unlock.
    pub cache: Option<Cache>,
    /// Whole files that the page reads back, by a number.
    verifies: HashMap<u64, blake3::Hasher>,
    /// The opened indexes of streaming copies, by version and role.
    proxies: HashMap<(Id, String), ProxyIndex>,
    /// The content index while the page reads it: what it has so far, where
    /// it goes on, and the versions whose fragments it asked for.
    fragments: ContentIndex,
    fragments_after: String,
    fragments_asked: HashSet<Id>,
    /// The video that the server converts now.
    lent: Option<Lent>,
    /// The questions about links, and what was found, by a number.
    looks: BTreeMap<u64, (Looking, Option<drive_protocol::fetch::Found>)>,
    /// The downloads of the server from the web, as they were listed last.
    fetching: Vec<Fetching>,
    /// The one whose files this page puts into the vault.
    finishing: Option<Finishing>,
    counter: u64,
}

impl Service {
    pub fn new(connection: Connection, state: &DeviceState) -> Result<Self> {
        Ok(Self {
            remote: connection.device_remote(state.device(), &*state_seed(state)?),
            connection,
            uploads: BTreeMap::new(),
            views: Views::default(),
            imported: Default::default(),
            cache: Cache::new(state),
            verifies: HashMap::new(),
            proxies: HashMap::new(),
            fragments: ContentIndex::default(),
            fragments_after: String::new(),
            fragments_asked: HashSet::new(),
            lent: None,
            looks: BTreeMap::new(),
            fetching: Vec::new(),
            finishing: None,
            counter: 0,
        })
    }

    pub fn remote(&self) -> &RemoteStore {
        &self.remote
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

    fn upload(&mut self, req: &Value) -> Result<&mut Upload> {
        self.uploads
            .get_mut(text(req, "upload")?)
            .ok_or_else(|| ArchiveError::missing("no such upload in this page"))
    }

    fn fetching(&self, req: &Value) -> Result<&Fetching> {
        let id = Id::parse_hex(text(req, "id")?)?;
        let mut all = self.fetching.iter();
        all.find(|f| f.id == id)
            .ok_or_else(|| ArchiveError::missing("this download is over"))
    }

    /// A signed request that the page sends itself.
    fn lent(&mut self) -> Result<&mut Lent> {
        self.lent
            .as_mut()
            .ok_or_else(|| ArchiveError::missing("the server converts nothing for this page"))
    }

    fn signed(&self, method: &str, path: &str, digest: &Digest) -> Value {
        let (url, head) = self.remote.prepare(method, path, digest);
        let head: serde_json::Map<String, Value> = head
            .into_iter()
            .map(|(k, v)| (k.to_string(), Value::String(v)))
            .collect();
        json!({ "method": method, "url": url, "headers": head })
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
            // A device of an invited person asks for what the role allows.
            let role = opt_text(req, "role").filter(|r| *r != "owner");
            let asks = match role {
                Some(r) => drive_client::sharing::Role::parse(r)?.caps(),
                None if req["owner"].as_bool() == Some(true) => caps::ALL,
                None => PAIRABLE & (caps::READ | caps::CONTRIBUTE | caps::DERIVE),
            };
            let wanted = opt_text(req, "vaultId");
            let created = c
                .device_remote(keys.device_id, &keys.signing.seed())
                .create_pairing(&wire::CreatePairing {
                    vault_id: wanted.map(Into::into),
                    device_id: keys.device_id.hex(),
                    signing_key: hex::encode(keys.signing.public()),
                    unwrap_recipient: keys.unwrap_recipient(),
                    platform: "browser".into(),
                    capabilities: asks,
                    code_version: CODE_VERSION,
                })?;
            if wanted.is_some_and(|w| w != created.vault_id) {
                return Err(ArchiveError::invalid(
                    "the service answered for another vault",
                ));
            }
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

/// Which streaming copy a request is about: the one for a slow connection
/// when it says so.
fn copy_role(req: &Value) -> &'static str {
    match opt_text(req, "copy") {
        Some(PROXY_LOW) => PROXY_LOW,
        _ => PROXY,
    }
}

fn piece(svc: &Service, copy: &(Id, String), at: u64) -> Result<(Digest, u64)> {
    svc.proxies
        .get(copy)
        .and_then(|i| i.pieces.get(at as usize))
        .copied()
        .ok_or_else(|| ArchiveError::invalid("the streaming copy has no such piece"))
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
            s.refresh()?;
            json!({ "head": s.head().0, "changed": s.head().0 != before, "warning": s.warning() })
        }
        // Whether the last change is still on its way into the recovery
        // storage: until then the page takes no other one.
        "saving" => json!({ "pending": !svc.remote.head(vault)?.pending.is_empty() }),
        // The refresh without waiting in this module: the page asks for the
        // head itself, and runs `refresh` only when it is another one.
        "headRequest" => {
            // Until `headSame` or a refresh, nobody knows how it went.
            svc.remote.history_unread();
            svc.signed(
                "GET",
                &RemoteStore::path(&format!("/vaults/{vault}/head")),
                &Digest::of(&[]),
            )
        }
        "headSame" => {
            let h: wire::Head = serde_json::from_slice(input)
                .map_err(|_| ArchiveError::malformed("the head does not parse"))?;
            let (n, d) = s.head();
            let same = h.pending.is_empty()
                && h.visible
                    .is_some_and(|v| v.number == n && v.digest == d.hex());
            if same {
                // The head that this device verified is still the present one.
                svc.remote.history_read();
                s.confirm_head();
            }
            json!({ "head": n, "same": same, "verifiedAt": s.state.last_verified_at })
        }
        // The service answered a request that the page sent itself.
        "answered" => {
            svc.remote.answered();
            json!({})
        }
        "coverageRequest" => svc.signed(
            "GET",
            &RemoteStore::path(&format!("/vaults/{vault}/coverage")),
            &Digest::of(&[]),
        ),
        // The last verified head, for a page that opens this device again:
        // a store that shows an older history is then a rollback. It also
        // holds what changed in the state of the device since the page sealed
        // that, such as the keys of a new access epoch. Only this device can
        // read or make it.
        "sealHead" => {
            *output = head_mark(&s.state)?;
            json!({ "head": s.head().0 })
        }
        // What the page keeps so that its next unlock asks only for what is
        // new, sealed for this device. `write` says what to do with the
        // attachment: "nothing", "whole" when it replaces all chunks that
        // the page has, or "more" when it follows them.
        "keepVault" => {
            let write = svc.cache.as_mut().map(|c| c.write(s));
            let (what, bytes) = match write {
                None | Some(Write::Nothing) => ("nothing", Vec::new()),
                Some(Write::Whole(b)) => ("whole", b),
                Some(Write::More(b)) => ("more", b),
            };
            *output = bytes;
            json!({ "write": what })
        }
        // The page could not store the last answer: the next is whole again.
        "keepFailed" => {
            svc.cache = Cache::new(&s.state);
            json!({})
        }
        // Small texts that the page keeps beside the device, such as which
        // files wait for an upload. Only this device can read them.
        "sealNotes" => {
            let sealed: Vec<String> = req["notes"]
                .as_array()
                .ok_or_else(|| ArchiveError::invalid("the request needs a list of notes"))?
                .iter()
                .map(|n| B64.encode(seal_own(s, n.to_string().as_bytes())))
                .collect();
            json!({ "sealed": sealed })
        }
        // A note that this device cannot read is null: the others still open.
        "openNotes" => {
            let open = |v: &Value| -> Option<Value> {
                let sealed = B64.decode(v.as_str()?).ok()?;
                let plain = open_own(s, &sealed, NOTE_LIMIT).ok()?;
                serde_json::from_slice(&plain).ok()
            };
            let notes: Vec<Option<Value>> = req["sealed"]
                .as_array()
                .ok_or_else(|| ArchiveError::invalid("the request needs a list of notes"))?
                .iter()
                .map(open)
                .collect();
            json!({ "notes": notes })
        }
        // -- uploads --------------------------------------------------------------
        "uploadStart" => {
            let folder = node(s, req)?.id;
            destination(s, folder)?;
            let name = text(req, "name")?;
            names::validate(name.as_bytes())?;
            let size = number(req, "size")?;
            let seg = s.segment_bytes as u64;
            let count = size.div_ceil(seg);
            let bounds: Vec<u64> = (0..count)
                .map(|i| segment_object_bound((size - i * seg).min(seg)))
                .collect();
            let operation = Id::random();
            let started = Some(s.head().0);
            let info = {
                let wanted = drive_client::placement::of(s, folder).0;
                svc.remote
                    .start_upload_at(vault, operation, &bounds, &wanted)?
            };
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
                    started,
                    mtime_ns: (req["mtimeMs"].as_f64().unwrap_or(0.0) * 1e6) as i64,
                    segment_bytes: seg,
                    segments: (0..count).map(|_| None).collect(),
                    hasher: Some(SourceHasher::new(s.window_bytes)),
                    next: 0,
                    stored: false,
                    tried: false,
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
            *output = seal_own(s, &Zeroizing::new(u.save().to_string().into_bytes()));
            json!({ "confirmed": done })
        }
        // An upload of an earlier page, from its saved state. The owner
        // chose the file again; its confirmed segments are read back first.
        "uploadResume" => {
            let saved = Zeroizing::new(
                open_own(s, input, 64 << 20)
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
        // `folder` names another destination, for an upload whose folder is
        // gone: the stored segments stay and are not sent again.
        "uploadFinish" => finish(svc, s, std::slice::from_ref(req))?.remove(0)?,
        // Stores the manifest ahead of `uploadFinishMany`, so that a revision
        // of many files is one short request.
        "uploadManifest" => {
            ready(svc, s, 0, req)?;
            json!({})
        }
        // Several finished uploads in one signed revision. Each has an answer
        // of its own: what fails for one file does not stop the others.
        "uploadFinishMany" => {
            let list = req["uploads"].as_array().cloned().unwrap_or_default();
            let done = finish(svc, s, &list)?;
            json!({ "uploads": done.into_iter().map(|r| match r {
                Ok(v) => json!({ "ok": v }),
                Err(e) => json!({ "error": e.message }),
            }).collect::<Vec<_>>() })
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
            let (m, _) = svc.views.secret(s, &v)?;
            json!({
                "name": n.name_text(), "size": m.size, "contentType": m.content_type,
                "version": v.version_id.hex(), "fileDigest": m.file_digest.hex(),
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
            let (m, key) = svc.views.secret(s, &v)?;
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
            let want = svc.views.secret(s, &v)?.0.file_digest;
            json!({ "matches": want.0 == *h.finalize().as_bytes() })
        }
        // -- previews -------------------------------------------------------------
        "sidecarsRequest" => {
            let (_, v) = version(s, req)?;
            svc.signed(
                "GET",
                &RemoteStore::sidecars_path(vault, v.version_id, Some(role(req)?)),
                &Digest::of(&[]),
            )
        }
        "sidecarOpen" => {
            let (n, v) = version(s, req)?;
            let list: wire::Sidecars = serde_json::from_slice(input)
                .map_err(|_| ArchiveError::malformed("the derivatives do not parse"))?;
            let records: Vec<Vec<u8>> = list.sidecars.into_iter().map(|x| x.record).collect();
            match s.best_sidecar(&records, &v, text(req, "role")?) {
                Some((o, c)) => {
                    *output = c.payload;
                    json!({ "state": "ready", "width": c.width, "height": c.height, "contentType": c.content_type,
                            "again": outdated(&n.name, &o.sidecar) })
                }
                None => json!({ "state": "pending" }),
            }
        }
        // The uploads of other devices into a folder. The attachment is the
        // answer to `pendingRequest`.
        "pendingRequest" => svc.signed("GET", &RemoteStore::pending_path(vault), &Digest::of(&[])),
        "pendingOpen" => {
            let list: wire::Sidecars = serde_json::from_slice(input)
                .map_err(|_| ArchiveError::malformed("the previews do not parse"))?;
            let records: Vec<Vec<u8>> = list.sidecars.into_iter().map(|x| x.record).collect();
            let folder = match text(req, "folder")? {
                "" => s.state.root(),
                id => Id::parse_hex(id)?,
            };
            let labels = labels(s);
            let shown = s.pending_in(&records, folder).into_iter().map(|p| {
                let mut v = p.json();
                v["from"] = json!(labels.get(&p.device));
                v["data"] = json!(wire::b64::encode(&p.jpeg));
                v
            });
            json!({ "uploading": shown.collect::<Vec<_>>() })
        }
        // The plan of the streaming copy, in the form of `readPlan`; the
        // attachment is the answer to `sidecarsRequest`.
        // The server converts one video while the person watches: whether it
        // can, what lends it the version, and the pieces that come back.
        "converterRequest" => svc.signed("GET", &Lent::start_path(vault), &Digest::of(&[])),
        "lend" => {
            let (_, v) = version(s, req)?;
            let (lent, start) = Lent::new(s, &v, text(req, "converter")?, number(req, "lines")?)?;
            svc.lent = Some(lent);
            *output = serde_json::to_vec(&start).expect("a request serializes");
            svc.signed("POST", &Lent::start_path(vault), &Digest::of(output))
        }
        "lendOpen" => {
            let f = svc.lent()?.began(input)?;
            json!({ "seconds": f.milliseconds as f64 / 1000., "width": f.width, "height": f.height,
                    "type": f.content_type })
        }
        "convertedRequest" => {
            let n = |k| number(req, k);
            let path = svc.lent()?.piece_path(n("run")?, n("piece")?, n("at")?);
            svc.signed("GET", &path, &Digest::of(&[]))
        }
        "convertedOpen" => {
            *output = svc.lent()?.open(input)?;
            json!({})
        }
        "takeBackRequest" => {
            let path = svc.lent()?.path();
            svc.signed("DELETE", &path, &Digest::of(&[]))
        }
        "lentForget" => {
            svc.lent = None;
            json!({})
        }
        // Files that the server downloads from the web. The page sends what
        // waits for a website; the attachment is each time the answer to the
        // request before.
        "fetcherRequest" => svc.signed("GET", &RemoteStore::fetcher_path(vault), &Digest::of(&[])),
        "fetchLook" => {
            let fetcher = text(req, "fetcher")?;
            // One that starts again looks at what it was for.
            let subject = match (opt_text(req, "id"), opt_text(req, "item")) {
                (Some(_), _) => svc.fetching(req)?.choice(s)?.0,
                (_, Some(item)) => Subject::Stored(source_of(s, Id::parse_hex(item)?)?),
                _ => Subject::Link(text(req, "url")?.into()),
            };
            let (looking, ask) = match &subject {
                Subject::Link(url) => Looking::new(url, fetcher)?,
                Subject::Stored(of) => Looking::stored(s, of, fetcher)?,
            };
            *output = serde_json::to_vec(&ask).expect("a request serializes");
            svc.counter += 1;
            while svc.looks.len() >= 8 {
                svc.looks.pop_first();
            }
            svc.looks.insert(svc.counter, (looking, None));
            let mut signed =
                svc.signed("POST", &RemoteStore::looks_path(vault), &Digest::of(output));
            signed["look"] = json!(svc.counter);
            signed
        }
        "fetchFound" => {
            let look = svc.looks.get_mut(&number(req, "look")?);
            let look = look.ok_or_else(|| ArchiveError::missing("this look is over"))?;
            let found = look.0.open(input)?;
            let shown = found_shown(&found);
            look.1 = Some(found);
            shown
        }
        "fetchStart" => {
            let look = svc.looks.get(&number(req, "look")?);
            let found = look
                .and_then(|l| l.1.as_ref())
                .ok_or_else(|| ArchiveError::missing("this look is over"))?;
            // One that starts again keeps what the person chose.
            let (choice, former) = match opt_text(req, "id") {
                Some(_) => {
                    let f = svc.fetching(req)?;
                    (f.choice(s)?.1, Some(f.id))
                }
                None => {
                    let choice = Choice {
                        folder: Id::parse_hex(text(req, "folder")?)?,
                        name: opt_text(req, "name").map(Into::into),
                        unzip: req["unzip"] == true,
                    };
                    (choice, None)
                }
            };
            let ask = start(s, found, &choice, text(req, "fetcher")?, former)?;
            *output = serde_json::to_vec(&ask).expect("a request serializes");
            svc.signed(
                "POST",
                &RemoteStore::fetches_path(vault),
                &Digest::of(output),
            )
        }
        "fetchesRequest" => svc.signed("GET", &RemoteStore::fetches_path(vault), &Digest::of(&[])),
        "fetchesOpen" => {
            svc.fetching = fetches_open(s, input)?;
            let row = |f: &Fetching| {
                let mut row = f.shown();
                row["due"] = match f.due(s) {
                    Due::Nothing => Value::Null,
                    Due::Finish => json!("finish"),
                    Due::Again => json!("again"),
                };
                row
            };
            json!({ "fetches": svc.fetching.iter().map(row).collect::<Vec<_>>() })
        }
        "fetchEndRequest" => {
            let path = RemoteStore::fetch_path(vault, Id::parse_hex(text(req, "id")?)?);
            svc.signed("DELETE", &path, &Digest::of(&[]))
        }
        "fetchTake" => {
            svc.finishing = svc.remote.finish_fetch(s, svc.fetching(req)?)?;
            json!({ "taken": svc.finishing.is_some() })
        }
        // A few files each time, so that the rest of the page goes on between.
        "fetchStep" => {
            let going = svc.finishing.as_mut();
            let going = going.ok_or_else(|| ArchiveError::missing("nothing is being saved"))?;
            let (step, told) = match svc.remote.finish_step(s, going, 4)? {
                Step::More => ("more", Value::Null),
                Step::Again => ("again", Value::Null),
                Step::Done(told) => ("done", told),
            };
            if step != "more" {
                svc.finishing = None;
            }
            json!({ "step": step, "told": told })
        }
        "proxyPlan" => {
            let (n, v) = version(s, req)?;
            let list: wire::Sidecars = serde_json::from_slice(input)
                .map_err(|_| ArchiveError::malformed("the derivatives do not parse"))?;
            let records: Vec<Vec<u8>> = list.sidecars.into_iter().map(|x| x.record).collect();
            match s.proxy(&records, &v, copy_role(req)) {
                Some((index, c)) if !index.pieces.is_empty() => {
                    let plan = json!({
                        "state": "ready", "name": n.name_text(), "size": index.size(),
                        "contentType": c.content_type, "version": v.version_id.hex(),
                        "width": c.width, "height": c.height,
                        "segments": index.pieces.iter().map(|p| p.1).collect::<Vec<_>>(),
                    });
                    svc.proxies
                        .insert((v.version_id, copy_role(req).into()), index);
                    plan
                }
                Some(_) => json!({ "state": "original" }),
                None => json!({ "state": "pending" }),
            }
        }
        // The scrub sheet of a video; the attachment is the answer to
        // `sidecarsRequest`, and the picture comes back beside its measures.
        "scrubOpen" => {
            let (_, v) = version(s, req)?;
            let list: wire::Sidecars = serde_json::from_slice(input)
                .map_err(|_| ArchiveError::malformed("the derivatives do not parse"))?;
            let records: Vec<Vec<u8>> = list.sidecars.into_iter().map(|x| x.record).collect();
            match s.scrub_sheet(&records, &v) {
                Some((sheet, c)) if sheet.pictures > 0 => {
                    *output = sheet.image;
                    json!({ "state": "ready", "width": c.width, "height": c.height,
                            "stepMs": sheet.step_ms, "columns": sheet.columns,
                            "pictures": sheet.pictures, "durationMs": sheet.duration_ms })
                }
                Some(_) => json!({ "state": "none" }),
                None => json!({ "state": "pending" }),
            }
        }
        "pieceRequest" => {
            let (_, v) = version(s, req)?;
            let copy = (v.version_id, copy_role(req).to_string());
            let (digest, _) = piece(svc, &copy, number(req, "index")?)?;
            svc.signed(
                "GET",
                &RemoteStore::sidecar_path(vault, &digest),
                &Digest::of(&[]),
            )
        }
        "pieceOpen" => {
            let (_, v) = version(s, req)?;
            let at = number(req, "index")?;
            let copy = (v.version_id, copy_role(req).to_string());
            piece(svc, &copy, at)?;
            *output = s.open_piece(input, &v, &svc.proxies[&copy], at as usize)?;
            json!({})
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
        "requestIndex" => {
            let (n, v) = version(s, req)?;
            if extract_for(&n.name).is_some() {
                svc.remote.request_derivatives(s, &v, CONTENT_INDEX)?;
            }
            json!({})
        }
        "requestPreviews" => {
            let (n, v) = version(s, req)?;
            if let Some(r) = recipe_for(&n.name, "") {
                svc.remote.request_derivatives(s, &v, r)?;
            }
            if extract_for(&n.name).is_some() {
                svc.remote.request_derivatives(s, &v, CONTENT_INDEX)?;
            }
            // No browser makes the scrub sheet or the streaming copies of a video.
            for r in beside_previews(&n.name, "") {
                svc.remote.request_derivatives(s, &v, *r)?;
            }
            json!({})
        }
        // -- the content index ----------------------------------------------------
        // The search uses the former index until `fragmentsShow`.
        "fragmentsReset" => {
            svc.fragments = ContentIndex::default();
            svc.fragments_after = String::new();
            svc.fragments_asked.clear();
            json!({})
        }
        "fragmentsRequest" => {
            let after = svc.fragments_after.clone();
            let mut signed = svc.signed(
                "GET",
                &RemoteStore::fragments_path(vault, &after),
                &Digest::of(&[]),
            );
            signed["after"] = json!(after);
            signed
        }
        // One page, as the attachment. `gone` counts records of versions that
        // were purged since.
        "fragmentsOpen" => {
            let page: wire::Fragments = serde_json::from_slice(input)
                .map_err(|_| ArchiveError::malformed("the fragments do not parse"))?;
            let all = versions(s);
            let (mut added, mut gone) = (0, 0);
            for r in &page.sidecars {
                match svc.fragments.add(s, &all, &r.record) {
                    Added::New => added += 1,
                    Added::Gone => gone += 1,
                    Added::Older | Added::Refused => {}
                }
            }
            let same = page.next == svc.fragments_after;
            svc.fragments_after = page.next;
            json!({ "added": added, "gone": gone, "more": page.more && !same })
        }
        "fragmentsShow" => {
            svc.fragments.retain(&versions(s));
            svc.views.set_content(svc.fragments.clone());
            json!({ "coverage": drive_client::view::coverage(&svc.views.search_index(s).coverage()) })
        }
        // Asks the other devices for some of the missing fragments; the page
        // calls it until none is left.
        "fragmentsAsk" => {
            if !has_caps(s, caps::CONTRIBUTE) {
                return Ok(Some(json!({ "left": 0, "waiting": 0 })));
            }
            let missing: Vec<VersionEntry> = s
                .catalog
                .nodes
                .values()
                .filter(|n| !n.purged && !n.is_system() && !s.catalog.in_trash(n.id))
                .filter(|n| extract_for(&n.name).is_some())
                .filter_map(|n| n.current_version())
                .filter(|v| svc.fragments.of(s, v).is_none())
                .cloned()
                .collect();
            let (asked, open): (Vec<_>, Vec<_>) = missing
                .into_iter()
                .partition(|v| svc.fragments_asked.contains(&v.version_id));
            for v in open.iter().take(10) {
                svc.remote.request_derivatives(s, v, CONTENT_INDEX)?;
                svc.fragments_asked.insert(v.version_id);
            }
            json!({ "left": open.len().saturating_sub(10), "waiting": asked.len() + open.len().min(10) })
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
            let list = drive_remote::one_per_device(svc.remote.devices(vault)?);
            let labels = labels(s);
            let workers = drive_remote::workers::shown(s, &svc.remote.workers(vault)?);
            json!({ "devices": list.iter().map(|d| json!({
                "device": d.device_id,
                "label": Id::parse_hex(&d.device_id).ok().and_then(|i| labels.get(&i).cloned()),
                "state": d.state, "capabilities": caps::names(d.capabilities),
                "lastSeen": d.last_seen, "thisDevice": d.device_id == s.state.device_id,
                "lacksKeys": d.lacks_keys, "worker": workers[&d.device_id],
            })).collect::<Vec<_>>() })
        }
        "pairings" => pairings(s, &svc.remote.list_pairings(vault)?),
        // The same without waiting in this module: the page asks itself.
        "pairingsRequest" => svc.signed(
            "GET",
            &RemoteStore::path(&format!("/vaults/{vault}/pairings")),
            &Digest::of(&[]),
        ),
        "pairingsOpen" => {
            let p: wire::Pairings = serde_json::from_slice(input)
                .map_err(|_| ArchiveError::malformed("the requests do not parse"))?;
            svc.remote.answered();
            pairings(s, &p.pairings)
        }
        // The owner types the code that the new device shows; the core
        // compares it with the code of the request it received.
        "approvePairing" => {
            let request = Id::parse_hex(text(req, "request")?)?;
            if svc.remote.get_pairing(request)?.member.is_some() {
                // The role comes from the invitation, never from the page.
                let (code, label) = (text(req, "code")?, text(req, "label")?);
                drive_remote::sharing::approve_member(s, &svc.remote, request, code, label)?;
                return Ok(Some(json!({ "state": "approved", "person": true })));
            }
            drive_remote::approve_pairing(
                s,
                &svc.remote,
                request,
                text(req, "code")?,
                text(req, "label")?,
                // Full access only when the page names it.
                (req["owner"].as_bool() == Some(true)).then_some(caps::ALL),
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
        // This device asks to become an owner device. An owner device types
        // the code, as for a new device.
        "askOwner" => {
            let (request, code, expires) = drive_remote::ask_owner(s, &svc.remote, "browser")?;
            json!({ "request": request.hex(), "fingerprint": code, "expiresAt": expires })
        }
        "ownerStatus" => {
            let request = Id::parse_hex(text(req, "request")?)?;
            json!({ "state": drive_remote::owner_status(s, &svc.remote, request)? })
        }
        "orderWorker" => {
            let device = Id::parse_hex(text(req, "device")?)?;
            let (n, o) = drive_remote::workers::send_order(s, &svc.remote, device, &req["change"])?;
            json!({ "order": drive_remote::workers::order_shown(n, &o) })
        }
        "sendKeys" => json!({ "sent": s.send_keys()? }),
        // New keys for the change that comes next: revokeDevice or
        // finishRecoveryKey. The page keeps the answer of sealHead before it
        // starts that change, so that a lost answer loses no keys.
        "prepareKeys" => {
            s.reload()?;
            s.prepare_keys()?;
            json!({ "prepared": true })
        }
        "revokeDevice" => {
            let n = s.revoke_device(Id::parse_hex(text(req, "device")?)?)?;
            json!({ "revoked": n })
        }
        // -- the deployment; see `drive_remote::profile` ----------------------------
        // A browser has no way to the storage but the service.
        "profile" => {
            let choice = profile::choice(s)?;
            profile::standing(&choice, &kinds(&svc.remote)?, false)
        }
        "setProfile" => {
            let agreed = req["agree"] == true;
            let kinds = kinds(&svc.remote)?;
            profile::set(s, text(req, "profile")?, agreed, &kinds, false)?;
            profile::standing(&profile::choice(s)?, &kinds, false)
        }
        // -- maintenance ------------------------------------------------------------
        "coverage" => serde_json::to_value(svc.remote.coverage(vault)?)
            .map_err(|e| ArchiveError::malformed(e.to_string()))?,
        "plans" => serde_json::to_value(svc.remote.plans(vault)?)
            .map_err(|e| ArchiveError::malformed(e.to_string()))?,
        "cancelPlan" => serde_json::to_value(svc.remote.cancel_plan(vault, text(req, "plan")?)?)
            .map_err(|e| ArchiveError::malformed(e.to_string()))?,
        // What a cleanup would delete now, and the cleanup itself.
        "cleanupOutlook" => {
            let o = svc.remote.cleanup_outlook(s, trigger(req))?;
            json!({ "expired": o.expired.len(), "versions": o.versions.len(),
                    "limitWaits": o.waits.is_some(), "objects": o.objects.len(), "bytes": o.bytes() })
        }
        "planCleanup" => {
            let (o, plans) = svc.remote.clean_up(s, trigger(req))?;
            json!({ "expired": o.expired.len(), "versions": o.versions.len(),
                    "limitWaits": o.waits.is_some(), "objects": o.objects.len(), "bytes": o.bytes(),
                    "plans": plans })
        }
        "snapshot" => {
            let snap = svc.remote.put_record(vault, &s.snapshot()?)?;
            svc.remote.put_record(vault, &s.checkpoint())?;
            json!({ "revision": snap.number })
        }
        // The previews of what was purged go at once. When that fails, the
        // next deletion plan does it.
        "purgeItem" => {
            let answer = svc.views.answer(s, op, req)?;
            let gone: Vec<Id> = answer
                .iter()
                .flat_map(|a| a["purged"].as_array())
                .flatten()
                .filter_map(|v| Id::parse_hex(v.as_str()?).ok())
                .collect();
            if !gone.is_empty() {
                let _ = svc.remote.drop_purged_now(s, &gone);
            }
            return Ok(answer);
        }
        // How many versions the vault keeps: see `drive_remote::limit`.
        _ => match drive_remote::limit::answer(s, op, req)? {
            Some(v) => v,
            None => {
                let mut answer = svc.views.answer(s, op, req)?;
                if let Some(v) = answer.as_mut().filter(|_| op == "versions") {
                    svc.imported.mark(s, v);
                }
                return Ok(answer);
            }
        },
    };
    Ok(Some(answer))
}

/// The answer for an upload whose version is in the history.
fn uploaded(s: &Session, version: Id, name: &str) -> Option<Value> {
    s.catalog.nodes.values().find_map(|n| {
        let v = n.versions.iter().find(|v| v.version_id == version)?;
        Some(
            json!({ "revision": v.revision, "version": version.hex(), "id": n.id.hex(),
                     "conflict": beside(&n.name, name),
                     "media": recipe_for(&n.name, "").map(|r| r.id),
                     "content": extract_for(&n.name).is_some() }),
        )
    })
}

/// The name that an upload went under, when that is beside the file of
/// another device.
fn beside(now: &[u8], asked: &str) -> Option<String> {
    let now = String::from_utf8_lossy(now);
    (now != asked && is_conflict(&now)).then(|| now.into_owned())
}

/// The kinds of the storage of the service.
pub fn kinds(remote: &RemoteStore) -> Result<Vec<String>> {
    remote.storage_kinds()
}

fn trigger(req: &Value) -> Trigger {
    if req["daily"].as_bool() == Some(true) {
        Trigger::Daily
    } else {
        Trigger::Owner { expire_trash: true }
    }
}

fn pairings(s: &Session, list: &[wire::PairingInfo]) -> Value {
    let list = list
        .iter()
        .map(|p| drive_remote::pairing_shown(p, (s.clock)()));
    json!({ "pairings": list.collect::<Vec<_>>() })
}

/// An upload whose manifest is stored and that waits for its revision.
struct Ready {
    /// Its place in the request.
    at: usize,
    upload: String,
    staged: StagedVersion,
    folder: Id,
    name: String,
    mtime_ns: i64,
    policy: String,
    /// Names of the same source folder that may stand beside this one.
    alike: Vec<Vec<u8>>,
    /// The version that the person agreed to follow with a new one.
    expects: Option<String>,
    started: Option<u64>,
    node: Id,
}

/// Builds and stores the manifest of an upload whose segments all have a
/// receipt.
fn ready(svc: &mut Service, s: &Session, at: usize, req: &Value) -> Result<Ready> {
    let upload = text(req, "upload")?.to_string();
    let policy = opt_text(req, "collision").unwrap_or("ask").to_string();
    let u = svc.upload(req)?;
    if let Some(other) = opt_text(req, "folder") {
        u.folder = Id::parse_hex(other)?;
    }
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
    // The manifest is built once, so that a commit that failed can run again
    // with the same version.
    if u.manifest.is_none() {
        let hasher = u
            .hasher
            .take()
            .ok_or_else(|| ArchiveError::invalid("the upload is finished"))?;
        let (bytes, digest) = s.build_manifest(
            &u.key,
            u.version,
            refs,
            secrets,
            hasher.finish(),
            u.mtime_ns,
            &u.name,
        )?;
        u.manifest = Some((bytes, digest, s.key_mark()));
    }
    let (mut manifest, mut digest, keys) = u.manifest.clone().expect("built");
    // The keys changed after the manifest was made. The segments are stored;
    // only the manifest is made again.
    let mark = s.key_mark();
    if keys != mark {
        (manifest, digest) = s.rewrap(&manifest, &u.key)?;
        u.manifest = Some((manifest.clone(), digest, mark));
        u.stored = false;
    }
    let ready = Ready {
        at,
        upload,
        staged: StagedVersion {
            version_id: u.version,
            manifest_digest: digest,
            keys: mark,
        },
        folder: u.folder,
        name: u.name.clone(),
        mtime_ns: u.mtime_ns,
        policy,
        alike: alike(req, &u.name),
        expects: opt_text(req, "expects").map(str::to_string),
        started: u.started,
        node: Id::random(),
    };
    let session = u.session;
    if !u.stored {
        svc.remote.put_manifest(session, &manifest)?;
        svc.upload(req)?.stored = true;
    }
    Ok(ready)
}

type Siblings = Vec<(String, Vec<u8>, Id, NodeKind)>;

/// The operation that puts an upload into its folder, where `have` is what
/// the folder holds and what the same revision adds.
fn place(s: &Session, u: &Ready, have: &mut Siblings) -> Result<Operation> {
    let key = names::collision_key(&u.name);
    let same = have.iter().find(|x| x.1 == u.name.as_bytes());
    let alike = same.or_else(|| have.iter().find(|x| x.0 == key && !u.alike.contains(&x.1)));
    let mut name = u.name.clone();
    let keys = || have.iter().map(|x| x.0.clone()).collect();
    match (alike, u.policy.as_str()) {
        (None, _) => {}
        (Some((_, exact, id, NodeKind::File)), "newVersion") => {
            let beside = u.started.and_then(|n| s.conflict_name(*id, n, &keys()));
            let Some(beside) = beside else {
                // Changed between the choice and the start of the upload.
                let now = s.catalog.node(*id).and_then(|n| n.current_version());
                if (u.expects.as_ref())
                    .is_some_and(|e| now.is_none_or(|v| v.version_id.hex() != *e))
                {
                    return Err(ArchiveError::invalid(format!(
                        "name collision: {} has another version now",
                        String::from_utf8_lossy(exact)
                    )));
                }
                let mut op = Operation::new(OpKind::AddVersion, *id);
                op.version_id = Some(u.staged.version_id);
                op.manifest_digest = Some(u.staged.manifest_digest);
                return Ok(op);
            };
            name = beside;
        }
        // Names that differ in bytes stay exact.
        (Some(_), "keepBoth") if same.is_none() => {}
        (Some(_), "keepBoth") => {
            name = numbered(&name, &keys());
        }
        (Some((_, n, _, _)), _) => {
            return Err(ArchiveError::invalid(format!(
                "name collision: {} exists",
                String::from_utf8_lossy(n)
            )))
        }
    }
    let mut create = Operation::new(OpKind::CreateFile, u.node);
    create.parent_id = Some(u.folder);
    create.version_id = Some(u.staged.version_id);
    create.manifest_digest = Some(u.staged.manifest_digest);
    create.mtime_ns = Some(u.mtime_ns);
    create.name = Some(name.as_bytes().to_vec());
    have.push((
        names::collision_key(&name),
        name.into_bytes(),
        u.node,
        NodeKind::File,
    ));
    Ok(create)
}

/// Commits finished uploads together. An upload that cannot go in, such as
/// one whose name is taken by now, is left out and says why; it stays, so
/// that it can finish with another choice.
fn finish(svc: &mut Service, s: &mut Session, list: &[Value]) -> Result<Vec<Result<Value>>> {
    let mut answers: Vec<Option<Result<Value>>> = list.iter().map(|_| None).collect();
    let mut group = Vec::new();
    // The keys can have changed since this page last read the head: a version
    // of today belongs to the epoch of today.
    let build = |r| svc.upload(r).is_ok_and(|u| u.manifest.is_none() || u.tried);
    if list.iter().any(build) {
        s.reload()?;
    }
    for (at, req) in list.iter().enumerate() {
        // An earlier attempt whose answer was lost, or said that it is still
        // being saved, is not made twice.
        let tried = svc.upload(req).ok().filter(|u| u.tried);
        if let Some(done) = tried.and_then(|u| uploaded(s, u.version, &u.name)) {
            let revision = done["revision"].as_u64().unwrap_or(0);
            answers[at] = Some(match svc.remote.is_saved(s.state.vault(), revision) {
                Ok(true) => {
                    svc.uploads.remove(text(req, "upload")?);
                    Ok(done)
                }
                Ok(false) => Err(ArchiveError::access(
                    "Saving recovery record: the service has this file and stores it as soon as it can",
                )),
                Err(e) => Err(e),
            });
            continue;
        }
        match ready(svc, s, at, req) {
            Ok(r) => group.push(r),
            Err(e) => answers[at] = Some(Err(e)),
        }
    }
    let plan = |s: &Session, group: &[Ready]| -> Vec<Result<Operation>> {
        let mut inside: HashMap<Id, Siblings> = HashMap::new();
        group
            .iter()
            .map(|u| {
                destination(s, u.folder)?;
                let have = inside
                    .entry(u.folder)
                    .or_insert_with(|| siblings(s, u.folder));
                place(s, u, have)
            })
            .collect()
    };
    let mut attempt = 0;
    let revision = loop {
        let planned = plan(s, &group);
        let mut left = Vec::new();
        for (u, op) in std::mem::take(&mut group).into_iter().zip(planned) {
            match op {
                Ok(_) => left.push(u),
                Err(e) => {
                    // The person decides on what the folder holds now.
                    svc.upload(&list[u.at])?.started = Some(s.head().0);
                    answers[u.at] = Some(Err(e));
                }
            }
        }
        group = left;
        if group.is_empty() {
            break 0;
        }
        let staged: Vec<StagedVersion> = group.iter().map(|u| u.staged.clone()).collect();
        for u in &group {
            svc.upload(&list[u.at])?.tried = true;
        }
        // Another device may take a name before the revision is accepted.
        let mut taken = false;
        match commit_all(s, &staged, |s| {
            let ops: Result<Vec<_>> = plan(s, &group).into_iter().collect();
            taken = ops.is_err();
            ops
        }) {
            Ok(n) => break n,
            Err(_) if taken => continue,
            // The keys changed: `ready` makes the manifests again.
            Err(e) if e.message.contains("staleKeys") && attempt < 3 => {
                attempt += 1;
                for u in std::mem::take(&mut group) {
                    match ready(svc, s, u.at, &list[u.at]) {
                        Ok(r) => group.push(r),
                        Err(e) => answers[u.at] = Some(Err(e)),
                    }
                }
            }
            // One file that the service refuses must not hold the others.
            Err(e)
                if group.len() > 1
                    && !e.message.contains("unreachable")
                    && !drive_client::store::is_pending(&e) =>
            {
                for u in &group {
                    let one = finish(svc, s, std::slice::from_ref(&list[u.at]))?;
                    answers[u.at] = one.into_iter().next();
                }
                group.clear();
                break 0;
            }
            Err(e) => {
                for u in &group {
                    answers[u.at] = Some(Err(e.clone()));
                }
                group.clear();
                break 0;
            }
        }
    };
    let by_version: HashMap<Id, (Id, Vec<u8>)> = if group.is_empty() {
        HashMap::new()
    } else {
        let want: HashSet<Id> = group.iter().map(|u| u.staged.version_id).collect();
        s.catalog
            .nodes
            .values()
            .flat_map(|n| n.versions.iter().map(move |v| (v.version_id, n)))
            .filter(|(v, _)| want.contains(v))
            .map(|(v, n)| (v, (n.id, n.name.clone())))
            .collect()
    };
    for u in &group {
        svc.uploads.remove(&u.upload);
        let node = by_version.get(&u.staged.version_id);
        answers[u.at] = Some(Ok(json!({
            "revision": revision, "version": u.staged.version_id.hex(),
            "id": node.map(|n| n.0.hex()),
            "conflict": node.and_then(|n| beside(&n.1, &u.name)),
            "media": node.and_then(|n| recipe_for(&n.1, "")).map(|r| r.id),
            "content": node.is_some_and(|n| extract_for(&n.1).is_some()),
        })));
    }
    Ok(answers.into_iter().map(|a| a.expect("answered")).collect())
}

/// The output role that a page asks for: a name of a recipe, so that it
/// goes into an address as it is.
fn role(req: &Value) -> Result<&str> {
    let role = text(req, "role")?;
    if role.is_empty() || !role.bytes().all(|b| b.is_ascii_lowercase() || b == b'-') {
        return Err(ArchiveError::invalid("the preview role"));
    }
    Ok(role)
}

/// Seals what this device keeps for itself. The keys of the vault change and
/// other devices have them; those of the device do neither.
fn seal_own(s: &Session, plain: &[u8]) -> Vec<u8> {
    crypto::seal(plain, &[&s.keys.device_unwrap.recipient()])
}

/// Opens what `seal_own` sealed. Earlier versions sealed it for the catalog
/// key of the vault, of whatever epoch was the present one.
fn open_own(s: &Session, sealed: &[u8], limit: usize) -> Result<Zeroizing<Vec<u8>>> {
    crypto::open(sealed, &[&s.keys.device_unwrap], limit)
        .or_else(|_| s.open_with_catalog(sealed, limit))
}

/// Authenticates a head mark: only the device knows its seed.
fn mark_code(state: &DeviceState, text: &str) -> Result<String> {
    let key = Zeroizing::new(blake3::derive_key(
        "drive device head mark v2",
        &*state_seed(state)?,
    ));
    Ok(blake3::keyed_hash(&key, text.as_bytes())
        .to_hex()
        .to_string())
}

/// The state of this device for itself, sealed without the passphrase.
pub fn head_mark(state: &DeviceState) -> Result<Vec<u8>> {
    let text = Zeroizing::new(serde_json::to_string(state).expect("state serializes"));
    let code = mark_code(state, &text)?;
    let mark = Zeroizing::new(json!({ "v": 2, "state": *text, "code": code }).to_string());
    let to = state.keys()?.device_unwrap.recipient();
    Ok(crypto::seal(mark.as_bytes(), &[&to]))
}

/// Raises a state to a mark that `sealHead` made. The mark of an older page
/// holds only the head and the recovery status, for the catalog key.
pub fn apply_head_mark(state: &mut DeviceState, sealed: &[u8]) -> Result<()> {
    let keys = state.keys()?;
    let mut open: Vec<&Identity> = vec![&keys.device_unwrap, &keys.catalog];
    open.extend(keys.earlier.iter().map(|e| &e.2));
    let plain = crypto::open(sealed, &open, 1 << 20)?;
    let bad = || ArchiveError::malformed("the head mark does not parse");
    let v: Value = serde_json::from_slice(&plain).map_err(|_| bad())?;
    if v["v"] == 2 {
        let text = v["state"].as_str().ok_or_else(bad)?;
        let code =
            blake3::Hash::from_hex(v["code"].as_str().ok_or_else(bad)?).map_err(|_| bad())?;
        // The comparison of hashes takes constant time.
        if blake3::Hash::from_hex(mark_code(state, text)?).ok() != Some(code) {
            return Err(ArchiveError::auth("the head mark is not from this device"));
        }
        let marked: DeviceState = serde_json::from_str(text).map_err(|_| bad())?;
        if marked.vault_id != state.vault_id || marked.device_id != state.device_id {
            return Err(ArchiveError::auth("the head mark is of another vault"));
        }
        // A history that an owner resolved can go on from an earlier number.
        if marked.last_head_number >= state.last_head_number
            || marked.continuations.len() > state.continuations.len()
        {
            *state = marked;
        }
        return Ok(());
    }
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
        .version_manifest(v, &s.history)?
        .manifest
        .segments
        .get(index as usize)
        .cloned()
        .ok_or_else(|| ArchiveError::invalid("the version has no such segment"))
}
