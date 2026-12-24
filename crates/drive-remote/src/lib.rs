//! The native client of the drive service. [`RemoteStore`] is a store of
//! the client core: it creates vaults, uploads versions on the relay route
//! and publishes revisions through reservations and commits, and it reads
//! the history back through the catalog protocol.
//!
//! Every request carries the account session and a device signature. An
//! uncertain outcome is resolved by a status query of the operation or of
//! the receipts, never by sending other content.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use drive_archive::catalog::VersionEntry;
use drive_archive::crypto::SigningKey;
use drive_archive::model::{Manifest, Revision};
use drive_archive::source::Source;
use drive_archive::{layout, ArchiveError, Digest, ErrorKind, Id};
use drive_client::media::Recipe;
use drive_client::{DeviceEnvelope, Reservation, Session, Store, VersionUpload};
use drive_protocol::job::{JobDetails, JobSpec};
use drive_protocol::{self as wire, headers};
use serde::de::DeserializeOwned;
use serde::Serialize;

pub mod http;
use http::Http;

pub type Result<T> = std::result::Result<T, ArchiveError>;

/// The largest JSON answer: a page of base64 records.
const JSON_LIMIT: usize = 256 << 20;

/// The code of a refusal of this client: nothing was sent, because the
/// address of the service is not encrypted.
const INSECURE: &str = "insecureAddress";

/// A problem that the service answered.
#[derive(Debug, Clone)]
pub struct ServiceProblem {
    pub status: u16,
    pub code: String,
    pub title: String,
    pub retry_after: Option<u64>,
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// What a request ended with.
#[derive(Debug)]
pub enum Failure {
    /// The service answered with a problem.
    Problem(ServiceProblem),
    /// No answer arrived; the outcome is unknown.
    Transport(String),
}

impl Failure {
    fn into_error(self) -> ArchiveError {
        match self {
            Failure::Problem(p) => match p.code.as_str() {
                "staleHead" | "operationConflict" | "conflictingBytes" | "bindingMismatch"
                | "signatureInvalid" | "reservationExpired" | "missingReceipts" | "vaultExists"
                | "sessionFenced" | "attemptRetired" | "lengthMismatch" | "digestMismatch"
                | "notCiphertext" | "quotaExceeded" | "epochOutOfRange" | "tooManyEnvelopes" => {
                    ArchiveError::invalid(format!("the service refused: {}: {}", p.code, p.title))
                }
                "grantDenied" | "unauthorized" | "accountDenied" => {
                    ArchiveError::auth(format!("the service refused: {}: {}", p.code, p.title))
                }
                INSECURE => ArchiveError::invalid(p.title),
                "notFound" | "objectMissing" => {
                    ArchiveError::missing(format!("the service: {}", p.title))
                }
                _ => ArchiveError::access(format!("the service: {}: {}", p.code, p.title)),
            },
            Failure::Transport(m) => {
                ArchiveError::access(format!("the service is unreachable: {m}"))
            }
        }
    }

    fn code(&self) -> Option<&str> {
        match self {
            Failure::Problem(p) => Some(&p.code),
            Failure::Transport(_) => None,
        }
    }

    /// A failure that the same request can repeat.
    fn retryable(&self) -> bool {
        match self {
            Failure::Transport(_) => true,
            Failure::Problem(p) => {
                p.status == 429 || p.status >= 500 || p.code == "reservationBusy"
            }
        }
    }
}

/// The device that signs requests.
struct DeviceKey {
    id: Id,
    key: SigningKey,
}

/// How a remote store waits between attempts.
#[derive(Clone, Copy, Debug)]
pub struct Backoff {
    pub base: Duration,
    pub cap: Duration,
    pub attempts: u32,
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            base: Duration::from_secs(1),
            cap: Duration::from_secs(300),
            attempts: 8,
        }
    }
}

impl Backoff {
    pub fn delay(&self, attempt: u32, retry_after: Option<u64>) -> Duration {
        let exp = self.base.saturating_mul(1 << attempt.min(16));
        // Full jitter: clients that failed together do not return together.
        let share = u16::from_le_bytes([Id::random().0[0], Id::random().0[1]]);
        let d = exp.min(self.cap).mul_f64((f64::from(share) + 1.) / 65536.);
        match retry_after {
            Some(s) => d
                .max(Duration::from_secs(s))
                .min(self.cap.max(Duration::from_secs(s))),
            None => d,
        }
    }
}

/// A store behind the drive service.
pub struct RemoteStore {
    base: String,
    /// The account session. A store and its sources share it, so that a
    /// renewed one also serves a transfer that already runs.
    token: Arc<Mutex<String>>,
    /// The CSRF proof of a web session, whose cookie the browser sends.
    csrf: Option<String>,
    http: Arc<dyn Http>,
    device: Mutex<Option<DeviceKey>>,
    pub backoff: Backoff,
    /// What this store read of its vault.
    seen: Mutex<Option<Seen>>,
}

impl RemoteStore {
    /// A store at `base` (such as `https://drive.example`), with the
    /// account session `token`.
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    pub fn new(base: &str, token: &str) -> Self {
        Self::with_http(base, token, Arc::new(http::Native::default()))
    }

    /// A store whose bytes a meter paces and counts.
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    pub fn metered(base: &str, token: &str, meter: Arc<dyn http::Meter>) -> Self {
        Self::with_http(base, token, Arc::new(http::Native::metered(meter)))
    }

    /// A store over a transport of the platform.
    pub fn with_http(base: &str, token: &str, http: Arc<dyn Http>) -> Self {
        Self {
            base: base.trim_end_matches('/').to_string(),
            token: Arc::new(Mutex::new(token.to_string())),
            csrf: None,
            http,
            device: Mutex::new(None),
            backoff: Backoff::default(),
            seen: Mutex::new(None),
        }
    }

    /// A store of a browser page that is signed in with a cookie: requests
    /// carry the CSRF proof and no token.
    pub fn with_web_session(base: &str, csrf: &str, http: Arc<dyn Http>) -> Self {
        let mut s = Self::with_http(base, "", http);
        s.csrf = Some(csrf.to_string());
        s
    }

    /// Puts the account session into `place` and reads it there before each
    /// request, so that a renewed one also serves transfers that run.
    pub fn share_token(mut self, place: Arc<Mutex<String>>) -> Self {
        *place.lock().expect("token") = self.token.lock().expect("token").clone();
        self.token = place;
        self
    }

    /// Signs requests as `device` with its signing key.
    pub fn with_device(self, device: Id, seed: &[u8; 32]) -> Self {
        *self.device.lock().expect("device") = Some(DeviceKey {
            id: device,
            key: SigningKey::from_seed(seed),
        });
        self
    }

    /// The full path of a protocol operation.
    pub fn path(rest: &str) -> String {
        format!("{}{rest}", wire::PREFIX)
    }

    /// The address and the headers of one request, signed by the device
    /// when one is set. A browser sends large bodies itself with them; each
    /// signature is good for one attempt.
    pub fn prepare(
        &self,
        method: &str,
        path: &str,
        body_digest: &Digest,
    ) -> (String, Vec<(&'static str, String)>) {
        let mut head = vec![
            match &self.csrf {
                Some(c) => (headers::CSRF, c.clone()),
                None => ("authorization", {
                    let token = self.token.lock().expect("token");
                    format!("Bearer {}", *token)
                }),
            },
            (headers::PROTOCOL, "1".to_string()),
        ];
        match method {
            "GET" => {}
            "PUT" => head.push(("content-type", "application/octet-stream".into())),
            _ => head.push(("content-type", "application/json".into())),
        }
        if let Some(d) = self.device.lock().expect("device").as_ref() {
            let time = self.http.now() as u64;
            let nonce = Id::random().hex();
            let message =
                wire::signing_message(method, path, &body_digest.hex(), &d.id.hex(), time, &nonce);
            let sig = d.key.sign(&message);
            head.push((headers::DEVICE, d.id.hex()));
            head.push((headers::TIME, time.to_string()));
            head.push((headers::NONCE, nonce));
            head.push((headers::SIGNATURE, wire::b64::encode(&sig)));
        }
        (format!("{}{path}", self.base), head)
    }

    /// One exchange with the account session and, when a device is set,
    /// its signature. A problem answer is a failure.
    fn exchange(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
        limit: usize,
    ) -> std::result::Result<Vec<u8>, Failure> {
        self.http.allows(&self.base).map_err(|title| {
            Failure::Problem(ServiceProblem {
                status: 0,
                code: INSECURE.into(),
                title,
                retry_after: None,
                extra: Default::default(),
            })
        })?;
        let (url, head) = self.prepare(method, path, &Digest::of(body));
        let resp = self
            .http
            .send(&http::Request {
                method,
                url: &url,
                headers: &head,
                body,
                limit,
            })
            .map_err(Failure::Transport)?;
        if (200..300).contains(&resp.status) {
            return Ok(resp.body);
        }
        let status = resp.status;
        Err(Failure::Problem(
            match serde_json::from_slice::<wire::ProblemBody>(&resp.body) {
                Ok(b) => ServiceProblem {
                    status,
                    code: b.code,
                    title: b.title,
                    retry_after: b.retry_after,
                    extra: b.extra,
                },
                Err(_) => ServiceProblem {
                    status,
                    code: "http".into(),
                    title: format!("status {status}"),
                    retry_after: None,
                    extra: Default::default(),
                },
            },
        ))
    }

    /// Sends one signed request to `path` (with the version prefix) and
    /// decodes the answer.
    pub fn send<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
    ) -> std::result::Result<T, Failure> {
        let bytes = self.exchange(method, path, body, JSON_LIMIT)?;
        serde_json::from_slice(&bytes)
            .map_err(|e| Failure::Transport(format!("the answer does not decode: {e}")))
    }

    fn json<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: &impl Serialize,
    ) -> std::result::Result<T, Failure> {
        let bytes = serde_json::to_vec(body).expect("JSON of a request");
        self.send(method, path, &bytes)
    }

    /// Repeats a request that is safe to repeat while it fails in a way
    /// that retrying helps.
    fn retrying<T>(
        &self,
        mut f: impl FnMut() -> std::result::Result<T, Failure>,
    ) -> std::result::Result<T, Failure> {
        let mut attempt = 0;
        loop {
            match f() {
                Err(e) if e.retryable() && attempt + 1 < self.backoff.attempts => {
                    let retry_after = match &e {
                        Failure::Problem(p) => p.retry_after,
                        Failure::Transport(_) => None,
                    };
                    self.http.sleep(self.backoff.delay(attempt, retry_after));
                    attempt += 1;
                }
                other => return other,
            }
        }
    }

    /// The head as the service shows it.
    pub fn head(&self, vault: Id) -> Result<wire::Head> {
        self.retrying(|| self.send("GET", &Self::path(&format!("/vaults/{vault}/head")), &[]))
            .map_err(Failure::into_error)
    }

    /// The state of a commit operation.
    pub fn commit_status(&self, vault: Id, operation: Id) -> Result<wire::CommitStatus> {
        self.retrying(|| {
            self.send(
                "GET",
                &Self::path(&format!("/vaults/{vault}/commits/{operation}")),
                &[],
            )
        })
        .map_err(Failure::into_error)
    }

    fn fetch_all(&self, vault: Id) -> Result<Seen> {
        let none = Seen {
            vault,
            objects: BTreeMap::new(),
            versions: HashMap::new(),
            asked: HashSet::new(),
            last: None,
        };
        self.fetch_on(none)?
            .ok_or_else(|| ArchiveError::access("the history changed while it was read"))
    }

    /// Adds what came after `seen`. None when the service does not show the
    /// last revision of `seen` any more.
    fn fetch_on(&self, mut seen: Seen) -> Result<Option<Seen>> {
        let vault = seen.vault;
        let mut wanted: Vec<Digest> = Vec::new();
        let mut from = seen.last.as_ref().map_or(1, |l| l.0);
        let mut expected = seen.last.clone();
        loop {
            let page: wire::RevisionsPage = self
                .retrying(|| {
                    self.send(
                        "GET",
                        &Self::path(&format!("/vaults/{vault}/revisions?from={from}&limit=500")),
                        &[],
                    )
                })
                .map_err(Failure::into_error)?;
            if let Some(at) = page.revoked_at {
                return Err(ArchiveError::auth(format!(
                    "the service refused: grantDenied: revision {at} removed this device from the vault"
                )));
            }
            if let Some((n, d)) = expected.take() {
                match page.revisions.first() {
                    Some(r) if r.number == n && Digest::of(&r.bytes).hex() == d => {}
                    _ => return Ok(None),
                }
            }
            for r in page.revisions {
                if let Ok(rev) = Revision::open(&r.bytes) {
                    for d in rev.revision.manifest_digests {
                        if seen.asked.insert(d) {
                            wanted.push(d);
                        }
                    }
                }
                seen.last = Some((r.number, Digest::of(&r.bytes).hex()));
                seen.objects.insert(r.key, Arc::new(r.bytes));
            }
            match page.next {
                Some(n) => from = n,
                None => break,
            }
        }
        let mut bootstrap = !seen.objects.contains_key(&layout::bootstrap_key(&vault));
        let mut chunks = wanted.chunks(500);
        loop {
            let chunk = chunks.next().unwrap_or_default();
            if chunk.is_empty() && !bootstrap {
                return Ok(Some(seen));
            }
            let req = wire::RecordsRequest {
                bootstrap,
                manifests: chunk.iter().map(Digest::hex).collect(),
                envelopes: Vec::new(),
            };
            bootstrap = false;
            let records: wire::Records = self
                .retrying(|| {
                    self.json(
                        "POST",
                        &Self::path(&format!("/vaults/{vault}/records")),
                        &req,
                    )
                })
                .map_err(Failure::into_error)?;
            if let Some(b) = records.bootstrap {
                seen.objects.insert(b.key, Arc::new(b.bytes));
            }
            for m in records.manifests {
                if let Ok(opened) = Manifest::open(&m.bytes) {
                    for s in &opened.manifest.segments {
                        seen.versions
                            .insert(s.object_id, opened.manifest.version_id);
                    }
                }
                seen.objects.insert(m.key, Arc::new(m.bytes));
            }
        }
    }

    /// Waits until a committed operation is visible, up to `limit`. It
    /// returns the last state, so a caller can show Saving recovery record.
    pub fn wait_visible(&self, vault: Id, operation: Id, limit: Duration) -> Result<String> {
        let deadline = self.http.now() + limit.as_secs_f64();
        loop {
            let s = self.commit_status(vault, operation)?;
            if s.state == "visible" || self.http.now() >= deadline {
                return Ok(s.state);
            }
            self.http.sleep(Duration::from_millis(100));
        }
    }

    /// Every revision record and the bootstrap and manifests they need.
    /// What this store read before is not asked for again: records never
    /// change, and the last revision comes with every answer. When the
    /// service no longer shows that one, everything is read again, so that
    /// the session judges the whole history.
    fn fetch(&self, vault: Id) -> Result<RemoteSource> {
        let before = self.seen.lock().expect("seen").clone();
        let seen = match before.filter(|s| s.vault == vault) {
            Some(s) => match self.fetch_on(s)? {
                Some(s) => s,
                None => self.fetch_all(vault)?,
            },
            None => self.fetch_all(vault)?,
        };
        *self.seen.lock().expect("seen") = Some(seen.clone());
        let Seen {
            objects, versions, ..
        } = seen;
        Ok(self.source_with(vault, objects, versions))
    }

    fn source_with(
        &self,
        vault: Id,
        objects: BTreeMap<String, Arc<Vec<u8>>>,
        versions: HashMap<Id, Id>,
    ) -> RemoteSource {
        RemoteSource {
            name: format!("{}/vaults/{vault}", self.base),
            vault,
            objects,
            versions,
            store: RemoteStore {
                base: self.base.clone(),
                token: self.token.clone(),
                csrf: self.csrf.clone(),
                http: self.http.clone(),
                device: Mutex::new(self.device.lock().expect("device").as_ref().map(|d| {
                    DeviceKey {
                        id: d.id,
                        key: SigningKey::from_seed(&d.key.seed()),
                    }
                })),
                backoff: self.backoff,
                seen: Mutex::new(None),
            },
        }
    }
}

impl Store for RemoteStore {
    fn put(&self, key: &str, _bytes: &[u8]) -> Result<()> {
        Err(ArchiveError::invalid(format!(
            "a store behind the service writes only through the protocol, not at {key}"
        )))
    }

    fn create_vault(
        &self,
        vault: Id,
        bootstrap: &[u8],
        first_revision: &[u8],
        operation_id: Id,
        device: (Id, &SigningKey),
    ) -> Result<()> {
        // The new device signs the request with the key of its first grant.
        *self.device.lock().expect("device") = Some(DeviceKey {
            id: device.0,
            key: SigningKey::from_seed(&device.1.seed()),
        });
        let req = wire::CreateVault {
            operation_id: operation_id.hex(),
            bootstrap: bootstrap.to_vec(),
            first_revision: first_revision.to_vec(),
        };
        let created: wire::CreatedVault = self
            .retrying(|| self.json("POST", &Self::path("/vaults"), &req))
            .map_err(Failure::into_error)?;
        if created.vault_id != vault.hex() {
            return Err(ArchiveError::invalid("the service created another vault"));
        }
        // Vault creation reports created only when revision 1 and the
        // bootstrap are in the recovery roots.
        self.wait_visible(vault, operation_id, Duration::from_secs(60))?;
        Ok(())
    }

    fn begin_version<'a>(
        &'a self,
        vault: Id,
        bounds: &[u64],
    ) -> Result<Box<dyn VersionUpload + 'a>> {
        let operation = Id::random();
        let req = wire::StartUpload {
            operation_id: operation.hex(),
            bounds: bounds.to_vec(),
            route: "relay".into(),
        };
        let info: wire::UploadSessionInfo = self
            .retrying(|| {
                self.json(
                    "POST",
                    &Self::path(&format!("/vaults/{vault}/uploads")),
                    &req,
                )
            })
            .map_err(Failure::into_error)?;
        let session = Id::parse_hex(&info.session_id)?;
        Ok(Box::new(RemoteUpload {
            store: self,
            session,
        }))
    }

    fn reserve(
        &self,
        vault: Id,
        predecessor_number: u64,
        predecessor: Digest,
        versions: &[Id],
    ) -> Result<Reservation> {
        let operation = Id::random();
        let req = wire::Reserve {
            operation_id: operation.hex(),
            predecessor_number,
            predecessor_digest: predecessor.hex(),
            versions: versions.iter().map(Id::hex).collect(),
        };
        let reserved: wire::Reserved = self
            .retrying(|| {
                self.json(
                    "POST",
                    &Self::path(&format!("/vaults/{vault}/reservations")),
                    &req,
                )
            })
            .map_err(Failure::into_error)?;
        Ok(Reservation {
            reservation_id: Id::parse_hex(&reserved.reservation_id)?,
            operation_id: operation,
        })
    }

    fn publish(&self, vault: Id, reservation: &Reservation, revision: &[u8]) -> Result<()> {
        let req = wire::Commit {
            reservation_id: reservation.reservation_id.hex(),
            operation_id: reservation.operation_id.hex(),
            revision: revision.to_vec(),
        };
        let path = Self::path(&format!("/vaults/{vault}/commits"));
        let mut attempt = 0;
        loop {
            match self.json::<wire::CommitStatus>("POST", &path, &req) {
                Ok(s) if s.state == "visible" => return Ok(()),
                Ok(_) => break,
                Err(e) if e.retryable() && attempt + 1 < self.backoff.attempts => {
                    // After a lost reply the status of the operation
                    // decides; the same bytes go again only when it is
                    // unknown.
                    if matches!(e, Failure::Transport(_)) {
                        if let Ok(s) = self.commit_status(vault, reservation.operation_id) {
                            if s.state != "unknown" {
                                break;
                            }
                        }
                    }
                    self.http.sleep(self.backoff.delay(attempt, None));
                    attempt += 1;
                }
                Err(e) => {
                    if e.code() == Some("reservationExpired") {
                        return Err(ArchiveError::invalid(
                            "the reservation expired before the commit; the change was not published, try again",
                        ));
                    }
                    return Err(e.into_error());
                }
            }
        }
        // The next change waits until this one is in the recovery roots.
        self.wait_visible(vault, reservation.operation_id, Duration::from_secs(60))?;
        Ok(())
    }

    fn source(&self) -> Result<Box<dyn Source>> {
        Err(ArchiveError::invalid(
            "a remote store needs the vault: use RemoteStore::source_of",
        ))
    }

    fn kind(&self) -> &str {
        "service"
    }

    fn location(&self) -> String {
        self.base.clone()
    }
}

/// The device protocol.
impl RemoteStore {
    /// Posts the pairing request of a new device. The store must sign as
    /// that device, with the key of the request.
    pub fn create_pairing(&self, req: &wire::CreatePairing) -> Result<wire::PairingCreated> {
        self.json("POST", &Self::path("/pairings"), req)
            .map_err(Failure::into_error)
    }

    pub fn get_pairing(&self, request: Id) -> Result<wire::PairingInfo> {
        self.retrying(|| self.send("GET", &Self::path(&format!("/pairings/{request}")), &[]))
            .map_err(Failure::into_error)
    }

    pub fn list_pairings(&self, vault: Id) -> Result<Vec<wire::PairingInfo>> {
        let p: wire::Pairings = self
            .retrying(|| {
                self.send(
                    "GET",
                    &Self::path(&format!("/vaults/{vault}/pairings")),
                    &[],
                )
            })
            .map_err(Failure::into_error)?;
        Ok(p.pairings)
    }

    /// Relays the decision of an owner device. A second decision fails.
    pub fn decide_pairing(&self, request: Id, decision: &wire::DecidePairing) -> Result<String> {
        let d: wire::PairingDecided = self
            .json(
                "POST",
                &Self::path(&format!("/pairings/{request}/decision")),
                decision,
            )
            .map_err(Failure::into_error)?;
        Ok(d.state)
    }

    pub fn envelopes(&self, vault: Id) -> Result<Vec<wire::DeviceEnvelope>> {
        let e: wire::Envelopes = self
            .retrying(|| {
                self.send(
                    "GET",
                    &Self::path(&format!("/vaults/{vault}/envelopes")),
                    &[],
                )
            })
            .map_err(Failure::into_error)?;
        Ok(e.envelopes)
    }

    /// Sends envelopes of a scope access key, each with its grant and access
    /// epoch, for devices that hold a grant. The service adds them to those
    /// it has and replaces none, so the same call can be repeated.
    pub fn put_envelopes(&self, vault: Id, envelopes: &[(Id, u64, Vec<u8>)]) -> Result<()> {
        let req = wire::PutEnvelopes {
            envelopes: envelopes
                .iter()
                .map(|(grant, epoch, envelope)| wire::DeviceEnvelope {
                    grant_id: grant.hex(),
                    access_epoch: *epoch,
                    envelope: envelope.clone(),
                })
                .collect(),
        };
        let path = Self::path(&format!("/vaults/{vault}/envelopes"));
        let _: wire::EnvelopesStored = self
            .retrying(|| self.json("POST", &path, &req))
            .map_err(Failure::into_error)?;
        Ok(())
    }

    pub fn devices(&self, vault: Id) -> Result<Vec<wire::DeviceInfo>> {
        let d: wire::Devices = self
            .retrying(|| self.send("GET", &Self::path(&format!("/vaults/{vault}/devices")), &[]))
            .map_err(Failure::into_error)?;
        Ok(d.devices)
    }

    /// The exact signed bytes of every key envelope record of the vault.
    /// The caller checks who signed each.
    pub fn key_envelopes(&self, vault: Id) -> Result<Vec<Vec<u8>>> {
        let mut out = Vec::new();
        let mut after = String::new();
        loop {
            let page: wire::KeyEnvelopes = self
                .retrying(|| {
                    self.send(
                        "GET",
                        &Self::path(&format!("/vaults/{vault}/key-envelopes?limit=500{after}")),
                        &[],
                    )
                })
                .map_err(Failure::into_error)?;
            if !page.digests.is_empty() {
                let req = wire::RecordsRequest {
                    envelopes: page.digests.clone(),
                    ..Default::default()
                };
                let records: wire::Records = self
                    .retrying(|| {
                        self.json(
                            "POST",
                            &Self::path(&format!("/vaults/{vault}/records")),
                            &req,
                        )
                    })
                    .map_err(Failure::into_error)?;
                let got: HashMap<String, Vec<u8>> = records
                    .envelopes
                    .into_iter()
                    .map(|r| (Digest::of(&r.bytes).hex(), r.bytes))
                    .collect();
                for d in &page.digests {
                    out.push(got.get(d).cloned().ok_or_else(|| {
                        ArchiveError::missing(format!("the service gave no key envelope {d}"))
                    })?);
                }
            }
            match page.next {
                Some(n) => after = format!("&after={n}"),
                None => return Ok(out),
            }
        }
    }

    /// Publishes a snapshot, head checkpoint or key envelope of this owner
    /// device to every recovery root.
    pub fn put_record(&self, vault: Id, record: &[u8]) -> Result<wire::RecordStored> {
        let body = serde_json::to_vec(&wire::PutRecord {
            record: record.to_vec(),
        })
        .map_err(|e| ArchiveError::malformed(e.to_string()))?;
        self.retrying(|| {
            self.send(
                "POST",
                &Self::path(&format!("/vaults/{vault}/record-uploads")),
                &body,
            )
        })
        .map_err(Failure::into_error)
    }

    /// Submits a signed deletion plan; the answer carries its dry run.
    pub fn submit_plan(&self, vault: Id, plan: &[u8], signature: &[u8]) -> Result<wire::PlanInfo> {
        let body = serde_json::to_vec(&wire::SubmitPlan {
            plan: plan.to_vec(),
            signature: signature.to_vec(),
        })
        .map_err(|e| ArchiveError::malformed(e.to_string()))?;
        self.retrying(|| {
            self.send(
                "POST",
                &Self::path(&format!("/vaults/{vault}/deletion-plans")),
                &body,
            )
        })
        .map_err(Failure::into_error)
    }

    pub fn plans(&self, vault: Id) -> Result<wire::Plans> {
        self.retrying(|| {
            self.send(
                "GET",
                &Self::path(&format!("/vaults/{vault}/deletion-plans")),
                &[],
            )
        })
        .map_err(Failure::into_error)
    }

    pub fn cancel_plan(&self, vault: Id, plan: &str) -> Result<wire::PlanInfo> {
        self.retrying(|| {
            self.send(
                "POST",
                &Self::path(&format!("/vaults/{vault}/deletion-plans/{plan}/cancel")),
                b"{}",
            )
        })
        .map_err(Failure::into_error)
    }

    // -- jobs and sidecars --------------------------------------------------------

    pub fn create_job(&self, vault: Id, job: &wire::CreateJob) -> Result<wire::JobInfo> {
        let body = serde_json::to_vec(job).map_err(|e| ArchiveError::malformed(e.to_string()))?;
        self.retrying(|| self.send("POST", &Self::path(&format!("/vaults/{vault}/jobs")), &body))
            .map_err(Failure::into_error)
    }

    /// One page of the jobs that wait for a device, after the job `after`.
    pub fn job_offers(&self, vault: Id, after: Option<&str>) -> Result<Vec<wire::JobInfo>> {
        let page = after.map_or(String::new(), |a| format!("?after={a}"));
        let j: wire::Jobs = self
            .retrying(|| {
                self.send(
                    "GET",
                    &Self::path(&format!("/vaults/{vault}/jobs/offers{page}")),
                    &[],
                )
            })
            .map_err(Failure::into_error)?;
        Ok(j.jobs)
    }

    /// Claims the lease of a job; `None` when another device holds it.
    pub fn claim_lease(&self, job: &str) -> Result<Option<wire::Lease>> {
        match self.send::<wire::Lease>("POST", &Self::path(&format!("/jobs/{job}/lease")), b"{}") {
            Ok(l) => Ok(Some(l)),
            Err(Failure::Problem(p)) if p.code == "leaseTaken" => Ok(None),
            Err(e) => Err(e.into_error()),
        }
    }

    pub fn renew_lease(&self, job: &str, epoch: u64) -> Result<wire::Lease> {
        let body = serde_json::to_vec(&wire::LeaseRef { epoch })
            .map_err(|e| ArchiveError::malformed(e.to_string()))?;
        self.send(
            "POST",
            &Self::path(&format!("/jobs/{job}/lease/renew")),
            &body,
        )
        .map_err(Failure::into_error)
    }

    /// Submits a result. A stale lease or a finished job comes back as an
    /// invalid error with the code `stale`.
    pub fn submit_result(
        &self,
        job: &str,
        epoch: u64,
        sidecars: Vec<Vec<u8>>,
        pieces: &[Digest],
    ) -> Result<wire::JobInfo> {
        let body = serde_json::to_vec(&wire::SubmitResult {
            epoch,
            pieces: pieces.iter().map(|d| d.hex()).collect(),
            sidecars: sidecars
                .into_iter()
                .map(|record| wire::SidecarBytes { record })
                .collect(),
        })
        .map_err(|e| ArchiveError::malformed(e.to_string()))?;
        self.send("POST", &Self::path(&format!("/jobs/{job}/result")), &body)
            .map_err(|f| match f {
                Failure::Problem(p) => ArchiveError::invalid(format!("{}: {}", p.code, p.title)),
                other => other.into_error(),
            })
    }

    pub fn fail_job(&self, job: &str, epoch: u64, reason: &[u8]) -> Result<wire::JobInfo> {
        let body = serde_json::to_vec(&wire::FailJob {
            epoch,
            reason: reason.to_vec(),
        })
        .map_err(|e| ArchiveError::malformed(e.to_string()))?;
        self.send("POST", &Self::path(&format!("/jobs/{job}/fail")), &body)
            .map_err(Failure::into_error)
    }

    pub fn publish_sidecars(&self, vault: Id, sidecars: Vec<Vec<u8>>) -> Result<()> {
        let body = serde_json::to_vec(&wire::PublishSidecars {
            sidecars: sidecars
                .into_iter()
                .map(|record| wire::SidecarBytes { record })
                .collect(),
        })
        .map_err(|e| ArchiveError::malformed(e.to_string()))?;
        let _: wire::Sidecars = self
            .retrying(|| {
                self.send(
                    "POST",
                    &Self::path(&format!("/vaults/{vault}/sidecars")),
                    &body,
                )
            })
            .map_err(Failure::into_error)?;
        Ok(())
    }

    /// `role` asks for the ones of one output role only.
    pub fn sidecars(&self, vault: Id, version: Id, role: Option<&str>) -> Result<Vec<Vec<u8>>> {
        let path = Self::sidecars_path(vault, version, role);
        let s: wire::Sidecars = self
            .retrying(|| self.send("GET", &path, &[]))
            .map_err(Failure::into_error)?;
        Ok(s.sidecars.into_iter().map(|s| s.record).collect())
    }

    pub fn sidecars_path(vault: Id, version: Id, role: Option<&str>) -> String {
        let role = role.map_or(String::new(), |r| format!("&role={r}"));
        Self::path(&format!("/vaults/{vault}/sidecars?version={version}{role}"))
    }

    pub fn sidecar_path(vault: Id, digest: &Digest) -> String {
        Self::path(&format!("/vaults/{vault}/sidecars/{}", digest.hex()))
    }

    /// One sidecar record by its digest, such as a piece of a proxy.
    pub fn sidecar(&self, vault: Id, digest: &Digest) -> Result<Vec<u8>> {
        self.retrying(|| self.exchange("GET", &Self::sidecar_path(vault, digest), &[], JSON_LIMIT))
            .map_err(Failure::into_error)
    }

    /// Deletes the derivatives of purged versions.
    pub fn drop_derivatives(&self, vault: Id, versions: &[Id]) -> Result<u64> {
        let body = serde_json::to_vec(&wire::DropDerivatives {
            versions: versions.iter().map(|v| v.hex()).collect(),
        })
        .map_err(|e| ArchiveError::malformed(e.to_string()))?;
        let d: wire::DerivativesDropped = self
            .retrying(|| {
                self.send(
                    "POST",
                    &Self::path(&format!("/vaults/{vault}/derivative-drops")),
                    &body,
                )
            })
            .map_err(Failure::into_error)?;
        Ok(d.dropped)
    }

    /// The coverage of each storage target of the vault.
    pub fn coverage(&self, vault: Id) -> Result<wire::Coverage> {
        self.retrying(|| {
            self.send(
                "GET",
                &Self::path(&format!("/vaults/{vault}/coverage")),
                &[],
            )
        })
        .map_err(Failure::into_error)
    }

    /// Records what this device found in a root through its own read path.
    pub fn confirm_coverage(
        &self,
        vault: Id,
        confirm: &wire::ConfirmCoverage,
    ) -> Result<wire::Coverage> {
        let body =
            serde_json::to_vec(confirm).map_err(|e| ArchiveError::malformed(e.to_string()))?;
        self.retrying(|| {
            self.send(
                "POST",
                &Self::path(&format!("/vaults/{vault}/coverage/confirmations")),
                &body,
            )
        })
        .map_err(Failure::into_error)
    }
}

/// Approves a pairing request on an owner device: checks that it still
/// waits, publishes the grant and hands the envelope to the service.
pub fn approve_pairing(
    s: &mut Session,
    remote: &RemoteStore,
    request: Id,
    code: &str,
    label: &str,
    capabilities: Option<u64>,
) -> Result<Id> {
    let info = remote.get_pairing(request)?;
    if info.state != "pending" {
        return Err(closed(&info.state));
    }
    let asked = pairing_request(&info)?;
    let given = capabilities.unwrap_or(asked.capabilities & drive_client::pairing::PAIRABLE);
    let approval = s.approve_pairing(&asked, code, label, given)?;
    deliver_approval(s, remote, &asked, &approval)?;
    Ok(approval.grant_id)
}

/// Hands an approval to the service. When the request ended before it
/// arrived, the new device can never join with the grant, so the grant is
/// revoked again.
pub fn deliver_approval(
    s: &mut Session,
    remote: &RemoteStore,
    asked: &drive_client::pairing::PairingRequest,
    approval: &drive_client::pairing::Approval,
) -> Result<()> {
    let refused = match remote.decide_pairing(
        asked.request_id,
        &wire::DecidePairing {
            decision: "approve".into(),
            grant_id: Some(approval.grant_id.hex()),
            access_epoch: Some(approval.access_epoch),
            envelope: Some(wire::b64::encode(&approval.envelope)),
        },
    ) {
        Ok(_) => return Ok(()),
        Err(e) => e,
    };
    // An answer can be lost after the service took the decision.
    let error = match remote.get_pairing(asked.request_id) {
        Ok(i) if i.state == "approved" && i.grant_id == Some(approval.grant_id.hex()) => {
            return Ok(())
        }
        Ok(i) if i.state != "pending" => closed(&i.state),
        _ => refused,
    };
    s.revoke_device(asked.device_id).map_err(|e| {
        ArchiveError::invalid(format!(
            "{}; the device also could not be removed again ({}), remove it under Devices",
            error.message, e.message
        ))
    })?;
    Err(error)
}

fn closed(state: &str) -> ArchiveError {
    ArchiveError::invalid(match state {
        "expired" => "the request expired; start again on the new device",
        "rejected" => "the request was rejected; start again on the new device",
        _ => "the request was already approved",
    })
}

/// Converts a pairing request of the service for the client core.
pub fn pairing_request(info: &wire::PairingInfo) -> Result<drive_client::pairing::PairingRequest> {
    Ok(drive_client::pairing::PairingRequest {
        request_id: Id::parse_hex(&info.request_id)?,
        vault_id: Id::parse_hex(&info.vault_id)?,
        device_id: Id::parse_hex(&info.device_id)?,
        signing_key: hex::decode(&info.signing_key)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| ArchiveError::malformed("the request signing key"))?,
        unwrap_recipient: info.unwrap_recipient.clone(),
        capabilities: info.capabilities,
    })
}

impl RemoteStore {
    /// A reader of the vault through the service.
    pub fn source_of(&self, vault: Id) -> Result<Box<dyn Source>> {
        Ok(Box::new(self.fetch(vault)?))
    }

    /// The same reader with its own type, for a caller that asks for a
    /// certain replica of an object.
    pub fn remote_source_of(&self, vault: Id) -> Result<RemoteSource> {
        self.fetch(vault)
    }

    /// The bootstrap and the signed revisions alone, without manifests. The
    /// service also gives them to a device that it refuses as removed, up to
    /// the revision that removed it. Only a verified history that holds that
    /// revision proves the removal; the word of the service never does.
    pub fn history_of(&self, vault: Id) -> Result<Box<dyn Source>> {
        let mut objects = BTreeMap::new();
        let mut from = Some(1);
        while let Some(n) = from {
            let page: wire::RevisionsPage = self
                .retrying(|| {
                    self.send(
                        "GET",
                        &Self::path(&format!("/vaults/{vault}/revisions?from={n}&limit=500")),
                        &[],
                    )
                })
                .map_err(Failure::into_error)?;
            for r in page.revisions {
                objects.insert(r.key, Arc::new(r.bytes));
            }
            from = page.next;
        }
        let req = wire::RecordsRequest {
            bootstrap: true,
            ..Default::default()
        };
        let records: wire::Records = self
            .retrying(|| {
                self.json(
                    "POST",
                    &Self::path(&format!("/vaults/{vault}/records")),
                    &req,
                )
            })
            .map_err(Failure::into_error)?;
        if let Some(b) = records.bootstrap {
            objects.insert(b.key, Arc::new(b.bytes));
        }
        Ok(Box::new(self.source_with(vault, objects, HashMap::new())))
    }
}

/// A store for one vault, which the session of the client core opens.
pub struct VaultStore {
    pub remote: RemoteStore,
    pub vault: Id,
}

impl Store for VaultStore {
    fn put(&self, key: &str, bytes: &[u8]) -> Result<()> {
        self.remote.put(key, bytes)
    }
    fn create_vault(
        &self,
        vault: Id,
        b: &[u8],
        r: &[u8],
        op: Id,
        device: (Id, &SigningKey),
    ) -> Result<()> {
        self.remote.create_vault(vault, b, r, op, device)
    }
    fn begin_version<'a>(
        &'a self,
        vault: Id,
        bounds: &[u64],
    ) -> Result<Box<dyn VersionUpload + 'a>> {
        self.remote.begin_version(vault, bounds)
    }
    fn reserve(&self, vault: Id, n: u64, d: Digest, v: &[Id]) -> Result<Reservation> {
        self.remote.reserve(vault, n, d, v)
    }
    fn publish(&self, vault: Id, r: &Reservation, bytes: &[u8]) -> Result<()> {
        self.remote.publish(vault, r, bytes)
    }
    fn source(&self) -> Result<Box<dyn Source>> {
        self.remote.source_of(self.vault)
    }
    fn history(&self, vault: Id) -> Result<Option<Box<dyn Source>>> {
        self.remote.history_of(vault).map(Some)
    }
    fn envelopes(&self, vault: Id) -> Result<Vec<DeviceEnvelope>> {
        self.remote
            .envelopes(vault)?
            .into_iter()
            .map(|e| {
                Ok(DeviceEnvelope {
                    grant_id: Id::parse_hex(&e.grant_id)?,
                    access_epoch: e.access_epoch,
                    envelope: e.envelope,
                })
            })
            .collect()
    }
    fn put_envelopes(&self, vault: Id, envelopes: &[DeviceEnvelope]) -> Result<()> {
        // More devices than one request takes go in several.
        for part in envelopes.chunks(500) {
            let list: Vec<_> = part
                .iter()
                .map(|e| (e.grant_id, e.access_epoch, e.envelope.clone()))
                .collect();
            self.remote.put_envelopes(vault, &list)?;
        }
        Ok(())
    }
    fn kind(&self) -> &str {
        self.remote.kind()
    }
    fn location(&self) -> String {
        self.remote.location()
    }
}

/// The upload of one version on the relay route.
struct RemoteUpload<'a> {
    store: &'a RemoteStore,
    session: Id,
}

impl VersionUpload for RemoteUpload<'_> {
    fn put_segment(&mut self, index: u64, object_id: Id, object: &[u8]) -> Result<()> {
        // One attempt for these sealed bytes: a repeat sends identical
        // bytes to the same object key.
        self.store
            .put_segment(self.session, index, Id::random(), object_id, object)
            .map(|_| ())
    }

    fn put_manifest(&mut self, manifest: &[u8]) -> Result<()> {
        self.store.put_manifest(self.session, manifest).map(|_| ())
    }
}

/// The relay route with the session in the hands of the caller, so that a
/// journal can resume it after a restart.
impl RemoteStore {
    /// Starts an upload session, or returns the session of the same
    /// operation.
    pub fn start_upload(
        &self,
        vault: Id,
        operation: Id,
        bounds: &[u64],
    ) -> Result<wire::UploadSessionInfo> {
        let req = wire::StartUpload {
            operation_id: operation.hex(),
            bounds: bounds.to_vec(),
            route: "relay".into(),
        };
        self.retrying(|| {
            self.json(
                "POST",
                &Self::path(&format!("/vaults/{vault}/uploads")),
                &req,
            )
        })
        .map_err(Failure::into_error)
    }

    /// The path of one attempt to send a sealed segment.
    pub fn segment_path(
        session: Id,
        index: u64,
        attempt: Id,
        object_id: Id,
        length: u64,
        digest: &Digest,
    ) -> String {
        Self::path(&format!(
            "/uploads/{session}/segments/{index}?attempt={attempt}&object={object_id}&length={}&digest={}",
            length,
            digest.hex()
        ))
    }

    /// The path of a whole segment object of a version.
    pub fn object_path(vault: Id, version: Id, object: Id) -> String {
        Self::path(&format!(
            "/vaults/{vault}/objects/{object}?version={version}"
        ))
    }

    /// Sends one sealed segment as `attempt`. After a lost reply the
    /// receipt decides before identical bytes go again.
    pub fn put_segment(
        &self,
        session: Id,
        index: u64,
        attempt: Id,
        object_id: Id,
        object: &[u8],
    ) -> Result<wire::Receipt> {
        let digest = Digest::of(object);
        let path = Self::segment_path(
            session,
            index,
            attempt,
            object_id,
            object.len() as u64,
            &digest,
        );
        let mut tries = 0;
        loop {
            match self.send::<wire::Receipt>("PUT", &path, object) {
                Ok(r) if r.digest == digest.hex() => return Ok(r),
                Ok(_) => {
                    return Err(ArchiveError::invalid(
                        "the service confirmed other bytes for this segment",
                    ))
                }
                Err(e) if e.retryable() && tries + 1 < self.backoff.attempts => {
                    if matches!(e, Failure::Transport(_)) {
                        if let Ok(Some(r)) = self.receipt(session, index) {
                            if r.digest == digest.hex() && r.object_id == object_id.hex() {
                                return Ok(r);
                            }
                        }
                    }
                    self.http.sleep(self.backoff.delay(tries, None));
                    tries += 1;
                }
                Err(e) => return Err(e.into_error()),
            }
        }
    }

    fn receipt(
        &self,
        session: Id,
        index: u64,
    ) -> std::result::Result<Option<wire::Receipt>, Failure> {
        let page: wire::ReceiptsPage = self.send(
            "GET",
            &Self::path(&format!("/uploads/{session}/receipts?from={index}&limit=1")),
            &[],
        )?;
        Ok(page
            .confirmed
            .into_iter()
            .find(|r| r.segment_index == index))
    }

    /// Every receipt of a session.
    pub fn receipts(&self, session: Id) -> Result<Vec<wire::Receipt>> {
        let mut out = Vec::new();
        let mut from = 0;
        loop {
            let page: wire::ReceiptsPage = self
                .retrying(|| {
                    self.send(
                        "GET",
                        &Self::path(&format!(
                            "/uploads/{session}/receipts?from={from}&limit=10000"
                        )),
                        &[],
                    )
                })
                .map_err(Failure::into_error)?;
            out.extend(page.confirmed);
            match page.next {
                Some(n) => from = n,
                None => return Ok(out),
            }
        }
    }

    pub fn put_manifest(&self, session: Id, manifest: &[u8]) -> Result<wire::ManifestReceipt> {
        let req = wire::PutManifest {
            manifest: manifest.to_vec(),
        };
        let path = Self::path(&format!("/uploads/{session}/manifest"));
        self.retrying(|| self.json("POST", &path, &req))
            .map_err(Failure::into_error)
    }

    /// Fences a session; it answers once outstanding writes settled.
    pub fn cancel_upload(&self, session: Id, operation: Id) -> Result<()> {
        let req = wire::CancelUpload {
            operation_id: operation.hex(),
        };
        let _: wire::UploadSessionInfo = self
            .retrying(|| {
                self.json(
                    "POST",
                    &Self::path(&format!("/uploads/{session}/cancel")),
                    &req,
                )
            })
            .map_err(Failure::into_error)?;
        Ok(())
    }
}

/// The records of one vault that a store read, by key.
#[derive(Clone)]
struct Seen {
    vault: Id,
    objects: BTreeMap<String, Arc<Vec<u8>>>,
    /// The version of each object, for range reads.
    versions: HashMap<Id, Id>,
    /// The manifests that were asked for, also those that are purged.
    asked: HashSet<Digest>,
    /// The last revision, by number and digest.
    last: Option<(u64, String)>,
}

/// The history of one vault as the service gave it, and its objects on
/// request.
pub struct RemoteSource {
    name: String,
    vault: Id,
    objects: BTreeMap<String, Arc<Vec<u8>>>,
    /// The version of each object, for range reads.
    versions: HashMap<Id, Id>,
    store: RemoteStore,
}

impl Source for RemoteSource {
    fn name(&self) -> &str {
        &self.name
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        let dir = format!("{}/", prefix.trim_end_matches('/'));
        Ok(self
            .objects
            .keys()
            .filter(|k| k.starts_with(&dir) && !k[dir.len()..].contains('/'))
            .cloned()
            .collect())
    }

    fn get(&self, key: &str, limit: usize) -> Result<Option<Vec<u8>>> {
        if let Some(b) = self.objects.get(key) {
            if b.len() > limit {
                return Err(ArchiveError::malformed(format!(
                    "object {key} is larger than {limit} bytes"
                )));
            }
            return Ok(Some(b.to_vec()));
        }
        // A whole object is one range read.
        let Some(path) = self.path_of(key) else {
            return Ok(None);
        };
        let bytes = self.store.read_bytes(&path, limit)?;
        Ok(Some(bytes))
    }
}

impl RemoteSource {
    fn path_of(&self, key: &str) -> Option<String> {
        let prefix = format!("{}{}/", layout::OBJECTS_PREFIX, self.vault.hex());
        let object = Id::parse_hex(key.strip_prefix(&prefix)?).ok()?;
        let version = self.versions.get(&object)?;
        Some(RemoteStore::object_path(self.vault, *version, object))
    }

    /// The object as the storage target `n` gives it, from 0 in the order in
    /// which the service tries the targets that hold it. None past the last
    /// of them. A reader that got damaged bytes asks for the next one. The
    /// records of the history have one source, the service itself.
    pub fn get_replica(&self, key: &str, limit: usize, n: u32) -> Result<Option<Vec<u8>>> {
        if self.objects.contains_key(key) {
            return if n == 0 {
                self.get(key, limit)
            } else {
                Ok(None)
            };
        }
        let Some(path) = self.path_of(key) else {
            return Ok(None);
        };
        match self.store.read_bytes(&format!("{path}&replica={n}"), limit) {
            Ok(b) => Ok(Some(b)),
            Err(e) if n > 0 && e.kind == ErrorKind::Missing => Ok(None),
            Err(e) => Err(e),
        }
    }
}

impl RemoteStore {
    fn read_bytes(&self, path: &str, limit: usize) -> Result<Vec<u8>> {
        if self.device.lock().expect("device").is_none() {
            return Err(ArchiveError::invalid("reads need the device key"));
        }
        self.exchange("GET", path, &[], limit)
            .map_err(Failure::into_error)
    }
}

/// The job that asks another device for the derivatives of a version.
pub fn media_job(v: &VersionEntry, r: Recipe) -> JobSpec {
    JobSpec {
        source_version: v.version_id,
        source_manifest: v.manifest_digest,
        recipe: r.id.into(),
        recipe_version: r.version,
        roles: r.roles.iter().map(|x| x.to_string()).collect(),
    }
}

impl RemoteStore {
    /// Creates the job for the derivatives of a version, signed by the
    /// device of the session. Creating it twice gives one job.
    pub fn request_derivatives(
        &self,
        s: &Session,
        v: &VersionEntry,
        r: Recipe,
    ) -> Result<wire::JobInfo> {
        let spec = media_job(v, r);
        let details = JobDetails::create(
            s.state.vault(),
            s.state.device(),
            (s.clock)(),
            &spec,
            &s.keys.scope_access.recipient(),
        );
        let (bytes, sig) = details.sign(&s.keys.device);
        self.create_job(
            s.state.vault(),
            &wire::CreateJob {
                job_key: spec.key().hex(),
                details: bytes,
                signature: sig.to_vec(),
            },
        )
    }
}

#[cfg(all(test, not(all(target_arch = "wasm32", target_os = "unknown"))))]
mod tests {
    use super::*;

    struct Sends;

    impl Http for Sends {
        fn send(&self, _: &http::Request) -> std::result::Result<http::Response, String> {
            panic!("a request was sent")
        }
        fn allows(&self, url: &str) -> std::result::Result<(), String> {
            http::check_address(url)
        }
        fn now(&self) -> f64 {
            0.
        }
        fn sleep(&self, _: Duration) {
            panic!("the refusal was repeated")
        }
    }

    #[test]
    fn an_address_without_tls_gets_no_request() {
        let vault = Id::random();
        let head = |s: RemoteStore| s.head(vault).unwrap_err();
        let e = head(RemoteStore::with_http(
            "http://drive.example/",
            "secret token",
            Arc::new(Sends),
        ));
        assert!(e.message.contains("use its https:// address"), "{e:?}");
        assert!(!e.message.contains("secret"), "{e:?}");
        assert_eq!(e.kind, ErrorKind::Invalid);
        // The transport of a native client asks the same.
        let e = head(RemoteStore::new("http://192.0.2.1:8080", "secret token"));
        assert!(
            e.message.contains("http://192.0.2.1 is not encrypted"),
            "{e:?}"
        );
    }
}
