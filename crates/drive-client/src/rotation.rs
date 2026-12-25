//! The replacement of the recovery key. The owner saves and tests a kit with
//! a new key, a signed record pins it, and every key of the retained history
//! is wrapped for it in supplementary envelopes. Until all of that is checked
//! with the new kit alone, both kits open what is new. Then a new access
//! epoch starts without the old recipient, which retires the old kit.
//!
//! Every step can stop and go on later, also on another owner device: what
//! is left to do is always counted from the archive itself.

use std::collections::HashSet;

use drive_archive::archive::Archive;
use drive_archive::crypto::{self, Identity, Recipient};
use drive_archive::encoding::MAX_RECORD_BYTES;
use drive_archive::kit::Kit;
use drive_archive::model::{AuthorityChange, Envelope, KeyEnvelopeRecord, RecipientKind};
use drive_archive::{ArchiveError, Digest, FORMAT_VERSION};

use crate::epochs::secret_text;
use crate::recovery::{open_clean, read_version, round_trip};
use crate::state::RecoveryChange;
use crate::{Result, Session};

/// How much of the retained history the newest recovery key opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Coverage {
    pub epoch: u64,
    /// Version keys and catalog keys that it opens.
    pub covered: u64,
    pub outstanding: u64,
}

/// A key that the newest recovery recipient does not open yet.
struct Owed {
    owner: Digest,
    /// The access epoch of a catalog key, or none for a version key.
    epoch: Option<u64>,
}

impl Session {
    /// What the apps show of the recovery keys: the pinned epochs, how much
    /// the newest one covers, and a change that this device began.
    pub fn recovery_overview(&self) -> Result<serde_json::Value> {
        let c = self.recovery_coverage()?;
        let used: Vec<u64> = self.recovery.iter().map(|r| r.0).collect();
        let pins = self.history.head().map(|h| &h.state.recovery_pins);
        let step = match &self.state.recovery_change {
            Some(p) if self.overtaken(p) => "replaced",
            Some(p) if self.pin_of(p.epoch).is_some() => "cover",
            Some(p) if p.tested => "cover",
            Some(_) => "test",
            // Begun on another device: it goes on here with the new kit.
            None if used.len() > 1 => "cover",
            None => "none",
        };
        Ok(serde_json::json!({
            "epochs": pins.into_iter().flat_map(|p| p.keys()).map(|e| serde_json::json!({
                "epoch": e, "inUse": used.contains(e),
            })).collect::<Vec<_>>(),
            "newest": c.epoch,
            "covered": c.covered,
            "outstanding": c.outstanding,
            "step": step,
            "needsKit": step == "cover" && self.state.recovery_change.is_none(),
        }))
    }

    fn owner_only(&self) -> Result<()> {
        if self.keys.owner.is_none() {
            return Err(ArchiveError::auth(
                "only a device with full access replaces the recovery key",
            ));
        }
        if self.own_person().is_some() {
            return Err(ArchiveError::auth(
                "only the owner of the folder replaces its recovery key",
            ));
        }
        Ok(())
    }

    fn pin_of(&self, epoch: u64) -> Option<&String> {
        self.history
            .head()
            .and_then(|h| h.state.recovery_pins.get(&epoch))
    }

    /// Whether another recovery key took the place of the one of this change:
    /// its number went to another key, or a later one was pinned.
    fn overtaken(&self, change: &RecoveryChange) -> bool {
        let own = Identity::parse(&change.identity).map(|i| i.recipient().text());
        let last = self
            .history
            .head()
            .and_then(|h| h.state.recovery_pins.last_key_value());
        last.is_some_and(|(n, _)| *n > change.epoch)
            || self
                .pin_of(change.epoch)
                .is_some_and(|p| Some(p) != own.as_ref().ok())
    }

    fn change_kit(&self, change: &RecoveryChange, locations: Vec<String>) -> Result<Kit> {
        Ok(Kit {
            vault_id: self.state.vault(),
            trust_anchor: self.trust_anchor()?,
            recovery_epoch: change.epoch,
            recovery_identity: Identity::parse(&change.identity)?,
            archive_formats: vec![FORMAT_VERSION as u64],
            location_hints: locations,
            created_at: change.created_at,
            bootstrap: Some(self.archive.bootstrap_record.clone()),
        })
    }

    /// Makes a new recovery key and returns its kit, or the kit of the
    /// change that already began. Nothing in the vault changes yet, and the
    /// caller saves the device state, which holds the key until the end.
    pub fn begin_recovery_change(&mut self, locations: Vec<String>) -> Result<Kit> {
        self.owner_only()?;
        if (self.state.recovery_change.as_ref()).is_some_and(|c| self.overtaken(c)) {
            self.state.recovery_change = None;
        }
        if self.state.recovery_change.is_none() {
            let last = self
                .history
                .head()
                .and_then(|h| h.state.recovery_pins.keys().last().copied())
                .unwrap_or(0);
            self.state.recovery_change = Some(RecoveryChange {
                epoch: last
                    .checked_add(1)
                    .ok_or_else(|| ArchiveError::invalid("no further recovery epoch"))?,
                identity: secret_text(&Identity::generate()),
                created_at: (self.clock)(),
                tested: false,
            });
        }
        let change = self.state.recovery_change.as_ref().expect("begun");
        self.change_kit(change, locations)
    }

    /// Checks the new kit as the owner reopened it from where it was saved.
    pub fn test_recovery_kit(&mut self, kit: &Kit) -> Result<()> {
        let anchor = self.trust_anchor()?;
        let vault = self.state.vault();
        let change = self
            .state
            .recovery_change
            .as_mut()
            .ok_or_else(|| ArchiveError::invalid("no new recovery key was made"))?;
        let recipient = Identity::parse(&change.identity)?.recipient();
        let other = ArchiveError::wrong_key("this is not the new kit; open the file just saved");
        if kit.vault_id != vault || kit.trust_anchor != anchor || kit.recovery_epoch != change.epoch
        {
            return Err(other);
        }
        let challenge = drive_archive::Id::random();
        let sealed = crypto::seal(&challenge.0, &[&recipient]);
        match crypto::open(&sealed, &[&kit.recovery_identity], 64) {
            Ok(opened) if opened.as_slice() == challenge.0 => {}
            _ => return Err(other),
        }
        change.tested = true;
        Ok(())
    }

    /// Gives up a change that did not reach the vault yet.
    pub fn cancel_recovery_change(&mut self) -> Result<()> {
        if let Some(c) = &self.state.recovery_change {
            if self.pin_of(c.epoch).is_some() && !self.overtaken(c) {
                return Err(ArchiveError::invalid(
                    "the new recovery key is in use already; finish the change, or replace the key again",
                ));
            }
        }
        self.state.recovery_change = None;
        Ok(())
    }

    fn whole_archive(&self, fresh: bool) -> Result<Archive> {
        Archive::load_after(
            vec![self.store.recovery_source(fresh)?],
            self.state.vault(),
            &self.trust_anchor()?,
            Some(&self.archive),
        )
        .map_err(|f| f.error)
    }

    /// Whether an owner device signed a key envelope. What any other device
    /// put there covers nothing.
    fn by_owner(&self, e: &KeyEnvelopeRecord, key: &[u8; 32]) -> bool {
        self.history
            .head()
            .into_iter()
            .flat_map(|h| h.state.grants.values())
            .any(|g| g.owns(e.signer_device, key))
    }

    /// What the newest recovery key does not open, and the count. An envelope
    /// counts when an owner device made it, or with the kit at hand when it
    /// holds the right key.
    fn owed(&self, fresh: bool, kit: Option<&Kit>) -> Result<(Coverage, Vec<Owed>)> {
        let (target, _) = self
            .recovery
            .last()
            .ok_or_else(|| ArchiveError::invalid("no recovery recipient is pinned"))?;
        let archive = self.whole_archive(fresh)?;
        let to = |e: &Envelope| {
            e.recipient_kind == RecipientKind::Recovery && e.recipient_epoch == *target
        };
        let catalogs = self.catalog_identities();
        let right = |owner: &Digest, e: &Envelope| {
            let Some(kit) = kit else { return true };
            let Ok(key) = e.unwrap(&kit.recovery_identity) else {
                return false;
            };
            if let Some(m) = archive.manifests.get(owner) {
                return crypto::open(&m.manifest.secret, &[&key], MAX_RECORD_BYTES).is_ok();
            }
            let epoch = archive
                .revisions
                .get(owner)
                .map(|r| r.revision.access_epoch);
            catalogs
                .iter()
                .any(|(n, k)| Some(*n) == epoch && k.recipient().text() == key.recipient().text())
        };
        let extra: HashSet<Digest> = archive
            .envelopes
            .iter()
            .zip(&archive.envelope_signers)
            .filter(|(e, key)| to(&e.envelope) && self.by_owner(e, key))
            .filter(|(e, _)| right(&e.owner_digest, &e.envelope))
            .map(|(e, _)| e.owner_digest)
            .collect();
        let mut total = 0;
        let mut owed = Vec::new();
        let mut epochs = HashSet::new();
        for &i in &self.history.chain {
            let digest = self.history.nodes[i].digest;
            let r = &self.archive.revisions[&digest].revision;
            if !epochs.insert(r.access_epoch) {
                continue;
            }
            total += 1;
            let inside = r
                .catalog_keys
                .iter()
                .filter(|k| k.access_epoch == r.access_epoch && to(&k.envelope))
                .any(|k| right(&digest, &k.envelope));
            if !inside && !extra.contains(&digest) {
                owed.push(Owed {
                    owner: digest,
                    epoch: Some(r.access_epoch),
                });
            }
        }
        let mut seen = HashSet::new();
        for v in self.catalog.nodes.values().flat_map(|n| &n.versions) {
            if v.purged || !seen.insert(v.manifest_digest) {
                continue;
            }
            total += 1;
            let inside = self
                .archive
                .manifests
                .get(&v.manifest_digest)
                .is_some_and(|m| {
                    let mut all = m.manifest.key_envelopes.iter().filter(|e| to(e));
                    all.any(|e| right(&v.manifest_digest, e))
                });
            if !inside && !extra.contains(&v.manifest_digest) {
                owed.push(Owed {
                    owner: v.manifest_digest,
                    epoch: None,
                });
            }
        }
        let outstanding = owed.len() as u64;
        let coverage = Coverage {
            epoch: *target,
            covered: total - outstanding,
            outstanding,
        };
        Ok((coverage, owed))
    }

    pub fn recovery_coverage(&self) -> Result<Coverage> {
        Ok(self.owed(false, None)?.0)
    }

    /// Goes on with a change: pins the tested new key if that is not done,
    /// then wraps up to `limit` keys for it. Without a change on this device
    /// it covers what the newest key does not open yet.
    pub fn continue_recovery_change(&mut self, limit: usize) -> Result<Coverage> {
        self.owner_only()?;
        if let Some(c) = self.state.recovery_change.clone() {
            let recipient = Identity::parse(&c.identity)?.recipient().text();
            if self.overtaken(&c) {
                return Err(replaced());
            }
            match self.pin_of(c.epoch) {
                Some(_) => {}
                None if !c.tested => {
                    return Err(ArchiveError::invalid(
                        "save the new kit and open the saved file first",
                    ))
                }
                None => {
                    self.commit_authority(vec![AuthorityChange::RecoveryPin {
                        vault_id: self.state.vault(),
                        recovery_epoch: c.epoch,
                        recipient,
                    }])?;
                }
            }
        }
        let (coverage, owed) = self.owed(false, None)?;
        self.cover(coverage, owed.iter().take(limit))
    }

    /// Wraps keys for the newest recovery key.
    fn cover<'a>(
        &self,
        mut coverage: Coverage,
        owed: impl Iterator<Item = &'a Owed>,
    ) -> Result<Coverage> {
        let recipient = Recipient::parse(&self.recovery.last().expect("counted").1)?;
        let keyring = self.device_keyring();
        for o in owed {
            let key = match o.epoch {
                Some(n) => self
                    .catalog_identities()
                    .into_iter()
                    .find(|(e, _)| *e == n)
                    .map(|(_, k)| k.clone_identity())
                    .ok_or_else(|| ArchiveError::wrong_key("this device lacks a catalog key"))?,
                None => {
                    let m = self.archive.manifests.get(&o.owner).ok_or_else(|| {
                        ArchiveError::missing(format!("manifest {} is missing", o.owner.short()))
                    })?;
                    self.archive.version_key(m, &keyring)?
                }
            };
            let record = KeyEnvelopeRecord {
                vault_id: self.state.vault(),
                owner_digest: o.owner,
                envelope: Envelope::wrap(&key, RecipientKind::Recovery, coverage.epoch, &recipient),
                signer_device: self.state.device(),
            };
            self.store
                .publish_record(self.state.vault(), &record.seal(&self.keys.device))?;
            coverage.covered += 1;
            coverage.outstanding -= 1;
        }
        Ok(coverage)
    }

    /// Restores the whole vault with the new kit alone, and only then
    /// retires the old key: from this revision on nothing is wrapped for it.
    /// `kit` is needed only on a device that did not begin the change.
    pub fn finish_recovery_change(&mut self, kit: Option<Kit>) -> Result<()> {
        self.owner_only()?;
        if (self.state.recovery_change.as_ref()).is_some_and(|c| self.overtaken(c)) {
            return Err(replaced());
        }
        let kit = match (&self.state.recovery_change, kit) {
            (Some(c), _) => self.change_kit(c, Vec::new())?,
            (None, Some(k)) => k,
            (None, None) => return Err(ArchiveError::invalid("open the new recovery kit first")),
        };
        let recipient = kit.recovery_identity.recipient().text();
        self.ensure_probe()?;
        let mut attempt = 0;
        loop {
            let newest = self.recovery.last().cloned();
            if newest != Some((kit.recovery_epoch, recipient.clone())) {
                return Err(ArchiveError::wrong_key(
                    "this kit is not the newest one of the vault",
                ));
            }
            // An earlier attempt can have arrived although its answer did not.
            if self.recovery.len() == 1 {
                break;
            }
            let coverage = self.owed(true, None)?.0;
            if coverage.outstanding > 0 {
                return Err(ArchiveError::invalid(format!(
                    "{} keys are not covered by the new recovery key yet",
                    coverage.outstanding
                )));
            }
            // An envelope can hold a wrong key. Those are made again.
            let (coverage, wrong) = self.owed(true, Some(&kit))?;
            self.cover(coverage, wrong.iter())?;
            self.prove_kit(&kit)?;
            let only = [(kit.recovery_epoch, recipient.clone())];
            match self.start_epoch(Vec::new(), &only, false) {
                Ok(_) => break,
                Err(e) => {
                    attempt += 1;
                    if attempt > 3 || crate::store::is_pending(&e) || self.reload().is_err() {
                        return Err(e);
                    }
                    if self.recovery.len() > 1 && !e.message.contains("staleHead") {
                        return Err(e);
                    }
                }
            }
        }
        round_trip(
            copy(&kit),
            vec![self.store.recovery_source(true)?],
            &Session::probe_path(),
            &self.probe_bytes(),
        )?;
        self.state.recovery_change = None;
        self.state.kit_opened(false);
        Ok(())
    }

    /// Opens every retained version with a kit alone, and reads the probe.
    fn prove_kit(&self, kit: &Kit) -> Result<()> {
        let r = open_clean(copy(kit), vec![self.store.recovery_source(true)?])
            .map_err(|e| e.context("the new kit does not restore the vault"))?;
        for v in r.catalog.nodes.values().flat_map(|n| &n.versions) {
            if v.purged {
                continue;
            }
            let m = r
                .archive
                .manifest(&v.manifest_digest, &r.history, v.revision)?;
            let key = r.archive.version_key(m, &r.keyring)?;
            m.manifest.open_secret(&key)?;
        }
        let probe = r
            .catalog
            .lookup(&Session::probe_path())
            .and_then(|id| r.catalog.nodes[&id].current_version())
            .ok_or_else(|| ArchiveError::missing("the new kit does not show the probe"))?;
        if read_version(&r, probe)? != self.probe_bytes() {
            return Err(ArchiveError::invalid("the new kit read another probe"));
        }
        Ok(())
    }
}

fn replaced() -> ArchiveError {
    ArchiveError::invalid(
        "another device with full access replaced the recovery key meanwhile; its new kit counts, and the one made here opens nothing, so destroy it",
    )
}

fn copy(kit: &Kit) -> Kit {
    Kit {
        vault_id: kit.vault_id,
        trust_anchor: kit.trust_anchor,
        recovery_epoch: kit.recovery_epoch,
        recovery_identity: kit.recovery_identity.clone_identity(),
        archive_formats: kit.archive_formats.clone(),
        location_hints: kit.location_hints.clone(),
        created_at: kit.created_at,
        bootstrap: kit.bootstrap.clone(),
    }
}
