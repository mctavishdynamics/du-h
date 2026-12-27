//! The configuration file of the service. Secrets come from separate files
//! that the configuration names.

use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The address that the service listens on, behind the TLS proxy.
    pub listen: String,
    /// The PostgreSQL connection string, or the file that holds it.
    pub database: Secret,
    pub identity: Identity,
    /// The storage targets. The first is the primary; every target that is
    /// not a replica is a recovery root of publication.
    pub targets: Vec<Target>,
    /// How many storages keep each object, and whether that is all of them.
    #[serde(default)]
    pub placement: Placement,
    #[serde(default)]
    pub limits: Limits,
    /// The browser client that the service delivers, when it does.
    #[serde(default)]
    pub web: Option<Web>,
    /// Where the service tells the owner that something needs attention.
    #[serde(default)]
    pub alerts: Option<Alerts>,
    /// Numbers for a monitoring of the operator. Off without this table.
    #[serde(default)]
    pub metrics: Option<Metrics>,
    /// Several accounts with storage of their own. Without this table the
    /// deployment has one owner.
    #[serde(default)]
    pub accounts: Option<Accounts>,
    /// The program that converts one video at a time for a person who allows
    /// it. Without this table no program of the server ever gets a key.
    #[serde(default)]
    pub converter: Option<Converter>,
    /// The program that downloads links from the web for people. Without this
    /// table the server connects to nothing that a person names.
    #[serde(default)]
    pub fetcher: Option<Fetcher>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fetcher {
    /// Its address inside the deployment.
    pub url: String,
    /// After so many seconds without a word of it, a download starts again.
    #[serde(default = "default_silent_seconds")]
    pub silent_seconds: u32,
}

fn default_silent_seconds() -> u32 {
    180
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Converter {
    /// Its address inside the deployment.
    pub url: String,
}

/// A deployment for several accounts.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Accounts {
    /// The subjects of the accounts that open the console. The role gives no
    /// access to a vault.
    #[serde(default)]
    pub administrators: Vec<String>,
    /// What an account may store when its invitation says nothing. Without
    /// it, the quota of a vault.
    #[serde(default)]
    pub quota_bytes: Option<u64>,
    /// How long the code of an invitation works.
    #[serde(default = "default_invitation_days")]
    pub invitation_days: u32,
    /// How long a closure waits before anything is deleted.
    #[serde(default = "default_closure_days")]
    pub closure_days: u32,
    /// Seals the credentials that customers give for storages of their own.
    /// Without it no account can name one.
    #[serde(default)]
    pub storage_key: Option<Secret>,
    /// The storages of customers may be at private addresses and at http
    /// ones. Only for a network where every customer may reach what the
    /// service reaches.
    #[serde(default)]
    pub private_storage: bool,
}

fn default_invitation_days() -> u32 {
    7
}

fn default_closure_days() -> u32 {
    30
}

/// How the name of the storage of a customer begins.
pub const CUSTOMER_PREFIX: &str = "customer-";

/// Where the numbers in the format of Prometheus are.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metrics {
    /// An address of its own, never the one of the service. Nobody who
    /// reaches it is asked who they are.
    #[serde(default = "default_metrics")]
    pub listen: String,
}

fn default_metrics() -> String {
    "127.0.0.1:9464".into()
}

/// Where the objects of a version go. Signed records go to every target.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    /// False: every target holds everything, and each alone restores the
    /// vault. True: each object is at `copies` targets, and a restore needs
    /// all the targets that hold a part.
    #[serde(default)]
    pub spread: bool,
    /// How many targets keep each object.
    #[serde(default)]
    pub copies: Option<usize>,
}

/// Messages to the owner, as a POST with the text as its body and a
/// `Title` header: an ntfy topic, or anything that takes the same.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Alerts {
    /// Whoever knows the address of a topic can read it, so it is a secret.
    pub url: Secret,
    /// Asked for with GET every five minutes while the database and the main
    /// storage work. A service such as healthchecks.io tells the owner when
    /// that stops, which this server cannot do itself.
    #[serde(default)]
    pub heartbeat_url: Option<Secret>,
    /// How long a target may be away before a message.
    #[serde(default = "default_alert_after")]
    pub after_seconds: u64,
    /// Whether the owner hears that the backups of the database are switched
    /// off or stopped. Off only where something else backs it up.
    #[serde(default = "yes")]
    pub database_backup: bool,
}

fn default_alert_after() -> u64 {
    600
}

fn yes() -> bool {
    true
}

/// The assets of the browser client. An owner may host them elsewhere.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Web {
    /// The folder of the built assets.
    pub root: PathBuf,
    /// The address of this deployment as a browser sees it. The identity
    /// provider allows `<public_url>/auth/callback` as a redirect.
    pub public_url: String,
    /// The client identifier of the service at the identity provider.
    pub client_id: String,
    /// The secret of a confidential client; PKCE is used either way.
    #[serde(default)]
    pub client_secret: Option<Secret>,
    /// The scopes that a sign-in asks for.
    #[serde(default = "default_scope")]
    pub scope: String,
}

fn default_scope() -> String {
    "openid".into()
}

/// A secret value: inline for development, or a file for deployment.
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum Secret {
    File { file: PathBuf },
    Inline(String),
}

impl Secret {
    pub fn value(&self) -> Result<String, String> {
        match self {
            Secret::Inline(v) => Ok(v.clone()),
            Secret::File { file } => std::fs::read_to_string(file)
                .map(|s| s.trim().to_string())
                .map_err(|e| format!("cannot read secret file {}: {e}", file.display())),
        }
    }
}

/// The OpenID Connect identity provider that signs account sessions.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub issuer: String,
    pub audience: String,
    /// The client identifier of the desktop: a public client that signs in
    /// through the system browser with PKCE and a loopback redirect. Its
    /// access tokens carry the audience above.
    #[serde(default)]
    pub desktop_client_id: Option<String>,
    /// The JWKS address. Without it, the service reads it from the
    /// discovery document of the issuer.
    #[serde(default)]
    pub jwks_uri: Option<String>,
    /// The one owner account of a self-hosted deployment, as the subject
    /// claim. Without it, the first account that creates a vault owns the
    /// deployment.
    #[serde(default)]
    pub owner_subject: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "kebab-case")]
// A service has a few of them, read once.
#[allow(clippy::large_enum_variant)]
pub enum Target {
    /// A directory on the server.
    ServerLocal {
        id: String,
        root: PathBuf,
        /// An asynchronous replica: never a recovery root of publication.
        #[serde(default)]
        replica: bool,
        #[serde(default)]
        state: TargetState,
        /// What the files and their records may take on this disk.
        #[serde(default)]
        data_bytes: Option<u64>,
        /// What uploads that are not finished may take.
        #[serde(default)]
        staging_bytes: Option<u64>,
        /// What previews may take.
        #[serde(default)]
        cache_bytes: Option<u64>,
    },
    /// A private S3-compatible bucket.
    S3 {
        id: String,
        endpoint: String,
        region: String,
        bucket: String,
        #[serde(default)]
        prefix: String,
        access_key: Secret,
        secret_key: Secret,
        /// Another identity of the provider that may delete. The service
        /// then deletes with it and does everything else with the keys
        /// above, which need no right to delete.
        #[serde(default)]
        delete_access_key: Option<Secret>,
        #[serde(default)]
        delete_secret_key: Option<Secret>,
        /// The provider refuses a write to an existing key, as its
        /// capability report shows.
        #[serde(default)]
        conditional_writes: bool,
        /// An asynchronous replica: never a recovery root of publication.
        #[serde(default)]
        replica: bool,
        /// How much the bucket may hold, for the alert before it is full.
        #[serde(default)]
        capacity_bytes: Option<u64>,
        #[serde(default)]
        state: TargetState,
    },
}

/// The separate rooms on a disk of the server.
#[derive(Clone, Copy, Debug, Default)]
pub struct Quotas {
    pub data: Option<u64>,
    pub staging: Option<u64>,
    pub cache: Option<u64>,
}

/// What a target is used for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TargetState {
    #[default]
    Active,
    /// It keeps what it has and gets nothing new.
    ReadOnly,
    /// It is to go: what it has gets its copies elsewhere first.
    Draining,
    /// It is gone, once the drain was complete.
    Retired,
}

impl TargetState {
    pub fn name(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::ReadOnly => "read-only",
            Self::Draining => "draining",
            Self::Retired => "retired",
        }
    }
}

impl Target {
    pub fn id(&self) -> &str {
        match self {
            Target::ServerLocal { id, .. } | Target::S3 { id, .. } => id,
        }
    }

    pub fn state(&self) -> TargetState {
        match self {
            Target::ServerLocal { state, .. } | Target::S3 { state, .. } => *state,
        }
    }

    pub fn quotas(&self) -> Quotas {
        match self {
            Target::ServerLocal {
                data_bytes,
                staging_bytes,
                cache_bytes,
                ..
            } => Quotas {
                data: *data_bytes,
                staging: *staging_bytes,
                cache: *cache_bytes,
            },
            Target::S3 { .. } => Quotas::default(),
        }
    }

    pub fn capacity(&self) -> Option<u64> {
        match self {
            Target::ServerLocal { .. } => None,
            Target::S3 { capacity_bytes, .. } => *capacity_bytes,
        }
    }

    pub fn replica(&self) -> bool {
        match self {
            Target::ServerLocal { replica, .. } | Target::S3 { replica, .. } => *replica,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Limits {
    /// The bytes that one vault may store.
    pub quota_bytes: u64,
    /// The lifetime of a reservation.
    pub reservation_seconds: u64,
    /// The time without activity after which an upload session expires.
    pub paused_upload_grace_days: u64,
    /// The bytes that the relay buffers at once across all requests.
    pub transfer_budget_bytes: u64,
    /// From this use of a disk on, in percent, the owner is told.
    pub disk_alert_percent: u64,
    /// What stays free on the main storage: new uploads stop before it.
    pub disk_reserve_bytes: u64,
    /// How far a device signature time may be from the service clock.
    pub signature_skew_seconds: u64,
    /// The lifetime of a pairing request.
    pub pairing_seconds: u64,
    /// The pending pairing requests that one vault may have.
    pub pending_pairings: u64,
    /// The time between the submission of a deletion plan and its
    /// execution.
    pub deletion_grace_seconds: u64,
    /// The time after which the objects of a failed staging attempt are
    /// removed.
    pub abandoned_staging_seconds: u64,
    /// The time between two runs of the staging cleanup.
    pub staging_cleanup_seconds: u64,
    /// The lifetime of a job lease; executors renew it during work.
    pub job_lease_seconds: u64,
    /// The time after which the signing keys of the identity provider are
    /// asked for again, so that one it took back stops counting.
    pub identity_keys_seconds: u64,
    /// A web session ends after this time without a request.
    pub web_idle_seconds: u64,
    /// A web session ends at the latest after this time.
    pub web_absolute_seconds: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            quota_bytes: 1 << 40,
            reservation_seconds: 30,
            paused_upload_grace_days: 30,
            transfer_budget_bytes: 1024 * 1024 * 1024,
            disk_alert_percent: 80,
            disk_reserve_bytes: 2 << 30,
            signature_skew_seconds: 300,
            pairing_seconds: 600,
            pending_pairings: 8,
            deletion_grace_seconds: 7 * 86400,
            abandoned_staging_seconds: 30 * 86400,
            staging_cleanup_seconds: 600,
            job_lease_seconds: 60,
            identity_keys_seconds: 600,
            web_idle_seconds: 8 * 3600,
            web_absolute_seconds: 30 * 86400,
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let config: Config =
            toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        if config.targets.is_empty() {
            return Err("the configuration names no storage target".into());
        }
        let port = |a: &str| a.rsplit(':').next().map(str::to_string);
        let metrics = config.metrics.as_ref().map(|m| port(&m.listen));
        if metrics.is_some_and(|p| p == port(&config.listen)) {
            return Err("[metrics] listen needs a port of its own".into());
        }
        if config.targets[0].replica() {
            return Err("the first storage target is the primary and cannot be a replica".into());
        }
        for t in &config.targets {
            if let Target::S3 {
                id,
                delete_access_key,
                delete_secret_key,
                ..
            } = t
            {
                if delete_access_key.is_some() != delete_secret_key.is_some() {
                    return Err(format!(
                        "target {id}: delete_access_key and delete_secret_key belong together"
                    ));
                }
            }
        }
        config.check_placement()?;
        if let Some(a) = &config.accounts {
            // A closure that waits for nothing could not be taken back.
            if a.closure_days == 0 || a.invitation_days == 0 {
                return Err("[accounts] closure_days and invitation_days must be 1 or more".into());
            }
            let key = a.storage_key.as_ref().map(Secret::value).transpose()?;
            if key.is_some_and(|k| k.len() < 32) {
                return Err("[accounts] storage_key needs 32 characters or more".into());
            }
        }
        let mut ids: Vec<&str> = config.targets.iter().map(Target::id).collect();
        ids.sort();
        if let Some(id) = ids.iter().find(|i| i.starts_with(CUSTOMER_PREFIX)) {
            return Err(format!(
                "target {id}: names that begin with {CUSTOMER_PREFIX} belong to the storages of customers"
            ));
        }
        if ids.windows(2).any(|w| w[0] == w[1]) {
            return Err("two storage targets share one identifier".into());
        }
        Ok(config)
    }

    fn check_placement(&self) -> Result<(), String> {
        let p = &self.placement;
        let targets = self.targets.len();
        if p.copies.is_some_and(|c| c == 0 || c > targets) {
            return Err(format!(
                "[placement] copies must be from 1 to the number of targets, {targets}"
            ));
        }
        let active = |t: &&Target| t.state() == TargetState::Active;
        if self.targets.first().is_some_and(|t| !active(&t)) {
            return Err(
                "the first target is the main storage and must be active; write another target first \
                 before this one is drained"
                    .into(),
            );
        }
        if p.spread && p.copies > Some(self.targets.iter().filter(active).count()) {
            return Err("[placement] copies is more than there are active targets".into());
        }
        if p.spread && (p.copies.is_none() || targets < 2) {
            return Err(
                "[placement] spread needs two targets or more, and copies: at how many of them each \
                 object is kept"
                    .into(),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The one example of the configuration, with every setting that it only
    /// mentions switched on, still loads, and names every limit with its
    /// default.
    #[test]
    fn the_example_names_every_setting() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/service.toml.example");
        let text = std::fs::read_to_string(path).unwrap();
        let shown: Config = toml::from_str(&text).unwrap();
        assert!(shown.alerts.is_none());
        let is_setting = |l: &str| {
            l.starts_with('[')
                || l.split_once(" = ").is_some_and(|(name, _)| {
                    name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                })
        };
        let all: String = text
            .lines()
            .map(|l| l.strip_prefix("# ").filter(|l| is_setting(l)).unwrap_or(l))
            .flat_map(|l| [l, "\n"])
            .collect();
        let config: Config = toml::from_str(&all).unwrap();
        assert_eq!(config.targets.len(), 2);
        assert!(config.alerts.unwrap().heartbeat_url.is_some());
        assert!(shown.accounts.is_none());
        let accounts = config.accounts.unwrap();
        assert_eq!((accounts.invitation_days, accounts.closure_days), (7, 30));
        assert!(accounts.storage_key.is_some() && !accounts.private_storage);
        assert_eq!(
            format!("{:?}", config.limits),
            format!("{:?}", Limits::default())
        );
        // The refusal of an unknown setting names all that there are.
        let refusal = toml::from_str::<Limits>("nothing = 1")
            .unwrap_err()
            .to_string();
        let names: Vec<&str> = refusal.split('`').skip(3).step_by(2).collect();
        assert!(names.contains(&"job_lease_seconds"), "{refusal}");
        for name in names {
            assert!(all.contains(&format!("\n{name} = ")), "{name} is missing");
        }
    }
}
