//! Vault creation and the session of one device: the verified history and
//! catalog that it sees, and the catalog changes that it signs.

use std::collections::HashMap;
use std::sync::Arc;

use drive_archive::archive::Archive;
use drive_archive::catalog::{Catalog, NodeKind};
use drive_archive::crypto::{Identity, SigningKey};
use drive_archive::history::{BranchSelector, History};
use drive_archive::kit::Kit;
use drive_archive::model::{
    caps, AuthorityChange, Bootstrap, CatalogKeyEnvelope, Continuation, Envelope, Grant, OpKind,
    Operation, RecipientKind, Revision, RevisionBody, SignedAuthority, StorageRoot, FLAG_SYSTEM,
};
use drive_archive::{crypto, names, ArchiveError, Digest, ErrorKind, Id, FORMAT_VERSION};

use crate::epoch;
use crate::state::{DeviceState, EpochKeys, Keys, RecoveryStatus};
use crate::store::{DeviceEnvelope, Reservation, Store};
use crate::{Clock, Result, PROBE_NAME, SYSTEM_FOLDER_NAME};

/// What vault creation returns.
pub struct Created {
    pub state: DeviceState,
    pub kit: Kit,
}

/// Creates a vault in a store: generates every key on this client, signs
/// the bootstrap and the first revision, and returns the kit. The kit is
/// not yet exported; the caller writes it where the owner chooses.
pub fn create_vault(store: &dyn Store, device_label: &str, clock: Clock) -> Result<Created> {
    let vault_id = Id::random();
    let owner = SigningKey::generate();
    let device = SigningKey::generate();
    let device_unwrap = Identity::generate();
    let recovery = Identity::generate();
    let scope_access = Identity::generate();
    let catalog = Identity::generate();
    let scope_id = Id::random();
    let device_id = Id::random();
    let grant_id = Id::random();
    let root = Id::random();
    let system = Id::random();
    let first_revision = Id::random();
    let first_operation = Id::random();
    let created_at = clock();
    let recovery_epoch = 1;
    let access_epoch = 1;

    let bootstrap = Bootstrap {
        vault_id,
        trust_anchor: owner.public(),
        recovery_recipient: recovery.recipient().text(),
        recovery_epoch,
        archive_format: FORMAT_VERSION as u64,
        first_revision_id: first_revision,
        name_key_version: names::NAME_KEY_VERSION.into(),
        created_at,
    };
    let bootstrap_bytes = bootstrap.seal(&owner);
    let bootstrap_digest = Digest::of(&bootstrap_bytes);

    let label = crypto::seal(device_label.as_bytes(), &[&catalog.recipient()]);
    let grant = Grant {
        vault_id,
        grant_id,
        device_id,
        device_signing_key: device.public(),
        device_unwrap_recipient: device_unwrap.recipient().text(),
        scope_id,
        capabilities: caps::ALL,
        access_epoch,
        expiry_revision: 0,
        expiry_time: 0,
        label,
    };
    let authority = vec![
        SignedAuthority::sign(AuthorityChange::Grant(grant), &owner),
        SignedAuthority::sign(
            AuthorityChange::RecoveryPin {
                vault_id,
                recovery_epoch,
                recipient: recovery.recipient().text(),
            },
            &owner,
        ),
    ];
    let catalog_keys = vec![
        CatalogKeyEnvelope {
            scope_id,
            access_epoch,
            envelope: Envelope::wrap(
                &catalog,
                RecipientKind::Recovery,
                recovery_epoch,
                &recovery.recipient(),
            ),
        },
        CatalogKeyEnvelope {
            scope_id,
            access_epoch,
            envelope: Envelope::wrap(
                &catalog,
                RecipientKind::ScopeAccess,
                access_epoch,
                &scope_access.recipient(),
            ),
        },
    ];
    let mut root_op = Operation::new(OpKind::CreateRoot, root);
    root_op.mtime_ns = Some(created_at as i64 * 1_000_000_000);
    let mut system_op = Operation::new(OpKind::CreateFolder, system);
    system_op.parent_id = Some(root);
    system_op.name = Some(SYSTEM_FOLDER_NAME.as_bytes().to_vec());
    system_op.flags = FLAG_SYSTEM;
    let body = RevisionBody {
        operations: vec![root_op, system_op],
        storage_roots: vec![StorageRoot {
            target_id: Id::random(),
            kind: store.kind().into(),
            location_hint: store.location(),
        }],
    };
    let revision = Revision {
        vault_id,
        revision_id: first_revision,
        number: 1,
        predecessor: bootstrap_digest,
        operation_ids: vec![first_operation],
        reservation_id: Id::ZERO,
        signer_device: device_id,
        scope_id,
        access_epoch,
        recovery_epoch,
        manifest_digests: Vec::new(),
        authority,
        catalog_keys,
        continuation: None,
        created_at,
        body: crypto::seal(&body.encode(), &[&catalog.recipient()]),
    };
    let revision_bytes = revision.seal(&device);
    let revision_digest = Digest::of(&revision_bytes);

    store.create_vault(
        vault_id,
        &bootstrap_bytes,
        &revision_bytes,
        first_operation,
        (device_id, &device),
    )?;

    let state = DeviceState {
        vault_id: vault_id.hex(),
        device_id: device_id.hex(),
        device_label: device_label.into(),
        grant_id: grant_id.hex(),
        scope_id: scope_id.hex(),
        root_node: root.hex(),
        system_folder: system.hex(),
        access_epoch,
        recovery_epoch,
        recovery_recipient: recovery.recipient().text(),
        trust_anchor: hex::encode(owner.public()),
        owner_seed: hex::encode(*owner.seed()),
        device_seed: hex::encode(*device.seed()),
        device_unwrap: age::secrecy::ExposeSecret::expose_secret(&device_unwrap.secret())
            .to_string(),
        scope_access: age::secrecy::ExposeSecret::expose_secret(&scope_access.secret()).to_string(),
        catalog_key: age::secrecy::ExposeSecret::expose_secret(&catalog.secret()).to_string(),
        last_head_number: 1,
        last_head_digest: revision_digest.hex(),
        last_verified_at: created_at,
        status: RecoveryStatus::Created,
        probe_node: None,
        earlier_keys: Vec::new(),
    };
    let kit = Kit {
        vault_id,
        trust_anchor: owner.public(),
        recovery_epoch,
        recovery_identity: recovery,
        archive_formats: vec![FORMAT_VERSION as u64],
        location_hints: vec![store.location()],
        created_at,
    };
    Ok(Created { state, kit })
}

/// Whether the verified history revokes every grant that a device had.
fn removed(history: &History, device: Id) -> bool {
    let Some(head) = history.head() else {
        return false;
    };
    let mut own = head
        .state
        .grants
        .values()
        .filter(|g| g.grant.device_id == device)
        .peekable();
    own.peek().is_some() && own.all(|g| g.revoked_at.is_some())
}

fn removed_error() -> ArchiveError {
    ArchiveError::new(
        ErrorKind::Removed,
        "an owner device removed this device from the vault",
    )
}

/// A staged version: its manifest is in the store, and a revision that
/// binds its digest will commit it.
#[derive(Clone, Debug)]
pub struct StagedVersion {
    pub version_id: Id,
    pub manifest_digest: Digest,
}

/// An open vault: the verified history and catalog that this device sees.
pub struct Session {
    pub store: Arc<dyn Store>,
    pub clock: Clock,
    pub state: DeviceState,
    pub keys: Keys,
    pub archive: Archive,
    pub history: History,
    pub catalog: Catalog,
    /// Upload parameters. Production uses the format defaults.
    pub segment_bytes: usize,
    pub window_bytes: u64,
}

impl Session {
    /// Opens the vault and verifies every revision from the last verified
    /// head to the head in the store.
    pub fn open(store: Arc<dyn Store>, state: DeviceState, clock: Clock) -> Result<Self> {
        Self::open_after(store, state, clock, None)
    }

    /// Opens as [`Session::open`] does. What the session `before` verified
    /// and replayed is not done again; every rule is still checked.
    fn open_after(
        store: Arc<dyn Store>,
        mut state: DeviceState,
        clock: Clock,
        before: Option<&Session>,
    ) -> Result<Self> {
        let mut keys = state.keys()?;
        let trust_anchor: [u8; 32] = hex::decode(&state.trust_anchor)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| ArchiveError::malformed("state trust anchor"))?;
        let source = match store.source() {
            Ok(s) => s,
            // The service can refuse a removed device. Its word alone proves
            // nothing, so the refusal stands unless the history confirms it.
            Err(e) if e.kind == ErrorKind::Authentication => {
                let proof = store
                    .history(state.vault())
                    .ok()
                    .flatten()
                    .and_then(|s| Archive::load(vec![s], state.vault(), &trust_anchor).ok());
                let gone = proof.is_some_and(|a| {
                    let h = a.history(&BranchSelector::None);
                    !h.unresolved_fork && removed(&h, state.device())
                });
                return Err(if gone { removed_error() } else { e });
            }
            Err(e) => return Err(e),
        };
        let archive = Archive::load_after(
            vec![source],
            state.vault(),
            &trust_anchor,
            before.map(|b| &b.archive),
        )
        .map_err(|f| f.error)?;
        let history = archive.history(&BranchSelector::None);
        if history.unresolved_fork {
            return Err(ArchiveError::invalid(
                "the history of this vault forks; writing stops until an owner resolves the fork with a continuation",
            ));
        }
        let head = history
            .head()
            .ok_or_else(|| ArchiveError::invalid("no revision of this vault verifies"))?;
        // A smaller head, or one that does not extend the last verified
        // head, is an error and never a state to fall back to.
        let extends = history
            .chain
            .iter()
            .map(|&i| &history.nodes[i])
            .any(|n| n.number == state.last_head_number && n.digest == state.head_digest());
        if head.number < state.last_head_number || !extends {
            return Err(ArchiveError::invalid(format!(
                "security warning: the store shows revision {} but this device verified revision {} at {}; the history was rolled back or replaced, and writing stops",
                head.number,
                state.last_head_number,
                drive_archive::kit::format_time(state.last_verified_at)
            )));
        }
        // Only the signed history removes a device, never the word of a
        // service.
        if removed(&history, state.device()) {
            return Err(removed_error());
        }
        if epoch::follow(
            store.as_ref(),
            &mut state,
            &keys.device_unwrap,
            &archive,
            &history,
        )? {
            keys = state.keys()?;
        }
        let keyring = epoch::keyring(state.scope(), state.access_epoch, &keys);
        let (catalog, stop) = match before {
            Some(b) => archive.catalog_after(&history, &keyring, &b.catalog, &b.head().1),
            None => archive.catalog(&history, &keyring, None),
        };
        if let Some(stop) = stop {
            return Err(stop.error.context(format!("revision {}", stop.revision)));
        }
        let mut session = Session {
            store,
            clock,
            state,
            keys,
            archive,
            history,
            catalog,
            segment_bytes: crypto::MAX_SEGMENT_PLAINTEXT,
            window_bytes: 1024 * 1024,
        };
        session.remember_head();
        Ok(session)
    }

    fn remember_head(&mut self) {
        if let Some(head) = self.history.head() {
            self.state.last_head_number = head.number;
            self.state.last_head_digest = head.digest.hex();
            self.state.last_verified_at = (self.clock)();
        }
    }

    pub fn head(&self) -> (u64, Digest) {
        let h = self.history.head().expect("open session has a head");
        (h.number, h.digest)
    }

    /// Finds a live node by its vault path.
    pub fn resolve(&self, path: &str) -> Result<Id> {
        self.catalog
            .lookup(path)
            .filter(|id| !self.catalog.in_trash(*id))
            .ok_or_else(|| ArchiveError::missing(format!("{path} is not in the vault")))
    }

    /// Finds a node in trash by its original path or by its identifier.
    pub fn resolve_trashed(&self, what: &str) -> Result<Id> {
        if let Ok(id) = Id::parse_hex(what) {
            if self
                .catalog
                .nodes
                .get(&id)
                .is_some_and(|n| n.trashed.is_some())
            {
                return Ok(id);
            }
        }
        let (parent_path, name) = split_path(what)?;
        let parent = self.catalog.lookup(parent_path);
        self.catalog
            .nodes
            .values()
            .find(|n| {
                n.trashed
                    .as_ref()
                    .is_some_and(|t| Some(t.original_parent) == parent)
                    && n.name == name.as_bytes()
                    && !n.purged
            })
            .map(|n| n.id)
            .ok_or_else(|| ArchiveError::missing(format!("{what} is not in trash")))
    }

    /// Checks a new name against the live siblings in `parent`. Names whose
    /// collision keys are equal are a collision, except for `allowed`
    /// siblings that the same upload brings from one source folder.
    pub fn check_name(
        &self,
        parent: Id,
        name: &[u8],
        ignore: Option<Id>,
        allowed: &[Vec<u8>],
    ) -> Result<()> {
        let text = names::validate(name)?;
        let key = names::collision_key(text);
        for sibling in self.catalog.children(parent) {
            if Some(sibling.id) == ignore || sibling.purged || self.catalog.in_trash(sibling.id) {
                continue;
            }
            if sibling.name == name {
                return Err(ArchiveError::invalid(format!(
                    "a sibling named {text} already exists"
                )));
            }
            if names::collision_key(&sibling.name_text()) == key && !allowed.contains(&sibling.name)
            {
                return Err(ArchiveError::invalid(format!(
                    "name collision: {text} and {} look or fold alike; choose another name",
                    sibling.name_text()
                )));
            }
        }
        Ok(())
    }

    /// Signs and writes one revision on the current head.
    pub fn commit(&mut self, operations: Vec<Operation>, staged: &[StagedVersion]) -> Result<u64> {
        let (number, digest) = self.head();
        self.commit_on(number, digest, operations, staged, None)
    }

    /// Signs and writes one revision on any predecessor. Fixtures use it to
    /// make forks; normal writes use [`Session::commit`].
    pub fn commit_on(
        &mut self,
        predecessor_number: u64,
        predecessor: Digest,
        operations: Vec<Operation>,
        staged: &[StagedVersion],
        continuation: Option<Continuation>,
    ) -> Result<u64> {
        self.commit_full(
            predecessor_number,
            predecessor,
            operations,
            staged,
            continuation,
            Vec::new(),
            None,
        )
    }

    /// Signs the authority changes with the owner key and commits them in
    /// one revision on the current head. Only an owner device can.
    pub fn commit_authority(&mut self, changes: Vec<AuthorityChange>) -> Result<u64> {
        self.commit_changes(changes, None)
    }

    /// Commits authority changes in the first revision of a new access
    /// epoch. The new keys reach every remaining device, this one included,
    /// before the revision that needs them.
    pub(crate) fn commit_rotation(
        &mut self,
        changes: Vec<AuthorityChange>,
        remaining: &[(Id, crypto::Recipient)],
    ) -> Result<u64> {
        let new = epoch::next(self.state.access_epoch);
        let mut held: Vec<(u64, &crypto::Identity)> = self
            .keys
            .earlier
            .iter()
            .map(|k| (k.access_epoch, &k.scope_access))
            .collect();
        held.push((self.state.access_epoch, &self.keys.scope_access));
        let envelopes: Vec<DeviceEnvelope> = remaining
            .iter()
            .map(|(grant_id, device)| DeviceEnvelope {
                grant_id: *grant_id,
                access_epoch: new.access_epoch,
                envelope: epoch::seal(&new.scope_access, &held, device),
            })
            .collect();
        self.store.put_envelopes(self.state.vault(), &envelopes)?;
        self.commit_changes(changes, Some(new))
    }

    fn commit_changes(
        &mut self,
        changes: Vec<AuthorityChange>,
        rotation: Option<EpochKeys>,
    ) -> Result<u64> {
        let owner = self.keys.owner.as_ref().ok_or_else(|| {
            ArchiveError::auth("only an owner device signs grants and revocations")
        })?;
        let authority = changes
            .into_iter()
            .map(|c| SignedAuthority::sign(c, owner))
            .collect();
        let (number, digest) = self.head();
        self.commit_full(number, digest, Vec::new(), &[], None, authority, rotation)
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_full(
        &mut self,
        predecessor_number: u64,
        predecessor: Digest,
        operations: Vec<Operation>,
        staged: &[StagedVersion],
        continuation: Option<Continuation>,
        authority: Vec<SignedAuthority>,
        rotation: Option<EpochKeys>,
    ) -> Result<u64> {
        let vault = self.state.vault();
        // The service cannot see operations, and every reader refuses a
        // revision whose signer lacks a capability for one of them. Such a
        // revision would end the history for everyone, so it is never
        // signed.
        let held = self.history.head().map_or(0, |h| {
            h.state.capabilities(
                self.state.device(),
                &self.keys.device.public(),
                h.number,
                (self.clock)(),
            )
        });
        let mut needed = operations.iter().fold(0, |n, o| n | o.kind.needs());
        if !authority.is_empty() || continuation.is_some() {
            needed |= caps::MANAGE;
        }
        if held & needed != needed {
            return Err(ArchiveError::auth(format!(
                "this device holds no {} grant for this change; an owner device can make it",
                caps::names(needed & !held)
            )));
        }
        let versions: Vec<Id> = operations
            .iter()
            .filter_map(|o| o.version_id)
            .chain(staged.iter().map(|s| s.version_id))
            .collect();
        let reservation = self
            .store
            .reserve(vault, predecessor_number, predecessor, &versions)?;
        let bytes = self.build_revision(
            predecessor_number,
            predecessor,
            operations,
            staged,
            continuation,
            authority,
            &reservation,
            &self.keys.device,
            self.state.device(),
            rotation.as_ref(),
        )?;
        self.store.publish(vault, &reservation, &bytes)?;
        if let Some(new) = &rotation {
            self.state.rotate_to(new);
            self.keys = self.state.keys()?;
        }
        self.reload()?;
        Ok(predecessor_number + 1)
    }

    /// Builds and signs a revision without writing it. Fixtures use it to
    /// write forks, continuations and records of unauthorized signers.
    #[allow(clippy::too_many_arguments)]
    pub fn sign_revision(
        &self,
        predecessor_number: u64,
        predecessor: Digest,
        operations: Vec<Operation>,
        staged: &[StagedVersion],
        continuation: Option<Continuation>,
        signer: &SigningKey,
        signer_device: Id,
    ) -> Vec<u8> {
        self.build_revision(
            predecessor_number,
            predecessor,
            operations,
            staged,
            continuation,
            Vec::new(),
            &Reservation::local(),
            signer,
            signer_device,
            None,
        )
        .expect("a revision without a rotation always builds")
    }

    /// Builds and signs a revision for a reservation.
    #[allow(clippy::too_many_arguments)]
    fn build_revision(
        &self,
        predecessor_number: u64,
        predecessor: Digest,
        operations: Vec<Operation>,
        staged: &[StagedVersion],
        continuation: Option<Continuation>,
        authority: Vec<SignedAuthority>,
        reservation: &Reservation,
        signer: &SigningKey,
        signer_device: Id,
        rotation: Option<&EpochKeys>,
    ) -> Result<Vec<u8>> {
        let mut manifest_digests: Vec<Digest> = Vec::new();
        for d in operations
            .iter()
            .filter_map(|o| o.manifest_digest)
            .chain(staged.iter().map(|s| s.manifest_digest))
        {
            if !manifest_digests.contains(&d) {
                manifest_digests.push(d);
            }
        }
        let body = RevisionBody {
            operations,
            storage_roots: Vec::new(),
        };
        let (access_epoch, catalog, catalog_keys) = match rotation {
            Some(new) => (
                new.access_epoch,
                new.catalog.recipient(),
                epoch::catalog_envelopes(
                    new,
                    self.state.scope(),
                    self.state.recovery_epoch,
                    &crypto::Recipient::parse(&self.state.recovery_recipient)?,
                ),
            ),
            None => (
                self.state.access_epoch,
                self.keys.catalog.recipient(),
                Vec::new(),
            ),
        };
        Ok(Revision {
            vault_id: self.state.vault(),
            revision_id: Id::random(),
            number: predecessor_number + 1,
            predecessor,
            operation_ids: vec![reservation.operation_id],
            reservation_id: reservation.reservation_id,
            signer_device,
            scope_id: self.state.scope(),
            access_epoch,
            recovery_epoch: self.state.recovery_epoch,
            manifest_digests,
            authority,
            catalog_keys,
            continuation,
            created_at: (self.clock)(),
            body: crypto::seal(&body.encode(), &[&catalog]),
        }
        .seal(signer))
    }

    /// Reads the store again and verifies the new head.
    pub fn reload(&mut self) -> Result<()> {
        // On failure the session keeps the state it had, so that a caller
        // never saves a lost state.
        let (segment_bytes, window_bytes) = (self.segment_bytes, self.window_bytes);
        let reopened = Session::open_after(
            self.store.clone(),
            self.state.clone(),
            self.clock,
            Some(self),
        )?;
        *self = reopened;
        self.segment_bytes = segment_bytes;
        self.window_bytes = window_bytes;
        Ok(())
    }

    // -- Operations ---------------------------------------------------------

    pub fn mkdir(&mut self, path: &str) -> Result<Id> {
        let (parent_path, name) = split_path(path)?;
        let parent = self.resolve(parent_path)?;
        self.check_name(parent, name.as_bytes(), None, &[])?;
        let id = Id::random();
        let mut op = Operation::new(OpKind::CreateFolder, id);
        op.parent_id = Some(parent);
        op.name = Some(name.as_bytes().to_vec());
        op.mtime_ns = Some((self.clock)() as i64 * 1_000_000_000);
        self.commit(vec![op], &[])?;
        Ok(id)
    }

    pub fn rename(&mut self, path: &str, new_name: &str) -> Result<()> {
        let id = self.resolve(path)?;
        let parent = self.catalog.nodes[&id].parent;
        self.check_name(parent, new_name.as_bytes(), Some(id), &[])?;
        let mut op = Operation::new(OpKind::Rename, id);
        op.name = Some(new_name.as_bytes().to_vec());
        self.commit(vec![op], &[])?;
        Ok(())
    }

    pub fn move_to(&mut self, path: &str, new_parent: &str) -> Result<()> {
        let id = self.resolve(path)?;
        let parent = self.resolve(new_parent)?;
        if self.catalog.nodes[&parent].kind != NodeKind::Folder {
            return Err(ArchiveError::invalid(format!(
                "{new_parent} is not a folder"
            )));
        }
        if self.catalog.is_ancestor_or_self(id, parent) {
            return Err(ArchiveError::invalid(
                "a folder cannot move into itself or its descendant",
            ));
        }
        let name = self.catalog.nodes[&id].name.clone();
        self.check_name(parent, &name, Some(id), &[])?;
        let mut op = Operation::new(OpKind::Move, id);
        op.parent_id = Some(parent);
        self.commit(vec![op], &[])?;
        Ok(())
    }

    pub fn trash(&mut self, path: &str) -> Result<()> {
        let id = self.resolve(path)?;
        self.commit(vec![Operation::new(OpKind::Trash, id)], &[])?;
        Ok(())
    }

    pub fn restore_from_trash(&mut self, what: &str) -> Result<()> {
        let id = self.resolve_trashed(what)?;
        let node = &self.catalog.nodes[&id];
        let parent = node.trashed.as_ref().expect("trashed").original_parent;
        if !self.catalog.nodes.contains_key(&parent) || self.catalog.in_trash(parent) {
            return Err(ArchiveError::invalid(
                "the original folder is gone; restore it first or choose another folder",
            ));
        }
        self.check_name(parent, &node.name.clone(), Some(id), &[])?;
        self.commit(vec![Operation::new(OpKind::RestoreFromTrash, id)], &[])?;
        Ok(())
    }

    /// Makes an earlier version current again, by the revision that
    /// committed it. It copies no data and never moves the head back.
    pub fn restore_version(&mut self, path: &str, committed_at: u64) -> Result<()> {
        let id = self.resolve(path)?;
        let node = &self.catalog.nodes[&id];
        let version = node
            .retained_versions()
            .find(|v| v.revision == committed_at)
            .ok_or_else(|| {
                ArchiveError::missing(format!(
                    "{path} has no retained version from revision {committed_at}"
                ))
            })?;
        let mut op = Operation::new(OpKind::RestoreVersion, id);
        op.version_id = Some(version.version_id);
        op.manifest_digest = Some(version.manifest_digest);
        self.commit(vec![op], &[])?;
        Ok(())
    }

    /// Writes a head checkpoint signed by this device.
    pub fn checkpoint(&self) -> Vec<u8> {
        let (number, digest) = self.head();
        drive_archive::model::Checkpoint {
            vault_id: self.state.vault(),
            number,
            digest,
            time: (self.clock)(),
            signer_device: self.state.device(),
        }
        .seal(&self.keys.device)
    }

    /// A snapshot of the namespace at the head (format section 17), signed
    /// by this device. Only an owner device, which holds manage, writes one;
    /// readers refuse a snapshot of any other signer.
    pub fn snapshot(&self) -> Result<Vec<u8>> {
        self.snapshot_of(self.head().0, &self.catalog)
    }

    /// A snapshot of revision `number` of the verified chain, whose replayed
    /// catalog the caller gives.
    pub fn snapshot_of(&self, number: u64, catalog: &Catalog) -> Result<Vec<u8>> {
        if self.keys.owner.is_none() {
            return Err(ArchiveError::auth("only an owner device writes a snapshot"));
        }
        let digest = self
            .history
            .chain
            .iter()
            .map(|&i| &self.history.nodes[i])
            .find(|n| n.number == number)
            .map(|n| n.digest)
            .ok_or_else(|| ArchiveError::invalid(format!("revision {number} is not verified")))?;
        let head = &self
            .archive
            .revisions
            .get(&digest)
            .ok_or_else(|| ArchiveError::invalid("the head revision is not loaded"))?
            .revision;
        let mut authority = Vec::new();
        for &i in &self.history.chain {
            let node = &self.history.nodes[i];
            if node.number > number {
                break;
            }
            for a in &self.archive.revisions[&node.digest].revision.authority {
                authority.push((node.number, a.clone()));
            }
        }
        let (image, manifest_digests) = catalog.image();
        let image = crypto::seal(&image, &[&self.keys.catalog.recipient()]);
        Ok(drive_archive::model::Snapshot {
            vault_id: self.state.vault(),
            number,
            revision_digest: digest,
            signer_device: self.state.device(),
            created_at: (self.clock)(),
            scope_id: head.scope_id,
            access_epoch: head.access_epoch,
            authority,
            manifest_digests,
            image,
        }
        .seal(&self.keys.device))
    }

    /// Checks that a reopened kit belongs to this vault, and decrypts a
    /// fresh challenge with it.
    pub fn check_kit(&self, kit: &Kit) -> Result<()> {
        if kit.vault_id != self.state.vault()
            || hex::encode(kit.trust_anchor) != self.state.trust_anchor
        {
            return Err(ArchiveError::wrong_key("this kit belongs to another vault"));
        }
        let challenge = Id::random();
        let recipient = crypto::Recipient::parse(&self.state.recovery_recipient)?;
        let sealed = crypto::seal(&challenge.0, &[&recipient]);
        let opened = crypto::open(&sealed, &[&kit.recovery_identity], 64)?;
        if opened.as_slice() != challenge.0 {
            return Err(ArchiveError::wrong_key(
                "the kit did not decrypt the challenge",
            ));
        }
        Ok(())
    }

    /// The same recovery key with the present storage locations. Devices do
    /// not keep the key, so it comes from a saved kit.
    pub fn refresh_kit(&self, mut kit: Kit, locations: Vec<String>) -> Result<Kit> {
        self.check_kit(&kit)?;
        kit.location_hints = locations;
        kit.created_at = (self.clock)();
        Ok(kit)
    }

    /// The vault path of the probe version, which lives in the system area.
    pub fn probe_path() -> String {
        format!("/{SYSTEM_FOLDER_NAME}/{PROBE_NAME}")
    }

    /// The bytes of the probe version.
    pub fn probe_bytes(&self) -> Vec<u8> {
        format!("recovery probe of vault {}\n", self.state.vault_id).into_bytes()
    }

    /// Writes the probe version into the system area unless it is there.
    pub fn ensure_probe(&mut self) -> Result<()> {
        if self.catalog.lookup(&Self::probe_path()).is_some() {
            return Ok(());
        }
        let staged = self.stage_bytes(
            &self.probe_bytes(),
            (self.clock)() as i64 * 1_000_000_000,
            PROBE_NAME,
        )?;
        let id = Id::random();
        let mut op = Operation::new(OpKind::CreateFile, id);
        op.parent_id = Some(self.state.system());
        op.name = Some(PROBE_NAME.as_bytes().to_vec());
        op.version_id = Some(staged.version_id);
        op.manifest_digest = Some(staged.manifest_digest);
        op.flags = FLAG_SYSTEM;
        self.commit(vec![op], &[staged])?;
        self.state.probe_node = Some(id.hex());
        Ok(())
    }

    /// The live children of a folder, by name.
    pub fn child_map(&self, parent: Id) -> HashMap<Vec<u8>, Id> {
        self.catalog
            .children(parent)
            .into_iter()
            .filter(|n| !n.purged && !self.catalog.in_trash(n.id))
            .map(|n| (n.name.clone(), n.id))
            .collect()
    }
}

/// Splits a vault path into its parent path and its last name.
pub fn split_path(path: &str) -> Result<(&str, &str)> {
    let trimmed = path.trim_end_matches('/');
    let at = trimmed
        .rfind('/')
        .ok_or_else(|| ArchiveError::invalid(format!("{path} is not an absolute vault path")))?;
    let name = &trimmed[at + 1..];
    if name.is_empty() {
        return Err(ArchiveError::invalid("the root has no name"));
    }
    Ok((if at == 0 { "/" } else { &trimmed[..at] }, name))
}
