//! The account itself: its state, its vaults, a storage of its own, its data
//! export, and the changes that an administrator makes. These act for the
//! account of the session and for no device.

use serde::{Deserialize, Serialize};

/// How the code of an invitation of an account begins. The secret follows in
/// hex.
pub const ACCOUNT_CODE: &str = "drive-account-";

/// The secret in a code that a person typed or pasted.
pub fn secret_of(code: &str) -> Option<String> {
    let text: String = code.split_whitespace().collect();
    let secret = text.strip_prefix(ACCOUNT_CODE)?.to_ascii_lowercase();
    (secret.len() == 64 && secret.bytes().all(|b| b.is_ascii_hexdigit())).then_some(secret)
}

/// An account at the service.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct AccountInfo {
    /// The service takes several accounts.
    pub hosted: bool,
    /// `none` without storage of its own here, `active`, `suspended` or
    /// `closing`.
    pub state: String,
    pub administrator: bool,
    /// The service keeps a storage that the account names.
    pub storage_offered: bool,
    pub used_bytes: u64,
    /// Absent on a deployment of one owner, where each vault has a quota.
    pub quota_bytes: Option<u64>,
    pub closing: Option<Closing>,
    pub storage: Option<OwnStorage>,
    pub vaults: Vec<AccountVault>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Closing {
    /// Unix seconds.
    pub since: u64,
    /// When the vaults are given up.
    pub after: u64,
    /// `account` or `administrator`.
    pub by: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct AccountVault {
    pub vault_id: String,
    pub shared: bool,
    pub stored_bytes: u64,
    /// The latest visible revision.
    pub head: u64,
    /// Other people who have access.
    pub people: u64,
    /// The furthest copy that a device of the account confirmed through a way
    /// without the service.
    pub independent: Option<IndependentCopy>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct IndependentCopy {
    pub target_id: String,
    /// The copy is at the storage of the account, which a closure leaves.
    pub own: bool,
    pub number: u64,
    pub at: u64,
}

/// The storage of an account as the service uses it. Never a credential.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct OwnStorage {
    pub target_id: String,
    /// `bucket`: nothing counts as saved before it is there. `mirror`: it
    /// follows.
    pub kind: String,
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub prefix: String,
    /// It held everything once. A bucket counts only from then on.
    pub whole: bool,
    /// Visible revisions that it does not cover yet, of all vaults.
    pub lag: u64,
    pub pending_objects: u64,
    pub pending_bytes: u64,
    pub answered_at: Option<u64>,
    pub failing_since: Option<u64>,
    pub problem: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct AcceptAccount {
    pub secret: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CloseAccount {
    /// Every vault that will be lost.
    pub vaults: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SetStorage {
    pub kind: String,
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    #[serde(default)]
    pub prefix: String,
    /// Both, or none to keep those that are there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_key: Option<String>,
}

/// One file of a recovery root.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ExportFile {
    pub key: String,
    pub digest: String,
    /// Known for objects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ExportPage {
    pub files: Vec<ExportFile>,
    /// Where the next page begins; none after the last.
    pub next: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ExportQuery {
    #[serde(default)]
    pub after: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct FileQuery {
    /// Nobody is told what a request lacks before the sign-in.
    #[serde(default)]
    pub key: String,
}

/// The invitation of an account. The page that makes it keeps the secret.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct InviteAccount {
    pub secret_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_bytes: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct AccountInvited {
    pub invitation_id: String,
    pub expires_at: u64,
}

/// What an administrator changes, with what the change needs.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", default)]
pub struct ChangeAccount {
    /// For `quota`; none gives the quota of the configuration.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quota_bytes: Option<u64>,
    /// For `close`: every vault that will be lost.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub vaults: Vec<String>,
}
