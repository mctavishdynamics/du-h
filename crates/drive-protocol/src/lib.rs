//! The wire types of protocol v1: control messages are JSON, ciphertext
//! bodies are raw bytes. Record bytes inside JSON are base64. Identifiers
//! and digests are lowercase hex.

use serde::{Deserialize, Serialize};

/// The protocol versions that this crate speaks.
pub const PROTOCOL_VERSIONS: &[u32] = &[1];
/// The path prefix of version 1.
pub const PREFIX: &str = "/v1";

/// The request headers of the protocol.
pub mod headers {
    /// The protocol versions that the client supports, comma separated.
    pub const PROTOCOL: &str = "drive-protocol";
    pub const DEVICE: &str = "drive-device";
    pub const TIME: &str = "drive-time";
    pub const NONCE: &str = "drive-nonce";
    pub const SIGNATURE: &str = "drive-signature";
    /// The proof of a web session that a request comes from its own page.
    pub const CSRF: &str = "drive-csrf";
}

/// The message that a device signs for one request: the method, the path
/// with its query, the BLAKE3 digest of the body, the device, the time and
/// a fresh nonce. A stolen account session alone cannot act as a device.
pub fn signing_message(
    method: &str,
    path_and_query: &str,
    body_digest_hex: &str,
    device_hex: &str,
    time: u64,
    nonce_hex: &str,
) -> Vec<u8> {
    format!(
        "drive-request-v1\n{method}\n{path_and_query}\n{body_digest_hex}\n{device_hex}\n{time}\n{nonce_hex}\n"
    )
    .into_bytes()
}

/// Base64 of record bytes in JSON.
pub mod b64 {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        STANDARD.decode(text).map_err(serde::de::Error::custom)
    }

    pub fn encode(bytes: &[u8]) -> String {
        STANDARD.encode(bytes)
    }

    pub fn decode(text: &str) -> Result<Vec<u8>, String> {
        STANDARD.decode(text).map_err(|e| e.to_string())
    }
}

// -- Catalog ------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CreateVault {
    pub operation_id: String,
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub bootstrap: Vec<u8>,
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub first_revision: Vec<u8>,
    /// Marks the vault as a shared folder, which can take people.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
}

/// Where one storage target is. It never holds a credential.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct StorageLocation {
    /// `local` or `s3`, as the storage roots of a revision name it.
    pub kind: String,
    /// The location hint of the archive format, section 12.
    pub location: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Storage {
    pub targets: Vec<StorageLocation>,
    /// On a service with several accounts, what the account has beside the
    /// storage of the operator: `bucket`, `mirror`, or `provider` for nothing.
    /// Absent on a deployment of one owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrangement: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CreatedVault {
    pub vault_id: String,
    pub number: u64,
    pub state: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RevisionRef {
    pub number: u64,
    pub digest: String,
    pub state: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Head {
    /// The latest visible revision.
    pub visible: Option<RevisionRef>,
    /// Accepted revisions that are still being exported.
    pub pending: Vec<RevisionRef>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RevisionEntry {
    pub number: u64,
    pub digest: String,
    /// The key of the record in the recovery roots.
    pub key: String,
    pub state: String,
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RevisionsPage {
    pub revisions: Vec<RevisionEntry>,
    /// Revisions that an owner gave up in a continuation of this page.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub abandoned: Vec<RevisionEntry>,
    /// The starting number of the next page.
    pub next: Option<u64>,
    /// The revision that removed the device that asks, when one did. The
    /// history that the device can read ends there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RecordsRequest {
    #[serde(default)]
    pub bootstrap: bool,
    /// Manifest digests.
    #[serde(default)]
    pub manifests: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RecordEntry {
    pub digest: String,
    pub key: String,
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Records {
    pub bootstrap: Option<RecordEntry>,
    pub manifests: Vec<RecordEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Reserve {
    pub operation_id: String,
    pub predecessor_number: u64,
    pub predecessor_digest: String,
    /// The version identifiers that the change references.
    #[serde(default)]
    pub versions: Vec<String>,
    /// The present head, when the change is a continuation that gives up
    /// everything after its predecessor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abandoned: Option<AbandonedHead>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct AbandonedHead {
    pub number: u64,
    pub digest: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Reserved {
    pub reservation_id: String,
    pub lifetime_seconds: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Commit {
    pub reservation_id: String,
    pub operation_id: String,
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub revision: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CommitStatus {
    /// unknown, accepted, exported or visible.
    pub state: String,
    pub number: Option<u64>,
}

// -- Transfer -----------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct StartUpload {
    pub operation_id: String,
    /// The largest object length of each segment.
    pub bounds: Vec<u64>,
    /// Always `relay`; direct transfers are deferred.
    pub route: String,
    /// The targets that the version should go to, in the order of
    /// preference. The service takes another one where these have no room or
    /// are not there, and ignores this where every target holds everything.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct UploadSessionInfo {
    pub session_id: String,
    pub operation_id: String,
    pub segment_count: u64,
    pub state: String,
    pub confirmed: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    pub segment_index: u64,
    pub attempt_id: String,
    pub object_id: String,
    pub length: u64,
    pub digest: String,
    pub target_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ReceiptsPage {
    pub confirmed: Vec<Receipt>,
    /// Ranges of segment indexes without a receipt, end exclusive.
    pub missing: Vec<[u64; 2]>,
    pub next: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PutManifest {
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub manifest: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ManifestReceipt {
    pub digest: String,
    pub version_id: String,
    pub key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CancelUpload {
    pub operation_id: String,
}

/// A problem details body.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ProblemBody {
    pub code: String,
    pub title: String,
    pub status: u16,
    #[serde(default)]
    pub retry_after: Option<u64>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

// -- Devices ------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CreatePairing {
    /// The vault, or none for the one vault of the account that is not shared.
    #[serde(default)]
    pub vault_id: Option<String>,
    pub device_id: String,
    /// The Ed25519 signing key of the new device, hex.
    pub signing_key: String,
    /// The age recipient of the unwrap key of the new device.
    pub unwrap_recipient: String,
    pub platform: String,
    pub capabilities: u64,
    /// The version of the pairing fingerprint that the new device shows.
    /// Clients from before it named none, which is version 1.
    #[serde(default = "first_code_version")]
    pub code_version: u32,
}

fn first_code_version() -> u32 {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PairingCreated {
    pub request_id: String,
    pub vault_id: String,
    /// Seconds since the Unix epoch.
    pub expires_at: u64,
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub bootstrap: Vec<u8>,
    /// The version of the request as the service relays it. A service from
    /// before the versions names none, and would lose it.
    #[serde(default = "first_code_version")]
    pub code_version: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PairingInfo {
    pub request_id: String,
    pub vault_id: String,
    pub device_id: String,
    pub signing_key: String,
    pub unwrap_recipient: String,
    pub platform: String,
    pub capabilities: u64,
    #[serde(default = "first_code_version")]
    pub code_version: u32,
    /// pending, approved, rejected or expired.
    pub state: String,
    pub expires_at: u64,
    /// For the new device after approval.
    #[serde(default)]
    pub grant_id: Option<String>,
    #[serde(default)]
    pub access_epoch: Option<u64>,
    /// Base64 of the envelope, for the new device after approval.
    #[serde(default)]
    pub envelope: Option<String>,
    /// In a shared vault, the member whose account asks. None for a device of
    /// the owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Pairings {
    pub pairings: Vec<PairingInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DecidePairing {
    /// approve or reject, or withdraw from the device that asked.
    pub decision: String,
    #[serde(default)]
    pub grant_id: Option<String>,
    #[serde(default)]
    pub access_epoch: Option<u64>,
    /// Base64 of the envelope of the scope access key for the new device.
    #[serde(default)]
    pub envelope: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PairingDecided {
    pub state: String,
}

// -- Members of a shared vault ----------------------------------------------------

/// The quota that a member of a shared vault is told: the storage of the
/// owner is not for the eyes of others. The largest number that a browser
/// reads exactly.
pub const UNTOLD_QUOTA: u64 = (1 << 53) - 1;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct InviteMember {
    /// Chosen by the owner device, which seals it into the label too.
    pub member_id: String,
    /// read, contribute or manage.
    pub role: String,
    /// The name of the person, sealed for the catalog key of the vault.
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub label: Vec<u8>,
    /// The digest of the secret of the invitation.
    pub secret_digest: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Invited {
    pub member_id: String,
    /// Seconds since the Unix epoch.
    pub expires_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct AcceptInvitation {
    pub vault_id: String,
    /// The secret of the invitation, hex.
    pub secret: String,
}

/// A vault that an account owns or is a member of.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Membership {
    pub vault_id: String,
    /// owner, read, contribute or manage.
    pub role: String,
    pub shared: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Memberships {
    pub vaults: Vec<Membership>,
}

/// A person of a shared vault as the service lists it. The signed grants
/// decide; this is a second line.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct MemberInfo {
    pub member_id: String,
    pub role: String,
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub label: Vec<u8>,
    /// invited, expired, active, left or removed.
    pub state: String,
    /// When an invitation ends.
    #[serde(default)]
    pub expires_at: Option<u64>,
    /// The account of this request.
    pub me: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Members {
    pub shared: bool,
    pub members: Vec<MemberInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct MemberRemoved {
    /// left or removed.
    pub state: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DeviceEnvelope {
    pub grant_id: String,
    pub access_epoch: u64,
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub envelope: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Envelopes {
    pub envelopes: Vec<DeviceEnvelope>,
}

/// A page of the supplementary recovery key envelopes of a vault.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct KeyEnvelopes {
    pub envelopes: Vec<RecordEntry>,
    /// The key to ask for more after.
    pub next: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct EnvelopesStored {
    pub stored: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DeviceInfo {
    pub device_id: String,
    pub grant_id: String,
    pub scope_id: String,
    pub capabilities: u64,
    pub access_epoch: u64,
    /// current or revoked.
    pub state: String,
    /// The label, encrypted for the catalog key.
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub label: Vec<u8>,
    pub last_seen: Option<u64>,
    /// The service has no keys of the present access epoch for this device.
    /// An owner device sends them again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lacks_keys: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Devices {
    pub devices: Vec<DeviceInfo>,
}

// -- coverage -------------------------------------------------------------------

/// A client's confirmation of a root, through its own read path.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Confirmation {
    pub number: u64,
    pub digest: String,
    /// Unix seconds.
    pub at: u64,
    pub device: String,
    pub sampled: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct TargetCoverage {
    pub target_id: String,
    /// `primary`, `root` (a recovery root of publication), `replica`, or
    /// `customer` for the storage that the account itself named.
    pub role: String,
    pub kind: String,
    pub location: String,
    /// The highest revision whose records and objects the target holds.
    pub covered: u64,
    /// Visible revisions that the target does not cover yet.
    pub lag: u64,
    /// Objects of visible revisions that are still to copy.
    pub pending_objects: u64,
    pub pending_bytes: u64,
    /// True until a client confirmed coverage through its own read path.
    pub provisional: bool,
    pub confirmed: Option<Confirmation>,
    pub last_error: Option<String>,
    /// Since when the target does not answer the service, in seconds.
    #[serde(default)]
    pub failing_since: Option<u64>,
    /// The last complete comparison of the target with its digests.
    #[serde(default)]
    pub check: Option<TargetCheck>,
    /// Objects that this target lacks and no other can give.
    #[serde(default)]
    pub missing: u64,
    /// Why previews or snapshots were not copied to the target.
    #[serde(default)]
    pub extra_error: Option<String>,
    /// The disk or the set capacity of the target, where one is known.
    #[serde(default)]
    pub space: Option<Space>,
    /// The target lacks objects because they are kept elsewhere: alone it
    /// does not restore the vault.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// What the target is used for: `active`, `read-only`, `draining` or
    /// `retired`.
    #[serde(default = "active")]
    pub state: String,
    /// How far a target is that is to go.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drain: Option<Drain>,
    /// What the target holds, of all vaults of the service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored: Option<Stored>,
    /// The separate rooms on a disk of the server, where the operator set
    /// them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quotas: Vec<Quota>,
    /// What the tests of the provider found, where the operator ran them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<TargetReport>,
}

/// The dated result of the tests of a provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct TargetReport {
    pub at: u64,
    /// The commit of the service that tested.
    pub service: String,
    /// Everything that the service needs was found.
    pub fit: bool,
    pub flags: Vec<TargetFlag>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct TargetFlag {
    pub name: String,
    /// `yes`, `no` or `untested`.
    pub result: String,
    /// The service relies on it.
    pub needed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One room at a target: `data` for files and records, `staging` for uploads
/// that are not finished, `cache` for previews.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Quota {
    pub kind: String,
    pub used_bytes: u64,
    pub limit_bytes: u64,
}

/// The copies of objects and records at a target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Stored {
    pub bytes: u64,
    pub objects: u64,
}

fn active() -> String {
    "active".into()
}

/// How far a target is that is to go.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Drain {
    /// Everything has its copies elsewhere, and they were read back.
    pub done: bool,
    /// Objects that have too few copies elsewhere, at the last look.
    pub left_objects: Option<u64>,
    /// What it waits for.
    pub why: Option<String>,
}

/// Where the objects of the vault are kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PlacementInfo {
    /// False: every target holds everything. True: each object is at
    /// `copies` targets, and a restore needs all of them together.
    pub spread: bool,
    pub copies: u64,
    /// Objects with fewer good copies than that.
    pub short_objects: u64,
    pub short_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Space {
    pub total_bytes: u64,
    pub free_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct TargetCheck {
    pub at: u64,
    /// The objects and records of all vaults of the service on the target.
    pub checked: u64,
    pub copied: u64,
    pub repaired: u64,
    pub lost: u64,
    /// What the check could neither read nor repair.
    #[serde(default)]
    pub unreadable: u64,
    /// Objects of all vaults that were missing everywhere after the database
    /// was restored, and that no cleanup plan explained yet.
    #[serde(default)]
    pub unexplained: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Coverage {
    /// The latest visible revision.
    pub head: u64,
    pub targets: Vec<TargetCoverage>,
    /// Absent in the answer of an older service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<PlacementInfo>,
    /// Absent in the answer of an older service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// Absent in the answer of an older service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database_backup: Option<DatabaseBackup>,
}

/// The backup of the database of the service. Losing it never loses files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DatabaseBackup {
    /// `good`, `late` when it stood still for a day, `off`, or `unknown`
    /// when no backup ever said anything here.
    pub state: String,
    /// When the backup last said so, in Unix seconds.
    pub at: Option<u64>,
    /// When the last restore test ended.
    pub tested_at: Option<u64>,
    /// Why that test failed.
    pub test_problem: Option<String>,
}

/// The space of a vault. What is free is the quota less both other numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    /// Stored ciphertext, one copy counted.
    pub used_bytes: u64,
    /// What uploads that are not finished may still store.
    pub reserved_bytes: u64,
    pub quota_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ConfirmCoverage {
    pub target_id: String,
    pub number: u64,
    pub digest: String,
    pub sampled: u64,
}

// -- putRecord ------------------------------------------------------------------

/// A signed record other than a revision or manifest: a snapshot or a head
/// checkpoint of an owner device.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PutRecord {
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub record: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RecordStored {
    pub digest: String,
    pub key: String,
    /// `snapshot` or `checkpoint`.
    pub kind: String,
    pub number: u64,
}

pub mod account;
pub mod conversion;
pub mod fetch;
pub mod job;
pub mod plan;
pub mod worker;

// -- deletion plans --------------------------------------------------------------

/// A signed deletion plan in transport: the encoded plan and the owner
/// device's signature over it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SubmitPlan {
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub plan: Vec<u8>,
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub signature: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct LocatorEntry {
    pub target_id: String,
    pub key: String,
    pub length: u64,
    /// Why it is kept, for a locator that the plan cannot delete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// What a plan would do now, or did.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PlanReport {
    pub delete: Vec<LocatorEntry>,
    pub keep: Vec<LocatorEntry>,
    /// Why the plan is stale: it then deletes nothing, and no plan of the
    /// vault runs until the owner cancels it.
    pub stale: Option<String>,
    /// Why the plan waits, such as a replica that does not cover its
    /// revision yet.
    pub waiting: Option<String>,
    pub bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PlanInfo {
    pub plan_id: String,
    pub revision: u64,
    /// `pending`, `executing`, `done`, `stale` or `canceled`.
    pub state: String,
    pub reason: String,
    /// Unix seconds: the end of the deletion grace.
    pub execute_after: u64,
    /// The dry run at submission, or the result of the execution.
    pub report: PlanReport,
    pub deleted: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Plans {
    pub plans: Vec<PlanInfo>,
    /// Why deletion is halted for the vault, if it is.
    pub halted: Option<String>,
}

// -- jobs ----------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CreateJob {
    pub job_key: String,
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub details: Vec<u8>,
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub signature: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct JobInfo {
    pub job_id: String,
    pub job_key: String,
    /// `open`, `leased`, `done` or `failed`.
    pub state: String,
    pub creator: String,
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub details: Vec<u8>,
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub signature: Vec<u8>,
    pub attempts: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Jobs {
    pub jobs: Vec<JobInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Lease {
    pub job_id: String,
    pub epoch: u64,
    /// Unix seconds.
    pub expires_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct LeaseRef {
    pub epoch: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SubmitResult {
    pub epoch: u64,
    /// Signed sidecar records.
    pub sidecars: Vec<SidecarBytes>,
    /// The digests of the published pieces that the result names. Other
    /// pieces of the same version are left over from work that stopped.
    #[serde(default)]
    pub pieces: Vec<String>,
}

/// The largest preview of a pending upload, as a sealed record.
pub const PENDING_BYTES: usize = 192 << 10;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SidecarBytes {
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub record: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct FailJob {
    pub epoch: u64,
    /// Encrypted for the scope access key; the service never reads it.
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub reason: Vec<u8>,
}

/// An order to a worker or its report: see `worker`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SignedNote {
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub note: Vec<u8>,
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub signature: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Worker {
    pub device_id: String,
    pub order: Option<SignedNote>,
    pub report: Option<SignedNote>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Workers {
    pub workers: Vec<Worker>,
}

/// The program of the deployment that converts one video at a time for a
/// person who allows it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ConverterInfo {
    /// The key for grants. The converter makes another at each start.
    pub public_key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct StartConversion {
    pub version_id: String,
    /// A [`conversion::Grant`], sealed for the converter.
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub grant: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Conversion {
    pub conversion_id: String,
    /// The [`conversion::Facts`], sealed for the client.
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub facts: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PieceQuery {
    /// Where the run starts, in milliseconds.
    pub at: u64,
}

/// The program of the deployment that downloads a link for a person.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct FetcherInfo {
    /// The key for looks and orders. The fetcher makes another at each start.
    pub public_key: String,
    /// It also unzips a ZIP file of the vault.
    #[serde(default)]
    pub unzips: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct LookAtLink {
    /// A [`fetch::Look`], sealed for the fetcher.
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub look: Vec<u8>,
    /// The version that a look into a ZIP file of the vault reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct LinkFound {
    /// A [`fetch::Found`], sealed for the client.
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub found: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct StartFetch {
    /// Chosen by the client. A repeat gives the same download.
    pub fetch_id: String,
    /// The download that this one starts again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
    /// The ZIP file of the vault that is unzipped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    /// A [`fetch::Order`], sealed for the fetcher.
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub order: Vec<u8>,
    /// A [`fetch::Record`], sealed for the scope access key of the vault.
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub record: Vec<u8>,
    /// The largest length of each segment of each file.
    pub files: Vec<Vec<u64>>,
    /// The storages that the folder names, as in an upload.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct FetchInfo {
    pub fetch_id: String,
    #[serde(with = "b64")]
    #[cfg_attr(test, schemars(with = "schema::Base64"))]
    pub record: Vec<u8>,
    /// `waiting`, `fetching`, `lost` when the fetcher is silent, `fetched` when
    /// a device can finish it, or `failed`.
    pub state: String,
    /// Why it failed, as one of [`fetch::REASONS`].
    pub reason: Option<String>,
    /// The bytes that came, before they are encrypted.
    pub bytes: u64,
    /// Whether a device is finishing it now.
    pub taken: bool,
    /// In seconds since 1970.
    pub created_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Fetches {
    pub fetches: Vec<FetchInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct TakeFetch {
    /// Chosen by the client. The same one takes the download for longer.
    pub lease: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct TakenFetch {
    /// In the order of the start.
    pub sessions: Vec<TakenSession>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct TakenSession {
    pub session_id: String,
    pub state: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct EndFetch {
    /// The one that the client took it with.
    pub lease: Option<String>,
}

/// What the fetcher tells the service of a download.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct FetchNews {
    pub bytes: u64,
    /// `waiting`, `fetching`, `fetched` or `failed`.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Fragments {
    pub sidecars: Vec<SidecarBytes>,
    /// Where the next request goes on; the client gives it back as it is.
    pub next: String,
    /// Whether there is more now.
    pub more: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Sidecars {
    pub sidecars: Vec<SidecarBytes>,
}

/// The purged versions whose derivatives go.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct DropDerivatives {
    pub versions: Vec<String>,
    /// The keys of the jobs that may still wait for these versions. The
    /// service cannot read which version a job is for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jobs: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct DerivativesDropped {
    pub dropped: u64,
}

/// Sidecars that a device publishes outside a job, such as the previews
/// that the uploading client made itself.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PublishSidecars {
    pub sidecars: Vec<SidecarBytes>,
}

// -- what a request asks in its address, and what is asked before a sign-in ----------

/// The protocol versions, and for a signed-in client also which service this
/// is and how many vaults the account has.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ProtocolInfo {
    pub versions: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vaults: Option<i64>,
}

/// What a client needs before it signs in.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ClientConfig {
    pub versions: Vec<u32>,
    pub issuer: String,
    pub audience: String,
    pub desktop_client_id: Option<String>,
    pub web_sign_in: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct RevisionsQuery {
    pub from: Option<u64>,
    pub limit: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct OffersQuery {
    /// The last job of the page before.
    pub after: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct FragmentQuery {
    /// Where the page begins: `next` of the one before.
    #[serde(default)]
    pub after: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SidecarQuery {
    pub version: String,
    /// Only the sidecars of this output role.
    #[serde(default)]
    pub role: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct EnvelopesQuery {
    pub after: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SegmentQuery {
    pub attempt: String,
    pub object: String,
    pub length: u64,
    pub digest: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ReceiptsQuery {
    pub from: Option<u64>,
    pub limit: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ReadQuery {
    pub version: String,
    /// The provider version of the object, where the target has versions.
    #[serde(default)]
    pub pin: Option<String>,
    /// Which of the targets that hold the object answers, from 0 in the
    /// order in which the service tries them. Without it, the first good one.
    #[serde(default)]
    pub replica: Option<usize>,
}

/// The schema of each protocol version as an OpenAPI document. A version
/// that shipped keeps its file.
pub const SCHEMAS: &[(u32, &str)] = &[(1, include_str!("../schema/v1.json"))];

#[cfg(test)]
mod schema;
