//! Where an old vault is and how it opens, for its import into a new one and
//! for its restore into a folder.

use std::path::PathBuf;
use std::time::Duration;

use age::secrecy::SecretString;
use drive_archive::kit::Kit;
use drive_archive::recover::{self, Finding, Findings, Opened};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::daemon::read_kit;
use crate::keystore::AccessPath;

pub(crate) const NEEDS_KEYS: &str =
    "the credentials of the bucket are not kept on this computer; give them again";

/// What a person gave to reach an old vault. The passphrase of the kit is
/// not part of it.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Place {
    pub kit: PathBuf,
    pub protected: bool,
    pub sources: Vec<AccessPath>,
    pub branch: Option<String>,
    /// The credentials were not written to the disk with the rest.
    #[serde(default)]
    keys_left_out: bool,
}

/// The sources of a request, or none when it names none.
fn sources_of(req: &Value) -> Result<Option<Vec<AccessPath>>, String> {
    let Some(list) = req["sources"].as_array().filter(|l| !l.is_empty()) else {
        return Ok(None);
    };
    let one = |v: &Value| {
        let text = |k: &str| v[k].as_str().map(str::to_string);
        Ok(AccessPath {
            source: text("source").ok_or("a source needs its place")?,
            endpoint: text("endpoint"),
            region: text("region"),
            virtual_hosted: v["virtualHosted"] == true,
            access_key: text("accessKey"),
            secret_key: text("secretKey"),
            target_id: None,
        })
    };
    list.iter()
        .map(one)
        .collect::<Result<Vec<_>, String>>()
        .map(Some)
}

impl Place {
    /// Reads `{kit, sources, branch}` and tries the kit.
    pub fn of(req: &Value, passphrase: Option<SecretString>) -> Result<(Self, Kit), String> {
        let kit = PathBuf::from(req["kit"].as_str().ok_or("the request needs kit")?);
        let sources = sources_of(req)?.ok_or("name the storage of the old vault")?;
        let (opened, protected) = read_kit(&kit, passphrase)?;
        let place = Self {
            kit,
            protected,
            sources,
            branch: req["branch"].as_str().map(str::to_string),
            keys_left_out: false,
        };
        Ok((place, opened))
    }

    /// Takes other sources or another branch from a request, and tells
    /// whether there was one.
    pub fn change(&mut self, req: &Value) -> Result<bool, String> {
        let sources = sources_of(req)?;
        let branch = req["branch"].as_str();
        let changed = sources.is_some() || branch.is_some();
        if let Some(s) = sources {
            self.sources = s;
            self.keys_left_out = false;
        }
        if let Some(b) = branch {
            self.branch = Some(b.into());
        }
        Ok(changed)
    }

    /// The places as an answer names them, without any credentials.
    pub fn shown(&self) -> Value {
        let one = |s: &AccessPath| {
            json!({ "source": s.source, "endpoint": s.endpoint, "region": s.region,
                    "virtualHosted": s.virtual_hosted })
        };
        self.sources.iter().map(one).collect()
    }

    pub fn needs_keys(&self) -> bool {
        self.keys_left_out
    }

    /// The same without any secret, for a file that nothing seals.
    pub fn without_keys(&self) -> Self {
        let mut p = self.clone();
        for s in &mut p.sources {
            p.keys_left_out |= s.secret_key.take().is_some();
            s.access_key = None;
        }
        p
    }

    /// The state in which a job stands after a restart, with the reason.
    pub fn after_restart(&self) -> (&'static str, &'static str) {
        if self.needs_keys() {
            ("needsKeys", NEEDS_KEYS)
        } else if self.protected {
            ("needsPassphrase", crate::daemon::KIT_PROTECTED)
        } else {
            ("reading", "")
        }
    }

    /// Opens and verifies the vault, as the recovery reader does.
    pub fn open(
        &self,
        passphrase: Option<SecretString>,
        checkpoint: Option<&[u8]>,
        patience: Duration,
    ) -> Result<Opened, Closed> {
        let (kit, _) = read_kit(&self.kit, passphrase).map_err(Closed::Kit)?;
        let sources = self
            .sources
            .iter()
            .map(|p| crate::access::open_source_for(p, patience))
            .collect::<Result<Vec<_>, _>>();
        let sources = sources.map_err(|why| {
            let mut f = Findings::default();
            f.add(Finding::InsufficientAccess, why);
            Closed::Vault(f)
        })?;
        let options = recover::Options {
            branch: self.branch.clone(),
            checkpoint,
            ..Default::default()
        };
        recover::open(kit, sources, &options).map_err(Closed::Vault)
    }
}

/// Why an old vault did not open.
pub(crate) enum Closed {
    Kit(String),
    Vault(Findings),
}

pub(crate) fn reasons(f: &Findings) -> Vec<String> {
    f.items.iter().map(|(_, why)| why.clone()).collect()
}

/// The storage did not answer; it says nothing about the vault.
pub(crate) fn is_away(f: &Findings) -> bool {
    let away = |k: &Finding| matches!(k, Finding::InsufficientAccess);
    f.items.iter().any(|(k, _)| away(k))
}
