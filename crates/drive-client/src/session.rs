//! Vault creation and the session of one device: the verified history and
//! catalog that it sees, and the catalog changes that it signs.

use std::sync::Arc;

use drive_archive::archive::{self, Archive};
use drive_archive::catalog::{Catalog, KeyRing, NodeKind};
use drive_archive::crypto::{Identity, SigningKey};
use drive_archive::history::{BranchSelector, History};
use drive_archive::kit::Kit;
use drive_archive::model::{
    caps, AuthorityChange, Bootstrap, CatalogKeyEnvelope, Continuation, Envelope, Grant, OpKind,
    Operation, RecipientKind, Revision, RevisionBody, SignedAuthority, StorageRoot, FLAG_SYSTEM,
};
use drive_archive::source::Source;
use drive_archive::{crypto, names, ArchiveError, Digest, ErrorKind, Id, FORMAT_VERSION};

use crate::epochs::{self, DeviceKeys, GrantEnvelope};
use crate::state::{DeviceState, EpochKeys, Keys, RecoveryStatus, SeenHead};
use crate::store::{Reservation, Store};
use crate::{resolve, Clock, Result, PROBE_NAME, SYSTEM_FOLDER_NAME};

/// What vault creation returns.
pub struct Created {
    pub state: DeviceState,
    pub kit: Kit,
    /// The service has the vault, and its first records are not in the
    /// recovery storage yet. The caller keeps the state and the kit, and
    /// says that the vault is still being saved.
    pub pending: bool,
}

/// Creates a vault in a store: generates every key on this client, signs
/// the bootstrap and the first revision, and returns the kit. The kit is
/// not yet exported; the caller writes it where the owner chooses.
pub fn create_vault(store: &dyn Store, device_label: &str, clock: Clock) -> Result<Created> {
    // First, so that a failure leaves nothing behind.
    let locations = store.locations()?;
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
        storage_roots: locations
            .iter()
            .map(|(kind, hint)| StorageRoot {
                target_id: Id::random(),
                kind: kind.clone(),
                location_hint: hint.clone(),
            })
            .collect(),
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
        owner_seed: hex::encode(*owner.seed()).into(),
        device_seed: hex::encode(*device.seed()).into(),
        device_unwrap: epochs::secret_text(&device_unwrap),
        scope_access: epochs::secret_text(&scope_access),
        catalog_key: epochs::secret_text(&catalog),
        earlier_epochs: Vec::new(),
        set_aside: Vec::new(),
        other_owner_seeds: Vec::new(),
        next_keys: None,
        grants: None,
        recovery_change: None,
        continuations: Vec::new(),
        seen_heads: Vec::new(),
        last_head_number: 1,
        last_head_digest: revision_digest.hex(),
        last_verified_at: created_at,
        status: RecoveryStatus::Created,
        read_independently: false,
        probe_node: None,
    };
    let kit = Kit {
        vault_id,
        trust_anchor: owner.public(),
        recovery_epoch,
        recovery_identity: recovery,
        archive_formats: vec![FORMAT_VERSION as u64],
        location_hints: locations.into_iter().map(|(_, hint)| hint).collect(),
        created_at,
        bootstrap: Some(bootstrap_bytes.clone()),
    };
    Ok(Created {
        state,
        kit,
        pending: store.unsettled(),
    })
}

/// A staged version: its manifest is in the store, and a revision that
/// binds its digest will commit it.
#[derive(Clone, Debug)]
pub struct StagedVersion {
    pub version_id: Id,
    pub manifest_digest: Digest,
    /// The keys that the manifest is wrapped for, of [`Session::key_mark`].
    pub keys: Digest,
}

/// Saves a device state for good, or says why it could not.
pub type SaveState = Arc<dyn Fn(&DeviceState) -> Result<()> + Send + Sync>;

/// An open vault: the verified history and catalog that this device sees.
/// A copy shares them, and gets its own only when it changes.
#[derive(Clone)]
pub struct Session {
    pub store: Arc<dyn Store>,
    pub clock: Clock,
    pub state: DeviceState,
    pub keys: Arc<Keys>,
    pub archive: Arc<Archive>,
    pub history: Arc<History>,
    pub catalog: Arc<Catalog>,
    /// Nothing that the history says this device has is missing.
    complete: bool,
    /// The recovery recipients that new keys are wrapped for, by epoch.
    pub recovery: Vec<(u64, String)>,
    /// Why this session shows an older revision and takes no change.
    pub stopped: Option<Stopped>,
    /// Saves the device state before a revision whose keys it alone holds.
    pub save: Option<SaveState>,
    /// Upload parameters. Production uses the format defaults.
    pub segment_bytes: usize,
    pub window_bytes: u64,
}

/// A revision that is part of the verified history but that no reader can
/// apply. The catalog ends before it.
#[derive(Clone, Debug)]
pub struct Stopped {
    pub revision: u64,
    pub digest: Digest,
    /// The device that signed it.
    pub device: Id,
    pub reason: String,
}

/// How to open a vault whose history needs a decision of the owner.
#[derive(Clone, Default)]
pub(crate) struct Mode {
    /// The history ends at this revision, on whatever branch it is.
    pub at: Option<Digest>,
    /// Show the catalog before a revision that cannot be applied.
    pub read_only: bool,
    /// Do that only when nobody can apply the revision, not when this
    /// device lacks the keys.
    pub only_invalid: bool,
}

/// Where the opening of a vault starts.
enum Start<'a> {
    Nothing,
    /// What this session verified and replayed.
    Session(&'a Session),
    /// What this device kept of an earlier one.
    Kept(Box<Catalog>),
}

/// What one revision carries.
#[derive(Default)]
struct Change<'a> {
    operations: Vec<Operation>,
    staged: &'a [StagedVersion],
    continuation: Option<Continuation>,
    authority: Vec<SignedAuthority>,
    /// The keys of a new access epoch that the revision starts, and the
    /// recovery recipients that get its catalog key.
    epoch: Option<(&'a NewEpoch, &'a [(u64, String)])>,
}

struct NewEpoch {
    number: u64,
    scope_access: Identity,
    catalog: Identity,
}

impl NewEpoch {
    fn keys(&self) -> EpochKeys {
        EpochKeys {
            access_epoch: self.number,
            scope_access: epochs::secret_text(&self.scope_access),
            catalog_key: epochs::secret_text(&self.catalog),
        }
    }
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

/// Whether the signed history that a service still shows to a device that it
/// refuses holds the removal of that device. It is judged by the same rules
/// as at an unlock: it goes on from the last verified head and has no fork.
fn proves_removal(store: &dyn Store, state: &DeviceState) -> bool {
    let anchor = hex::decode(&state.trust_anchor).ok();
    let Some(anchor) = anchor.and_then(|b| <[u8; 32]>::try_from(b).ok()) else {
        return false;
    };
    let Ok(Some(source)) = store.history(state.vault()) else {
        return false;
    };
    let Ok(archive) = Archive::load(vec![source], state.vault(), &anchor) else {
        return false;
    };
    let history = archive.history(&BranchSelector::None);
    !history.unresolved_fork
        && follows(state, &archive, &history)
        && removed(&history, state.device())
}

fn removed_error() -> ArchiveError {
    ArchiveError::new(
        ErrorKind::Removed,
        "a device with full access removed this device from the vault",
    )
}

/// The records of the vault, as [`Store::source`] gives them. A service can
/// refuse a removed device. Its word alone proves nothing, so the refusal
/// stands unless the signed history confirms it, which is an error of the
/// kind [`ErrorKind::Removed`].
pub fn read_source(store: &dyn Store, state: &DeviceState) -> Result<Box<dyn Source>> {
    store.source().map_err(|e| {
        if e.kind == ErrorKind::Authentication && proves_removal(store, state) {
            removed_error()
        } else {
            e
        }
    })
}

impl Session {
    /// Opens the vault and verifies every revision from the last verified
    /// head to the head in the store.
    pub fn open(store: Arc<dyn Store>, state: DeviceState, clock: Clock) -> Result<Self> {
        Self::open_after(store, state, clock, None, &Mode::default())
    }

    /// Opens as [`Session::open`] does, but when a revision cannot be
    /// applied, it shows the vault before that revision and refuses every
    /// change. The caller must show `stopped` as a security warning: what
    /// it sees is not the present state.
    pub fn open_read_only(store: Arc<dyn Store>, state: DeviceState, clock: Clock) -> Result<Self> {
        let mode = Mode {
            read_only: true,
            ..Default::default()
        };
        Self::open_after(store, state, clock, None, &mode)
    }

    /// Opens as [`Session::open`] does, on records that were read from the
    /// store before, so that nothing decrypted waits for a network. What the
    /// session `before` verified and replayed is not done again; every rule
    /// is still checked. A revision that nobody can apply stops it as in
    /// [`Session::open_read_only`]; [`Session::warning`] says so.
    pub fn open_on(
        store: Arc<dyn Store>,
        source: Box<dyn Source>,
        state: DeviceState,
        clock: Clock,
        before: Option<&Session>,
    ) -> Result<Self> {
        let mode = Mode {
            read_only: true,
            only_invalid: true,
            ..Default::default()
        };
        Self::open_in(store, source, state, clock, before, &mode)
    }

    pub(crate) fn open_after(
        store: Arc<dyn Store>,
        state: DeviceState,
        clock: Clock,
        before: Option<&Session>,
        mode: &Mode,
    ) -> Result<Self> {
        let source = read_source(store.as_ref(), &state)?;
        Self::open_in(store, source, state, clock, before, mode)
    }

    /// The session that a device kept, before it asks the store for what is
    /// new. Its last verified head is still the one of `state`, or a later
    /// one of the kept history. An error means that what was kept is of no
    /// use.
    pub(crate) fn reopen(
        store: Arc<dyn Store>,
        archive: Archive,
        catalog: Catalog,
        state: DeviceState,
        clock: Clock,
    ) -> Result<Self> {
        let (at, seen) = (state.last_verified_at, state.seen_heads.clone());
        let start = Start::Kept(Box::new(catalog));
        let mut s = Self::open_from(store, archive, state, clock, start, &Mode::default())?;
        if !s.complete {
            return Err(ArchiveError::invalid("the kept vault lacks keys"));
        }
        (s.state.last_verified_at, s.state.seen_heads) = (at, seen);
        Ok(s)
    }

    fn open_in(
        store: Arc<dyn Store>,
        mut source: Box<dyn Source>,
        state: DeviceState,
        clock: Clock,
        before: Option<&Session>,
        mode: &Mode,
    ) -> Result<Self> {
        if let Some(b) = before.filter(|b| mode.at.is_none() && b.state == state) {
            let mut next = b.clone();
            next.store = store.clone();
            next.clock = clock;
            match next.advance(source) {
                Ok(()) => return Ok(next),
                Err(back) => source = back,
            }
        }
        let trust_anchor: [u8; 32] = hex::decode(&state.trust_anchor)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| ArchiveError::malformed("state trust anchor"))?;
        let archive = Archive::load_after(
            vec![source],
            state.vault(),
            &trust_anchor,
            before.map(|b| &*b.archive),
        )
        .map_err(|f| f.error)?;
        let start = before.map_or(Start::Nothing, Start::Session);
        Self::open_from(store, archive, state, clock, start, mode)
    }

    fn open_from(
        store: Arc<dyn Store>,
        archive: Archive,
        mut state: DeviceState,
        clock: Clock,
        start: Start,
        mode: &Mode,
    ) -> Result<Self> {
        let mut history = match &mode.at {
            None => archive.history(&BranchSelector::None),
            Some(d) => archive.history(&BranchSelector::None).ending_at(d),
        };
        if history.unresolved_fork {
            let removed = if history.uncounted.is_empty() {
                ""
            } else {
                "security warning: a removed owner device tried to undo its removal; "
            };
            return Err(ArchiveError::invalid(format!(
                "{removed}the history of this vault forks; writing stops until an owner resolves the fork with a continuation"
            )));
        }
        if mode.at.is_none() {
            resolve::check_end(&archive, &history)?;
        }
        let head = history
            .head()
            .ok_or_else(|| ArchiveError::invalid("no revision of this vault verifies"))?;
        // A smaller head, or one that does not extend the last verified
        // head, is an error and never a state to fall back to, unless the
        // owner declared the lost part abandoned.
        if mode.at.is_none() && !follows(&state, &archive, &history) {
            if resolve::refuses_continuation(&state, &archive, &history) {
                return Err(ArchiveError::invalid(format!(
                    "security warning: a device that was removed, or that this device does not know, declared revision {} of this vault as given up; writing stops",
                    state.last_head_number
                )));
            }
            return Err(ArchiveError::invalid(format!(
                "security warning: the store shows revision {} but this device verified revision {} at {}; the history was rolled back or replaced, and writing stops",
                head.number,
                state.last_head_number,
                drive_archive::kit::format_time(state.last_verified_at)
            )));
        }
        // Only the signed history removes a device, never the word of a
        // service. It has no keys for what follows.
        if mode.at.is_none() && removed(&history, state.device()) {
            return Err(removed_error());
        }
        if !matches!(start, Start::Session(_)) {
            state.retire_next_keys();
        }
        let complete = epochs::catch_up(store.as_ref(), &mut state, &archive, &history)?;
        let mut keys = state.keys()?;
        // The key of an earlier owner signs nothing any more.
        let owner_key = history.head().map(|h| h.state.owner_key);
        keys.owner = keys.owner.filter(|k| Some(k.public()) == owner_key);
        let keyring = keyring(&state, &keys);
        let (catalog, stop) = match &start {
            Start::Session(b) => archive.catalog_after(&history, &keyring, &b.catalog, &b.head().1),
            Start::Kept(c) => {
                let at = history.at(c.revision).map_or(Digest([0; 32]), |n| n.digest);
                archive.catalog_after(&history, &keyring, c, &at)
            }
            Start::Nothing => archive.catalog(&history, &keyring, None),
        };
        let mut stopped = None;
        if let Some(stop) = stop {
            let me = (state.device(), keys.device.public());
            let owner_device = history.head().is_some_and(|h| {
                h.state.capabilities(me.0, &me.1, h.number, clock()) & caps::MANAGE != 0
            });
            let at = history
                .chain
                .iter()
                .position(|&i| history.nodes[i].number == stop.revision)
                .unwrap_or(0);
            let digest = history.nodes[history.chain[at]].digest;
            let rev = &archive.revisions[&digest].revision;
            let known = epochs::held(&state, &archive, &history).contains(&rev.access_epoch);
            let reason = if known {
                stop.error.message.clone()
            } else if owner_device {
                "this device does not have the keys of the vault that are valid since then; another device with full access can send them".into()
            } else {
                "this device did not receive the keys of the vault that are valid since then; a device with full access sends them again under Devices".into()
            };
            let shown = stop.error.kind == ErrorKind::Invalid || !mode.only_invalid;
            if !mode.read_only || !shown || at == 0 {
                return Err(ArchiveError::new(stop.error.kind, reason).context(format!(
                    "revision {} of device {} cannot be applied",
                    stop.revision, rev.signer_device
                )));
            }
            stopped = Some(Stopped {
                revision: stop.revision,
                digest,
                device: rev.signer_device,
                reason,
            });
            history.chain.truncate(at);
        }
        let recovery = epochs::recovery_recipients(&archive, &history, state.access_epoch);
        // The oldest recipient in use: its kit still opens everything.
        if let Some((epoch, recipient)) = recovery.first() {
            state.recovery_epoch = *epoch;
            state.recovery_recipient = recipient.clone();
        }
        let mut session = Session {
            store,
            clock,
            state,
            keys: Arc::new(keys),
            archive: Arc::new(archive),
            history: Arc::new(history),
            catalog: Arc::new(catalog),
            complete,
            recovery,
            stopped,
            save: None,
            segment_bytes: crypto::MAX_SEGMENT_PLAINTEXT,
            window_bytes: 1024 * 1024,
        };
        if let Start::Session(b) = start {
            (session.segment_bytes, session.window_bytes) = (b.segment_bytes, b.window_bytes);
            session.save = b.save.clone();
        }
        // Neither a chosen branch nor a history that stops is a head that
        // this device verified as the present one.
        if mode.at.is_none() && session.stopped.is_none() {
            session.remember_head();
        }
        Ok(session)
    }

    /// Goes on with what `source` got since this session read it, when that
    /// only changes the catalog. The source comes back, and nothing changed,
    /// when only a whole read can judge it.
    fn advance(&mut self, source: Box<dyn Source>) -> std::result::Result<(), Box<dyn Source>> {
        // The head is the last verified one, so everything that follows it
        // is checked against that one.
        let last = (self.state.last_head_number, self.state.head_digest());
        if !self.complete || self.stopped.is_some() || self.head() != last {
            return Err(source);
        }
        let key = (
            self.state.scope(),
            self.state.access_epoch,
            &self.keys.catalog,
        );
        archive::advance(
            &mut self.archive,
            &mut self.history,
            &mut self.catalog,
            source,
            key,
        )?;
        self.remember();
        Ok(())
    }

    fn remember_head(&mut self) {
        for (digest, _) in continuations(&self.archive, &self.history) {
            let digest = digest.hex();
            if !self.state.continuations.contains(&digest) {
                self.state.continuations.push(digest);
            }
        }
        self.remember();
    }

    fn remember(&mut self) {
        if let Some(head) = self.history.head() {
            self.state.grants = Some(resolve::known_grants(&head.state));
            let mark = SeenHead {
                number: head.number,
                digest: head.digest.hex(),
                at: (self.clock)(),
            };
            self.state.see(mark);
            self.state.last_head_number = head.number;
            self.state.last_head_digest = head.digest.hex();
            self.state.last_verified_at = (self.clock)();
        }
    }

    /// The store says that the head of this session is still the present one.
    pub fn confirm_head(&mut self) {
        let last = (self.state.last_head_number, self.state.head_digest());
        if self.stopped.is_none() && self.head() == last {
            self.remember();
        }
    }

    /// A security warning when the history could not be checked for a day,
    /// although the store answers other requests: it may keep newer changes
    /// back.
    pub fn unchecked(&self) -> Option<String> {
        let since = self.state.last_verified_at;
        let late = (self.clock)().saturating_sub(since) > 86_400;
        (late && self.store.keeps_history_back(since)).then(|| {
            format!(
                "security warning: the history of this vault could not be checked since {}, although the service answers; newer changes may be missing",
                drive_archive::kit::format_time(since)
            )
        })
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
        for sibling in self.catalog.children_like(parent, text) {
            if Some(sibling.id) == ignore || sibling.purged || self.catalog.in_trash(sibling.id) {
                continue;
            }
            if sibling.name == name {
                return Err(ArchiveError::invalid(format!(
                    "a sibling named {text} already exists"
                )));
            }
            if !allowed.contains(&sibling.name) {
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
            Change {
                operations,
                staged,
                continuation,
                ..Default::default()
            },
        )
    }

    /// Signs the authority changes with the owner key and commits them in
    /// one revision on the current head. Only an owner device can.
    pub fn commit_authority(&mut self, changes: Vec<AuthorityChange>) -> Result<u64> {
        let authority = self.sign_authority(changes)?;
        let (number, digest) = self.head();
        self.commit_full(
            number,
            digest,
            Change {
                authority,
                ..Default::default()
            },
        )
    }

    fn sign_authority(&self, changes: Vec<AuthorityChange>) -> Result<Vec<SignedAuthority>> {
        let owner = self.keys.owner.as_ref().ok_or_else(|| {
            ArchiveError::auth("only a device with full access signs grants and revocations")
        })?;
        Ok(changes
            .into_iter()
            .map(|c| SignedAuthority::sign(c, owner))
            .collect())
    }

    /// Commits authority changes and starts a new access epoch in the same
    /// revision. Its keys go to every device that holds a grant after the
    /// changes, and its catalog key to the recovery recipients `recovery`.
    /// `renew_owner` replaces the owner signing key.
    pub(crate) fn start_epoch(
        &mut self,
        changes: Vec<AuthorityChange>,
        recovery: &[(u64, String)],
        renew_owner: bool,
    ) -> Result<u64> {
        let number = self.head().0 + 1;
        self.write_epoch(changes, recovery, renew_owner, None)?;
        self.reload()?;
        Ok(number)
    }

    /// Makes the keys that the next access epoch will use. A caller without
    /// [`Session::save`] saves the state after this and before the change, so
    /// that the only copy of new keys is never in memory alone.
    pub fn prepare_keys(&mut self) -> Result<()> {
        self.state.retire_next_keys();
        self.state.next_keys = Some(epochs::new_keys(&self.archive, &self.history)?);
        Ok(())
    }

    /// The new keys are in the saved device state, and the envelopes of the
    /// devices at the store, before the revision: when the answer to the
    /// commit is lost, no device is left without the keys, this one
    /// included.
    fn write_epoch(
        &mut self,
        mut changes: Vec<AuthorityChange>,
        recovery: &[(u64, String)],
        renew_owner: bool,
        continuation: Option<Continuation>,
    ) -> Result<Vec<u8>> {
        let vault = self.state.vault();
        let revoked: Vec<Id> = changes
            .iter()
            .filter_map(|c| match c {
                AuthorityChange::Revocation { grant_id, .. } => Some(*grant_id),
                _ => None,
            })
            .collect();
        // Every attempt has keys of its own: a device that got those of an
        // earlier one may be removed since.
        let number = epochs::next_epoch(&self.archive, &self.history)?;
        match &self.state.next_keys {
            Some(k) if k.access_epoch == number => {}
            Some(_) if self.save.is_none() => {
                return Err(ArchiveError::invalid(
                    "another device changed the keys of the vault meanwhile; nothing was changed, try again",
                ))
            }
            _ => self.prepare_keys()?,
        }
        let next = self.state.next_keys.take().expect("prepared");
        let successor = match renew_owner {
            true => Some(SigningKey::from_seed(&crate::state::seed(
                &next.owner_seed,
            )?)),
            false => None,
        };
        if let Some(key) = &successor {
            changes.push(AuthorityChange::SuccessorOwnerKey {
                vault_id: vault,
                key: key.public(),
            });
        }
        let authority = self.sign_authority(changes)?;
        let epoch = NewEpoch {
            number,
            scope_access: Identity::parse(&next.scope_access)?,
            catalog: Identity::parse(&next.catalog_key)?,
        };
        self.state.set_aside(epoch.keys());
        if renew_owner {
            self.state.keep_owner_seed(next.owner_seed);
        }
        if let Some(save) = &self.save {
            save(&self.state).map_err(|e| {
                e.context("the new keys could not be saved on this device, and nothing was changed")
            })?;
        }
        let owner = successor.as_ref().or(self.keys.owner.as_ref());
        let envelopes = self.device_envelopes(Some(&epoch), owner, &revoked)?;
        self.store.put_envelopes(vault, &envelopes)?;
        let (number, digest) = self.head();
        self.write_revision(
            number,
            digest,
            Change {
                continuation,
                authority,
                epoch: Some((&epoch, recovery)),
                ..Default::default()
            },
        )
    }

    /// An envelope for each current grant except `without`: the scope access
    /// keys of every epoch, and the owner key for owner devices.
    fn device_envelopes(
        &self,
        new: Option<&NewEpoch>,
        owner: Option<&SigningKey>,
        without: &[Id],
    ) -> Result<Vec<GrantEnvelope>> {
        let head = self
            .history
            .head()
            .ok_or_else(|| ArchiveError::invalid("no verified head"))?;
        let access_epoch = new.map_or(self.state.access_epoch, |e| e.number);
        epochs::current_grants(&head.state, head.number + 1, (self.clock)())
            .into_iter()
            .filter(|(grant, ..)| !without.contains(grant))
            .map(|(grant_id, _, recipient, owns)| {
                let mut keys = self.device_keys(owner.filter(|_| owns));
                if let Some(e) = new {
                    keys.scope.push((e.number, e.scope_access.clone_identity()));
                }
                Ok(GrantEnvelope {
                    grant_id,
                    access_epoch,
                    envelope: keys.seal(&crypto::Recipient::parse(&recipient)?),
                })
            })
            .collect()
    }

    /// The scope access keys of every epoch that this device holds.
    pub(crate) fn device_keys(&self, owner: Option<&SigningKey>) -> DeviceKeys {
        DeviceKeys {
            scope: keyring(&self.state, &self.keys)
                .scope_access
                .into_iter()
                .map(|(_, n, k)| (n, k))
                .collect(),
            owner: owner.map(|k| SigningKey::from_seed(&k.seed())),
        }
    }

    /// Stores the keys of every current device again, for a device that did
    /// not receive them. It changes nothing in the vault.
    pub fn send_keys(&self) -> Result<usize> {
        let owner = self.keys.owner.as_ref().ok_or_else(|| {
            ArchiveError::auth("only a device with full access sends keys to other devices")
        })?;
        let all = self.device_envelopes(None, Some(owner), &[])?;
        self.store.put_envelopes(self.state.vault(), &all)?;
        Ok(all.len())
    }

    fn commit_full(
        &mut self,
        predecessor_number: u64,
        predecessor: Digest,
        change: Change,
    ) -> Result<u64> {
        self.write_revision(predecessor_number, predecessor, change)?;
        self.reload()?;
        Ok(predecessor_number + 1)
    }

    fn write_revision(
        &self,
        predecessor_number: u64,
        predecessor: Digest,
        change: Change,
    ) -> Result<Vec<u8>> {
        let vault = self.state.vault();
        if let Some(s) = &self.stopped {
            return Err(ArchiveError::invalid(format!(
                "security warning: revision {} cannot be applied, so this vault takes no change until an owner repairs it",
                s.revision
            )));
        }
        let mark = self.key_mark();
        if change.staged.iter().any(|v| v.keys != mark) {
            return Err(ArchiveError::invalid(
                "staleKeys: the keys of the vault changed after this file was made ready; nothing was changed, try again",
            ));
        }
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
        let mut needed = change.operations.iter().fold(0, |n, o| n | o.kind.needs());
        if !change.authority.is_empty() || change.continuation.is_some() || change.epoch.is_some() {
            needed |= caps::MANAGE;
        }
        if held & needed != needed {
            return Err(ArchiveError::auth(format!(
                "this device holds no {} grant for this change; a device with full access can make it",
                caps::names(needed & !held)
            )));
        }
        // Every reader skips an operation that breaks a rule of the tree, so
        // it would be signed, published and answered as done without any
        // effect.
        if change.continuation.is_none() && (predecessor_number, predecessor) == self.head() {
            self.catalog
                .check_operations(predecessor_number + 1, &change.operations)
                .map_err(|why| {
                    ArchiveError::invalid(format!(
                        "the change does not apply to the vault as it is now, and nothing was changed: {why}"
                    ))
                })?;
        }
        let versions: Vec<Id> = change
            .operations
            .iter()
            .filter_map(|o| o.version_id)
            .chain(change.staged.iter().map(|s| s.version_id))
            .collect();
        let reservation = match &change.continuation {
            Some(c) => self.store.reserve_instead(
                vault,
                (predecessor_number, predecessor),
                (c.abandoned_number, c.abandoned_digest),
            )?,
            None => self
                .store
                .reserve(vault, predecessor_number, predecessor, &versions)?,
        };
        let bytes = self.build_revision(
            predecessor_number,
            predecessor,
            change,
            &reservation,
            &self.keys.device,
            self.state.device(),
        )?;
        self.store.publish(vault, &reservation, &bytes)?;
        Ok(bytes)
    }

    /// Signs and writes a continuation on the head of this session, and
    /// returns the digest of its revision. Devices that `removals` revoke
    /// lose their access in the same revision, and `renew_owner` replaces the
    /// owner key. The session may show a chosen branch, so it is not read
    /// again here.
    pub(crate) fn publish_continuation(
        &mut self,
        continuation: Continuation,
        removals: Vec<AuthorityChange>,
        renew_owner: bool,
    ) -> Result<Digest> {
        let (number, digest) = self.head();
        if !removals.is_empty() || renew_owner {
            let recovery = self.recovery.clone();
            let bytes = self.write_epoch(removals, &recovery, renew_owner, Some(continuation))?;
            return Ok(Digest::of(&bytes));
        }
        let change = Change {
            continuation: Some(continuation),
            ..Default::default()
        };
        let bytes = self.write_revision(number, digest, change)?;
        Ok(Digest::of(&bytes))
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
            Change {
                operations,
                staged,
                continuation,
                ..Default::default()
            },
            &Reservation::local(),
            signer,
            signer_device,
        )
        .expect("a revision without new keys")
    }

    /// Builds and signs a revision for a reservation.
    fn build_revision(
        &self,
        predecessor_number: u64,
        predecessor: Digest,
        change: Change,
        reservation: &Reservation,
        signer: &SigningKey,
        signer_device: Id,
    ) -> Result<Vec<u8>> {
        let Change {
            operations,
            staged,
            continuation,
            authority,
            epoch,
        } = change;
        let scope_id = self.state.scope();
        let mut catalog_keys = Vec::new();
        let (access_epoch, catalog, recovery) = match epoch {
            None => (
                self.state.access_epoch,
                &self.keys.catalog,
                &self.recovery[..],
            ),
            Some((e, recovery)) => {
                let mut wrap = |kind, epoch, to: &crypto::Recipient| {
                    catalog_keys.push(CatalogKeyEnvelope {
                        scope_id,
                        access_epoch: e.number,
                        envelope: Envelope::wrap(&e.catalog, kind, epoch, to),
                    });
                };
                for (n, recipient) in recovery {
                    let to = crypto::Recipient::parse(recipient)?;
                    wrap(RecipientKind::Recovery, *n, &to);
                }
                let to = e.scope_access.recipient();
                wrap(RecipientKind::ScopeAccess, e.number, &to);
                (e.number, &e.catalog, recovery)
            }
        };
        let recovery_epoch = recovery
            .last()
            .map_or(self.state.recovery_epoch, |(n, _)| *n);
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
        Ok(Revision {
            vault_id: self.state.vault(),
            revision_id: Id::random(),
            number: predecessor_number + 1,
            predecessor,
            operation_ids: vec![reservation.operation_id],
            reservation_id: reservation.reservation_id,
            signer_device,
            scope_id,
            access_epoch,
            recovery_epoch,
            manifest_digests,
            authority,
            catalog_keys,
            continuation,
            created_at: (self.clock)(),
            body: crypto::seal(&body.encode(), &[&catalog.recipient()]),
        }
        .seal(signer))
    }

    /// The catalog keys by epoch, the present one first, to open what this
    /// device or a revision sealed with one of them.
    pub fn catalog_identities(&self) -> Vec<(u64, &Identity)> {
        let earlier = self.keys.earlier.iter().rev().map(|(n, _, c)| (*n, c));
        std::iter::once((self.state.access_epoch, &self.keys.catalog))
            .chain(earlier)
            .collect()
    }

    /// The scope access keys, the present one first.
    pub fn scope_identities(&self) -> Vec<&Identity> {
        let earlier = self.keys.earlier.iter().rev().map(|(_, s, _)| s);
        std::iter::once(&self.keys.scope_access)
            .chain(earlier)
            .collect()
    }

    /// Opens bytes that were sealed for the catalog key of any epoch.
    pub fn open_with_catalog(
        &self,
        sealed: &[u8],
        limit: usize,
    ) -> Result<zeroize::Zeroizing<Vec<u8>>> {
        let keys: Vec<&Identity> = self.catalog_identities().into_iter().map(|k| k.1).collect();
        crypto::open(sealed, &keys, limit)
    }

    /// What the apps show while the history stops before its end.
    pub fn warning(&self) -> Option<String> {
        self.stopped.as_ref().map(|s| {
            format!(
                "security warning: revision {} of device {} cannot be applied ({}); you see the vault as it was before, and nothing can be changed until a device with full access repairs the history",
                s.revision, s.device, s.reason
            )
        })
    }

    /// Reads the store again, as [`Session::open_on`] does.
    pub fn refresh(&mut self) -> Result<()> {
        let source = read_source(self.store.as_ref(), &self.state)?;
        let (store, state) = (self.store.clone(), self.state.clone());
        *self = Session::open_on(store, source, state, self.clock, Some(self))?;
        Ok(())
    }

    /// Reads the store again and verifies the new head.
    pub fn reload(&mut self) -> Result<()> {
        // On failure the session keeps the state it had, so that a caller
        // never saves a lost state.
        let source = match self.advance(read_source(self.store.as_ref(), &self.state)?) {
            Ok(()) => return Ok(()),
            Err(source) => source,
        };
        *self = Session::open_in(
            self.store.clone(),
            source,
            self.state.clone(),
            self.clock,
            Some(self),
            &Mode {
                at: None,
                read_only: self.stopped.is_some(),
                only_invalid: false,
            },
        )?;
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
            return Err(ArchiveError::auth(
                "only a device with full access writes a snapshot",
            ));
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
        let key = self
            .catalog_identities()
            .into_iter()
            .find(|(n, _)| *n == head.access_epoch)
            .ok_or_else(|| ArchiveError::wrong_key("this device lacks the keys of that epoch"))?
            .1;
        let image = crypto::seal(&image, &[&key.recipient()]);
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
            // The key of the image, which can be older than the present one.
            key_envelope: Some(Envelope::wrap(
                key,
                RecipientKind::Recovery,
                self.state.recovery_epoch,
                &crypto::Recipient::parse(&self.state.recovery_recipient)?,
            )),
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
        // A kit of a key that was replaced opens only what is older.
        let recipient = self
            .recovery
            .iter()
            .find(|(n, _)| *n == kit.recovery_epoch)
            .map(|(_, r)| crypto::Recipient::parse(r))
            .ok_or_else(|| {
                ArchiveError::wrong_key(
                    "this kit was replaced by a newer one; it does not open what was saved since",
                )
            })??;
        let challenge = Id::random();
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
        kit.bootstrap = Some(self.archive.bootstrap_record.clone());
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
        let mut attempt = 0;
        // Another device may have changed the vault since this one looked.
        while let Err(e) = self.commit(vec![op.clone()], std::slice::from_ref(&staged)) {
            attempt += 1;
            if attempt > 3 || !e.message.contains("staleHead") {
                return Err(e);
            }
            self.reload()?;
            if self.catalog.lookup(&Self::probe_path()).is_some() {
                return Ok(());
            }
        }
        self.state.probe_node = Some(id.hex());
        Ok(())
    }

    /// The live child of a folder with exactly this name.
    pub fn child(&self, parent: Id, name: &str) -> Option<Id> {
        self.catalog
            .children_like(parent, name)
            .into_iter()
            .rfind(|n| n.name == name.as_bytes() && !n.purged && !self.catalog.in_trash(n.id))
            .map(|n| n.id)
    }
}

/// The keys of this device for the archive layer, oldest epoch first.
pub(crate) fn keyring(state: &DeviceState, keys: &Keys) -> KeyRing {
    let scope = state.scope();
    KeyRing {
        recovery: Vec::new(),
        scope_access: keys
            .earlier
            .iter()
            .map(|(n, s, _)| (scope, *n, s.clone_identity()))
            .chain([(
                scope,
                state.access_epoch,
                keys.scope_access.clone_identity(),
            )])
            .collect(),
    }
}

/// The continuations on the verified chain, with the digest of the revision
/// that carries each. Verification refused those of other signers than owner
/// devices.
pub(crate) fn continuations<'a>(
    archive: &'a Archive,
    history: &'a History,
) -> impl Iterator<Item = (Digest, &'a Continuation)> {
    history.chain.iter().filter_map(|&i| {
        let digest = history.nodes[i].digest;
        let r = &archive.revisions.get(&digest)?.revision;
        r.continuation.as_ref().map(|c| (digest, c))
    })
}

/// Whether a history goes on from the last verified head of a device. The
/// head is part of it, or an owner declared the end that this device saw as
/// abandoned, in a revision that this device sees for the first time. A
/// continuation that it knew before excuses nothing: a later rollback would
/// show the same one. Nor does one of a device that was removed, also when
/// the store hides the removal.
pub(crate) fn follows(state: &DeviceState, archive: &Archive, history: &History) -> bool {
    let last = (state.last_head_number, state.head_digest());
    let on_chain = history
        .chain
        .iter()
        .map(|&i| &history.nodes[i])
        .any(|n| (n.number, n.digest) == last);
    on_chain || {
        let trusted = resolve::Trust::of(state, archive, history);
        continuations(archive, history).any(|(digest, c)| {
            c.abandoned_number >= last.0
                && !state.continuations.contains(&digest.hex())
                && trusted.signers.contains(&digest)
        })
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
