//! The shared folders of this computer. Each is a vault of its own, with a
//! daemon of its own below that of the person: its own journal, settings,
//! caches and jobs in `shared/<vault>` of the state folder. They share the
//! account session, the line of all transfers and one unlock.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use age::secrecy::{ExposeSecret, SecretString};
use drive_archive::catalog::NodeKind;
use drive_archive::crypto::Identity;
use drive_archive::kit::{Kit, KitFile};
use drive_archive::model::{caps, OpKind, Operation};
use drive_archive::{names, Id};
use drive_client::sharing::Role;
use drive_client::state::RecoveryStatus;
use drive_client::view::{commit_all, has_caps};
use drive_client::Session;
use drive_remote::{sharing, RemoteStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::daemon::{Daemon, Settings};
use crate::held::LOCKED;
use crate::keystore::{Opener, Under, Unlocked, UntestedKit};
use crate::paths::{write_private, Paths};
use crate::ring::{Entry, Ring};

/// The folder of the own vault that holds the recovery kits of the shared
/// folders (TeamSharing.recovery).
pub const KITS: &str = "Recovery keys of shared folders";

/// The computer has no keys of shared folders yet: the unlock passphrase
/// seals them. Its code on the local interface is `needsPassphrase`.
pub(crate) const NEEDS_PASSPHRASE: &str =
    "give the unlock passphrase of this computer; it seals the keys of the shared folders";
/// Its code is `tellRecovery`.
pub(crate) const TELL: &str =
    "what you put into this folder is covered by the recovery key of its owner: the owner can \
     read it, also later and without this service. Confirm that you know it";
const NOT_HERE: &str = "this computer does not hold that shared folder";
/// Between two tries to put a kit into the own vault.
const KIT_AGAIN: Duration = Duration::from_secs(30);

/// What this computer notes beside a shared folder. Nothing here is secret
/// from the service.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct About {
    service: String,
    token_file: PathBuf,
    /// The role of the invitation, for the time before the vault opens.
    role: String,
    /// The name of this device there.
    label: String,
    /// The person knows that the recovery key of the owner covers what they
    /// contribute.
    #[serde(default)]
    told: bool,
}

pub(crate) struct Share {
    pub daemon: Arc<Daemon>,
    dir: PathBuf,
    about: Mutex<About>,
    /// How the last request to join ended, or why the folder does not open.
    said: Mutex<Option<String>>,
    /// The name, with the revision that it was read at.
    named: Mutex<Option<(u64, String)>>,
    kit_at: Mutex<Option<Instant>>,
    /// The code that an owner device has to type, and when it ends, while
    /// this device asks to join.
    asked: Mutex<Option<(String, u64)>>,
}

impl Share {
    fn asked(&self) -> Option<(String, u64)> {
        self.asked.lock().expect("asked").clone()
    }

    fn about(&self) -> About {
        self.about.lock().expect("about").clone()
    }

    fn change_about(&self, f: impl FnOnce(&mut About)) -> Result<(), String> {
        let mut a = self.about.lock().expect("about");
        let mut next = a.clone();
        f(&mut next);
        write_about(&self.dir, &next)?;
        *a = next;
        Ok(())
    }

    fn say(&self, what: Option<String>) {
        *self.said.lock().expect("said") = what;
    }

    /// The name from the verified catalog.
    fn name(&self) -> Option<String> {
        let s = self.daemon.last().ok()?;
        let mut named = self.named.lock().expect("named");
        if named.as_ref().is_none_or(|n| n.0 != s.head().0) {
            let name = drive_client::view::name_of_vault(&s)?;
            *named = Some((s.head().0, name));
        }
        named.as_ref().map(|n| n.1.clone())
    }

    fn state(&self) -> &'static str {
        if self.daemon.paths.removed().exists() {
            "removed"
        } else if self.daemon.paths.keystore().exists() {
            "here"
        } else if self.asked().is_some() {
            "joining"
        } else {
            "askAgain"
        }
    }
}

fn write_about(dir: &Path, a: &About) -> Result<(), String> {
    let text = serde_json::to_vec(a).expect("it serializes");
    write_private(&dir.join("share.json"), &text)
}

/// The shared folders below one daemon.
#[derive(Default)]
pub(crate) struct Shares {
    parent: Option<Weak<Daemon>>,
    list: Mutex<BTreeMap<String, Arc<Share>>>,
    /// The folders that did not open at the start, and why.
    broken: Mutex<BTreeMap<String, String>>,
    ring: Mutex<Option<Ring>>,
    /// Why the keys stayed closed at the last unlock.
    ring_problem: Mutex<Option<String>>,
    /// One folder is made, joined or removed at a time.
    changing: Mutex<()>,
    pub(crate) moves: Mutex<crate::moves::Moves>,
}

impl Shares {
    pub fn below(parent: Option<&Arc<Daemon>>) -> Self {
        Self {
            parent: parent.map(Arc::downgrade),
            ..Self::default()
        }
    }

    pub fn parent(&self) -> Option<Arc<Daemon>> {
        self.parent.as_ref()?.upgrade()
    }

    pub fn all(&self) -> Vec<Arc<Share>> {
        let list = self.list.lock().expect("shares");
        list.values().cloned().collect()
    }

    pub fn daemons(&self) -> Vec<Arc<Daemon>> {
        self.all().iter().map(|s| s.daemon.clone()).collect()
    }

    pub fn get(&self, vault: &str) -> Result<Arc<Share>, String> {
        let list = self.list.lock().expect("shares");
        list.get(vault).cloned().ok_or_else(|| NOT_HERE.into())
    }
}

/// A kit file of the own vault: its name says which vault and key it is for.
fn kit_mark(vault: &str, epoch: u64) -> String {
    format!("({}, key {epoch}).kit", &vault[..12])
}

fn open_kit(text: &str) -> Result<Kit, String> {
    match Kit::parse(text).map_err(|e| e.message)? {
        KitFile::Open(k) => Ok(k),
        _ => Err("the kept kit is protected with a passphrase".into()),
    }
}

/// The kept kit of one key, if the own vault has it.
fn find_kit(s: &Session, vault: &str, epoch: u64) -> Option<Id> {
    let dir = s.catalog.lookup(&format!("/{KITS}"))?;
    let mark = kit_mark(vault, epoch);
    let mut there = s.catalog.children(dir).into_iter();
    let n = there.find(|n| {
        n.kind == NodeKind::File
            && !n.purged
            && n.trashed.is_none()
            && n.name_text().ends_with(&mark)
    })?;
    Some(n.id)
}

fn read_kit_file(s: &Session, id: Id) -> Result<Kit, String> {
    let v = s.catalog.nodes.get(&id).and_then(|n| n.current_version());
    let v = v.ok_or("the kept kit has no content")?;
    let text = Zeroizing::new(s.read_version(v).map_err(|e| e.message)?);
    let text = std::str::from_utf8(&text).map_err(|_| "the kept kit is damaged")?;
    open_kit(text)
}

impl Daemon {
    fn shares_dir(&self) -> PathBuf {
        self.paths.state.join("shared")
    }

    fn ring_file(&self) -> PathBuf {
        self.shares_dir().join("keys.sealed")
    }

    pub(crate) fn has_ring(&self) -> bool {
        self.shares.parent.is_none() && self.ring_file().exists()
    }

    fn ring(&self) -> MutexGuard<'_, Option<Ring>> {
        self.shares.ring.lock().expect("ring")
    }

    pub(crate) fn ring_open(&self) -> bool {
        self.ring().is_some()
    }

    /// The key that also seals the record of a move.
    pub(crate) fn ring_key(&self) -> Result<Identity, String> {
        let ring = self.ring();
        Ok(ring.as_ref().ok_or(LOCKED)?.key().clone_identity())
    }

    /// Whether there is something open here: the own vault, or the shared
    /// folders of a computer without one.
    pub(crate) fn is_open(&self) -> bool {
        !self.is_locked() || !self.paths.keystore().exists() && self.ring_open()
    }

    /// What the keyring of the session opens: the own vault, or the keys of
    /// the shared folders where there is none.
    pub(crate) fn keyring_file(&self) -> PathBuf {
        if self.paths.keystore().exists() || !self.has_ring() {
            self.paths.keyring()
        } else {
            self.shares_dir().join("keyring.json")
        }
    }

    /// The one service of this computer, once it holds a vault of it.
    pub(crate) fn used_service(&self) -> Option<String> {
        let own = self.settings().ok().map(|s| s.service);
        own.or_else(|| Some(self.shares.all().first()?.about().service))
    }

    /// One passphrase opens everything here: that of a further vault has to
    /// be the same.
    pub(crate) fn same_passphrase(&self, typed: &SecretString) -> Result<(), String> {
        if !self.has_ring() {
            return Ok(());
        }
        crate::ring::sealed_key(&self.ring_file())?
            .check(typed.clone())
            .map_err(|_| {
                "this computer has an unlock passphrase already, for its shared folders; give \
                 the same one"
                    .to_string()
            })
    }

    /// Opens the keys of the shared folders after the own vault opened, and
    /// then the folders beside this call.
    pub(crate) fn open_ring(&self, typed: Option<SecretString>) {
        if !self.has_ring() {
            return;
        }
        let era = self.era().number();
        let path = self.ring_file();
        let linked = self.read_keys(|k| Ok(k.contents.ring.clone())).ok();
        let key = linked.flatten().and_then(|t| Identity::parse(&t).ok());
        let mut opened = key.map(|k| Ring::open(&path, Opener::Key(k)));
        if !matches!(opened, Some(Ok(_))) {
            if let Some(p) = typed {
                opened = Some(Ring::open(&path, Opener::Passphrase(p)));
            }
        }
        let problem = match opened {
            Some(Ok(r)) => {
                self.take_ring(era, r);
                self.link_ring().err()
            }
            Some(Err(e)) => Some(e),
            None => Some("type the unlock passphrase once to open the shared folders".into()),
        };
        *self.shares.ring_problem.lock().expect("ring") = problem;
    }

    pub(crate) fn unlock_ring(&self, with: Opener) -> Result<Value, String> {
        let era = self.era().number();
        let ring = Ring::open(&self.ring_file(), with)?;
        let _ = fs::remove_file(self.paths.held());
        self.take_ring(era, ring);
        *self.shares.ring_problem.lock().expect("ring") = None;
        if !self.ring_open() {
            return Err("the device was locked again meanwhile".into());
        }
        self.wake();
        Ok(json!({ "unlocked": true, "online": true, "note": null }))
    }

    /// Keeps the open keys, unless the device was locked since `era`.
    fn take_ring(&self, era: u64, ring: Ring) {
        {
            let mut r = self.ring();
            if self.era().number() != era {
                return;
            }
            *r = Some(ring);
        }
        self.load_moves();
        for share in self.shares.all() {
            let key = self.key_of(&share);
            std::thread::spawn(move || open_share(&share, key));
        }
    }

    /// The own vault keeps the key of the ring, for an unlock through the
    /// keyring.
    fn link_ring(&self) -> Result<(), String> {
        let Some(text) = self.ring().as_ref().map(Ring::key_text) else {
            return Ok(());
        };
        if self.is_locked() || self.read_keys(|k| Ok(k.contents.ring.as_ref() == Some(&text)))? {
            return Ok(());
        }
        self.change_keys(|k, _| {
            k.contents.ring = Some(text);
            Ok(())
        })
    }

    /// Replaces the passphrase of the ring. `old` is checked where the own
    /// vault did not do it.
    pub(crate) fn ring_passphrase(
        &self,
        old: Option<SecretString>,
        new: SecretString,
    ) -> Result<(), String> {
        let path = self.ring_file();
        if let Some(old) = old {
            crate::ring::sealed_key(&path)?.check(old)?;
        }
        self.ring()
            .as_mut()
            .ok_or(LOCKED)?
            .reseal(&path, new)
            .map_err(|e| format!("the shared folders keep the former passphrase: {e}"))?;
        self.link_ring()?;
        // The former key opens nothing any more.
        let file = self.shares_dir().join("keyring.json");
        if file.exists() && crate::keyring::keep(&file, &self.ring_key()?).is_err() {
            let _ = crate::keyring::forget(&file);
        }
        Ok(())
    }

    /// The keys of the shared folders, made at the first one.
    fn ensure_ring(&self, typed: Option<SecretString>) -> Result<(), String> {
        if self.ring_open() {
            return Ok(());
        }
        if self.has_ring() {
            return Err(LOCKED.into());
        }
        let p = typed
            .filter(|p| !p.expose_secret().is_empty())
            .ok_or(NEEDS_PASSPHRASE)?;
        if self.paths.keystore().exists() {
            self.read_keys(|k| Ok(k.sealed_key()))?.check(p.clone())?;
        }
        let era = self.era().number();
        private_dir(&self.shares_dir())?;
        let ring = Ring::create(&self.ring_file(), p)?;
        let _ = fs::remove_file(self.paths.held());
        self.take_ring(era, ring);
        self.link_ring()
    }

    /// Locks the own vault and every shared folder.
    pub fn lock_all(&self) -> Result<Value, String> {
        self.lock_all_as(b"")
    }

    /// The same, with a word for who asked; see `screen`.
    pub(crate) fn lock_all_as(&self, by: &[u8]) -> Result<Value, String> {
        let mut r = self.lock_as(by);
        *self.ring() = None;
        self.shares.moves.lock().expect("moves").evict();
        for d in self.shares.daemons() {
            let one = d.lock();
            if let (Ok(all), Ok(one)) = (&mut r, &one) {
                for k in ["waiting", "staged"] {
                    let sum = all[k].as_u64().unwrap_or(0) + one[k].as_u64().unwrap_or(0);
                    all[k] = sum.into();
                }
            }
            if r.is_ok() && one.is_err() {
                r = one;
            }
        }
        r
    }

    // -- The folders of this computer ---------------------------------------

    fn share_paths(&self, vault: &str) -> Paths {
        Paths {
            state: self.shares_dir().join(vault),
            runtime: self.paths.runtime.join(format!("shared-{}", &vault[..12])),
        }
    }

    /// Opens the daemons of the folders that are here.
    pub(crate) fn open_shares(self: &Arc<Self>) {
        let Ok(list) = fs::read_dir(self.shares_dir()) else {
            return;
        };
        for e in list.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if Id::parse_hex(&name).is_err() || !e.path().is_dir() {
                continue;
            }
            let about = fs::read(e.path().join("share.json"))
                .map_err(|e| e.to_string())
                .and_then(|t| serde_json::from_slice(&t).map_err(|e| e.to_string()));
            let opened = about.and_then(|a| self.open_one(&name, a));
            if let Err(e) = opened {
                eprintln!("the shared folder {name} did not open: {e}");
                let mut broken = self.shares.broken.lock().expect("broken");
                broken.insert(name, e);
            }
        }
    }

    fn open_one(self: &Arc<Self>, vault: &str, about: About) -> Result<Arc<Share>, String> {
        let paths = self.share_paths(vault);
        private_dir(&self.shares_dir())?;
        private_dir(&paths.state)?;
        write_about(&paths.state, &about)?;
        let daemon = Daemon::open_below(paths.clone(), Some(self))?;
        let share = Arc::new(Share {
            daemon: daemon.clone(),
            dir: paths.state,
            about: Mutex::new(about),
            said: Mutex::default(),
            named: Mutex::default(),
            kit_at: Mutex::default(),
            asked: Mutex::default(),
        });
        let mut list = self.shares.list.lock().expect("shares");
        list.insert(vault.into(), share.clone());
        drop(list);
        std::thread::spawn(move || daemon.run_scheduler());
        Ok(share)
    }

    fn key_of(&self, share: &Share) -> Option<String> {
        let vault = share.dir.file_name()?.to_str()?;
        let ring = self.ring();
        Some(ring.as_ref()?.folders().get(vault)?.key.clone())
    }

    /// A key for the keystore of a folder, saved before anything needs it.
    fn new_key(&self, vault: &str) -> Result<String, String> {
        let mut ring = self.ring();
        let ring = ring.as_mut().ok_or(LOCKED)?;
        if let Some(e) = ring.folders().get(vault) {
            return Ok(e.key.clone());
        }
        let key = Identity::generate().secret().expose_secret().to_string();
        let entry = Entry {
            key: key.clone(),
            name: None,
        };
        ring.change(&self.ring_file(), |f| {
            f.insert(vault.into(), entry);
        })?;
        Ok(key)
    }

    /// Takes a folder off this computer: its keys, caches and jobs. Files
    /// that were downloaded stay, and nothing of another vault is touched.
    fn drop_share(&self, vault: &str) -> Result<(), String> {
        let share = self.shares.get(vault)?;
        let _ = share.daemon.pair_cancel();
        share.daemon.erase()?;
        if let Some(ring) = self.ring().as_mut() {
            ring.change(&self.ring_file(), |f| {
                f.remove(vault);
            })?;
        }
        share.daemon.ended.store(true, Ordering::SeqCst);
        share.daemon.wake();
        self.shares.list.lock().expect("shares").remove(vault);
        let _ = fs::remove_dir_all(&share.daemon.paths.runtime);
        fs::remove_dir_all(&share.dir).map_err(|e| format!("{}: {e}", share.dir.display()))
    }

    /// The service and the account session that a request names, or those
    /// that this computer uses.
    pub(crate) fn account_at(&self, req: &Value) -> Result<Settings, String> {
        let used = self.used_service();
        let named = req["service"].as_str().map(|s| s.trim_end_matches('/'));
        let service = match (named, &used) {
            (Some(n), Some(u)) if u.trim_end_matches('/') != n => {
                return Err(format!(
                    "this computer uses {u}, and one computer uses one service"
                ))
            }
            (Some(n), _) => n.to_string(),
            (None, Some(u)) => u.clone(),
            (None, None) => self.account()["service"]
                .as_str()
                .ok_or("sign in to the service first")?
                .to_string(),
        };
        crate::account::private_address(&service)?;
        let token_file = match req["tokenFile"].as_str() {
            Some(f) => f.into(),
            None => match self.settings() {
                Ok(s) => s.token_file,
                Err(_) => match self.shares.all().first() {
                    Some(s) => s.about().token_file,
                    None => crate::account::token_file(&self.paths),
                },
            },
        };
        Ok(Settings {
            service,
            token_file,
            vault: String::new(),
        })
    }

    /// The own vault, when this device may add to it as its owner.
    fn own_vault(&self) -> Result<Arc<Session>, String> {
        if !self.paths.keystore().exists() {
            return Err(
                "make your own vault first: the recovery key of a shared folder is kept in it"
                    .into(),
            );
        }
        let s = self.last()?;
        if s.keys.owner.is_none() || !has_caps(&s, caps::MANAGE) || s.own_person().is_some() {
            return Err("only an owner device of your own vault makes a shared folder".into());
        }
        Ok(s)
    }

    // -- Commands --------------------------------------------------------------

    /// Makes an empty shared folder: a vault of its own whose kit goes into
    /// the own vault.
    pub fn share_create(
        self: &Arc<Self>,
        req: &Value,
        name: &str,
        typed: Option<SecretString>,
    ) -> Result<Value, String> {
        let _one = self.shares.changing.lock().expect("changing");
        let name = name.trim();
        names::check(name.as_bytes())
            .map_err(|p| format!("{name:?} is no name for a folder: {}", p.text()))?;
        let own = self.own_vault()?;
        self.ensure_ring(typed)?;
        let settings = self.account_at(req)?;
        let label = own.state.device_label.clone();
        let mut remote = Self::remote(&settings, None)?;
        remote.new_shared = true;
        let created = drive_client::create_vault(&remote, &label, drive_client::system_clock)
            .map_err(|e| e.message)?;
        let vault = created.state.vault_id.clone();
        let key = self.new_key(&vault)?;
        let about = About {
            service: settings.service.clone(),
            token_file: settings.token_file.clone(),
            role: "owner".into(),
            label,
            told: true,
        };
        let share = self.open_one(&vault, about)?;
        let d = &share.daemon;
        let mut unlocked =
            Unlocked::create(&d.paths.keystore(), created.state, Under::Key(key.clone()))?;
        unlocked.contents.kit = Some(UntestedKit {
            text: created.kit.render(None, None),
            protected: false,
        });
        unlocked.save(&d.paths.keystore())?;
        write_settings(d, &settings, &vault)?;
        d.admit(&d.era(), unlocked)?;
        d.fresh().map_err(|e| e.message)?;
        // The folder is there: what fails now is said and done again later.
        let named = d.view("nameVault", &json!({ "name": name })).err();
        // It lies in the same storage, so what the owner agreed to for the own
        // vault holds for it. Without this the storage page asks.
        if let Ok(choice) =
            self.reading(|s, _| drive_remote::profile::choice(s).map_err(|e| e.message))
        {
            if let Some(id) = choice.id.as_deref().filter(|_| choice.agreed) {
                let _ = d.set_profile(&crate::profile::Chosen { id, agreed: true });
            }
        }
        let kit = self.keep_kit(&share).err();
        self.note_name(&share);
        self.wake();
        Ok(json!({ "vault": vault, "name": name, "nameProblem": named, "kitProblem": kit }))
    }

    /// Puts the kit of a new shared folder into the own vault, reads it back
    /// and proves it. People can be invited only after that.
    fn keep_kit(&self, share: &Share) -> Result<(), String> {
        let d = &share.daemon;
        let kept = d.read_keys(|k| Ok(k.contents.kit.clone()))?;
        let s = d.last()?;
        let kit = match kept {
            Some(k) => self.store_kit(share, &open_kit(&k.text)?)?,
            None if s.state.status == RecoveryStatus::RecoveryReady => return Ok(()),
            // Another device of the owner put it there.
            None => {
                let own = self.own_vault()?;
                let id = find_kit(&own, &s.state.vault_id, s.state.recovery_epoch)
                    .ok_or("the recovery key of this folder is not in your own vault")?;
                read_kit_file(&own, id)?
            }
        };
        d.prove_kit(kit).map(|_| ())
    }

    /// Writes a kit into the own vault, unless it is there, and gives back
    /// what the vault now holds.
    fn store_kit(&self, share: &Share, kit: &Kit) -> Result<Kit, String> {
        self.own_vault()?;
        let vault = kit.vault_id.hex();
        let name = share.name().unwrap_or_else(|| "Shared folder".into());
        let file = format!("{name} {}", kit_mark(&vault, kit.recovery_epoch));
        let text = Zeroizing::new(kit.render(None, None));
        self.owner_session(|s, _| {
            if find_kit(s, &vault, kit.recovery_epoch).is_none() {
                let at = drive_client::system_clock() as i64 * 1_000_000_000;
                let staged = s
                    .stage_bytes(text.as_bytes(), at, &file)
                    .map_err(|e| e.message)?;
                let (fresh, node) = (Id::random(), Id::random());
                let (version, digest) = (staged.version_id, staged.manifest_digest);
                commit_all(s, &[staged], |s| {
                    let mut ops = Vec::new();
                    let dir = match s.catalog.lookup(&format!("/{KITS}")) {
                        Some(id) if s.catalog.nodes[&id].kind == NodeKind::Folder => id,
                        _ => {
                            s.check_name(s.state.root(), KITS.as_bytes(), None, &[])?;
                            let mut op = Operation::new(OpKind::CreateFolder, fresh);
                            op.parent_id = Some(s.state.root());
                            op.name = Some(KITS.into());
                            ops.push(op);
                            fresh
                        }
                    };
                    let mut op = Operation::new(OpKind::CreateFile, node);
                    op.parent_id = Some(dir);
                    op.name = Some(file.clone().into_bytes());
                    op.version_id = Some(version);
                    op.manifest_digest = Some(digest);
                    ops.push(op);
                    Ok(ops)
                })
                .map_err(|e| e.message)?;
            }
            // From the service, not from memory.
            s.reload().map_err(|e| e.message)?;
            let id = find_kit(s, &vault, kit.recovery_epoch).ok_or("the kit was not stored")?;
            read_kit_file(s, id)
        })
    }

    /// Gives a shared folder a new recovery key. The new kit is in the own
    /// vault before the key counts; the earlier one stays there. It goes on
    /// where an earlier call stopped.
    pub fn share_recovery_key(&self, vault: &str) -> Result<Value, String> {
        let share = self.shares.get(vault)?;
        let d = &share.daemon;
        self.own_vault()?;
        let step = d.recovery_key()?["step"].as_str().unwrap_or("").to_string();
        let kit = if step == "cover" {
            let s = d.last()?;
            let newest = s.recovery.last().map_or(s.state.recovery_epoch, |r| r.0);
            let epoch = (s.state.recovery_change.as_ref()).map_or(newest, |c| c.epoch);
            let own = self.last()?;
            let id = find_kit(&own, vault, epoch).ok_or(
                "the new kit is not in your own vault; begin again on the device that made it",
            )?;
            read_kit_file(&own, id)?
        } else {
            let kit = d.owner_session(|s, remote| {
                let c = remote.coverage(s.state.vault()).map_err(|e| e.message)?;
                let at = c.targets.iter().map(|t| t.location.clone()).collect();
                s.begin_recovery_change(at).map_err(|e| e.message)
            })?;
            let kit = self.store_kit(&share, &kit)?;
            self.fault("share-kit-stored");
            d.owner_session(|s, _| s.test_recovery_kit(&kit).map_err(|e| e.message))?;
            kit
        };
        while d
            .owner_session(|s, _| s.continue_recovery_change(50).map_err(|e| e.message))?
            .outstanding
            > 0
        {}
        let text = Zeroizing::new(kit.render(None, None));
        let epoch = kit.recovery_epoch;
        let probe = d.owner_session(|s, _| {
            s.finish_recovery_change(Some(kit)).map_err(|e| e.message)?;
            Ok(s.probe_bytes())
        })?;
        d.kit_against_roots(&text, &probe)?;
        Ok(json!({ "vault": vault, "epoch": epoch }))
    }

    /// Invites a person. The answer has the code, which nobody can see again.
    pub fn share_invite(&self, vault: &str, name: &str, role: &str) -> Result<Value, String> {
        let share = self.shares.get(vault)?;
        let role = Role::parse(role).map_err(|e| e.message)?;
        if share.daemon.last()?.own_person().is_none() {
            self.keep_kit(&share).map_err(|e| {
                format!("before anybody joins, the recovery key of the folder has to be in your own vault: {e}")
            })?;
        }
        let service = share.about().service;
        share.daemon.owner_session(|s, remote| {
            let i = s.invite(name, role).map_err(|e| e.message)?;
            let made = remote.invite(s.state.vault(), &i).map_err(|e| e.message)?;
            Ok(
                json!({ "code": i.code(), "member": i.member.hex(), "role": role.word(),
                       "expiresAt": made.expires_at, "service": service }),
            )
        })
    }

    pub fn share_people(&self, vault: &str) -> Result<Value, String> {
        let share = self.shares.get(vault)?;
        share
            .daemon
            .reading(|s, remote| sharing::people(s, remote).map_err(|e| e.message))
    }

    pub fn share_remove(&self, vault: &str, member: &str) -> Result<Value, String> {
        let member = Id::parse_hex(member).map_err(|e| e.message)?;
        let share = self.shares.get(vault)?;
        let ended = share.daemon.owner_session(|s, remote| {
            sharing::remove_person(s, remote, member).map_err(|e| e.message)
        })?;
        Ok(json!({ "removed": member.hex(), "devices": ended }))
    }

    /// The shared folders of the account that this computer does not hold.
    pub fn share_offers(&self, req: &Value) -> Result<Value, String> {
        let settings = self.account_at(req)?;
        let list = Self::remote(&settings, None)?
            .memberships()
            .map_err(|e| e.message)?;
        let offers: Vec<Value> = list
            .iter()
            .filter(|m| m.shared && self.shares.get(&m.vault_id).is_err())
            .map(|m| json!({ "vault": m.vault_id, "role": m.role }))
            .collect();
        Ok(json!({ "offers": offers }))
    }

    /// Asks to join a shared folder with this device: with the code of an
    /// invitation, or as a further device of somebody who is a member. An
    /// owner device types the fingerprint of the answer.
    pub fn share_join(
        self: &Arc<Self>,
        req: &Value,
        typed: Option<SecretString>,
    ) -> Result<Value, String> {
        let _one = self.shares.changing.lock().expect("changing");
        self.ensure_ring(typed)?;
        let settings = self.account_at(req)?;
        let remote: RemoteStore = Self::remote(&settings, None)?;
        let m = match (req["code"].as_str(), req["vault"].as_str()) {
            (Some(code), _) => remote.accept_invitation(code).map_err(|e| e.message)?,
            (None, Some(vault)) => {
                let list = remote.memberships().map_err(|e| e.message)?;
                let mut of = list.into_iter().filter(|m| m.shared);
                of.find(|m| m.vault_id == vault)
                    .ok_or("your account has no access to that shared folder")?
            }
            _ => return Err("the request needs the code of an invitation".into()),
        };
        // The answer of the service names a folder on this disk.
        let id = Id::parse_hex(&m.vault_id).map_err(|e| e.message)?;
        let vault = id.hex();
        let role = match m.role.as_str() {
            "owner" => "owner",
            r => Role::parse(r).map_err(|e| e.message)?.word(),
        };
        let label = req["label"]
            .as_str()
            .map(str::trim)
            .filter(|l| !l.is_empty());
        let label = label.unwrap_or("computer").to_string();
        if let Ok(old) = self.shares.get(&vault) {
            if old.daemon.paths.keystore().exists() {
                return Err("this computer holds that shared folder already".into());
            }
            // A removal is over once the owner invited the person again.
            if old.daemon.paths.removed().exists() {
                self.drop_share(&vault)?;
            }
        }
        let key = self.new_key(&vault)?;
        let share = match self.shares.get(&vault) {
            Ok(s) => {
                s.change_about(|a| {
                    a.role = role.into();
                    a.label = label.clone();
                })?;
                s
            }
            Err(_) => self.open_one(
                &vault,
                About {
                    service: settings.service.clone(),
                    token_file: settings.token_file.clone(),
                    role: role.into(),
                    label: label.clone(),
                    told: role == "owner" || role == "read",
                },
            )?,
        };
        share.say(None);
        let asks = match role {
            "owner" => drive_client::pairing::PAIRABLE,
            r => Role::parse(r).expect("checked").caps(),
        };
        let mut r = share.daemon.ask_to_join(
            &settings.service,
            &settings.token_file,
            &label,
            Under::Key(key),
            asks,
            Some(id),
        )?;
        *share.asked.lock().expect("asked") = Some((
            r["fingerprint"].as_str().unwrap_or("").into(),
            r["expiresAt"].as_u64().unwrap_or(0),
        ));
        r["vault"] = json!(vault);
        r["role"] = json!(role);
        r["notice"] = json!(matches!(role, "contribute" | "manage").then_some(TELL));
        self.wake();
        Ok(r)
    }

    /// The person read [`TELL`].
    pub fn share_told(&self, vault: &str) -> Result<Value, String> {
        self.shares.get(vault)?.change_about(|a| a.told = true)?;
        Ok(json!({ "told": true }))
    }

    /// Gives up the membership, and takes the folder off this computer.
    pub fn share_leave(&self, vault: &str) -> Result<Value, String> {
        let _one = self.shares.changing.lock().expect("changing");
        let share = self.shares.get(vault)?;
        let about = share.about();
        if about.role == "owner" {
            return Err("this folder is yours; remove the people instead of leaving".into());
        }
        if self.moves_use(vault) {
            return Err("a move with this folder is not finished; cancel it first".into());
        }
        let settings = Settings {
            service: about.service,
            token_file: about.token_file,
            vault: vault.into(),
        };
        let id = Id::parse_hex(vault).map_err(|e| e.message)?;
        match Self::remote(&settings, None)?.leave(id) {
            // The owner was faster.
            Err(e) if e.message.contains("notFound") => {}
            r => r.map_err(|e| e.message)?,
        }
        self.drop_share(vault)?;
        Ok(json!({ "left": vault }))
    }

    /// Takes a folder off the list that this computer has no access to: after
    /// a removal, or instead of waiting for an approval.
    pub fn share_forget(&self, vault: &str) -> Result<Value, String> {
        let _one = self.shares.changing.lock().expect("changing");
        let share = self.shares.get(vault)?;
        if share.state() == "here" {
            return Err("this computer has access to the folder; leave it instead".into());
        }
        self.drop_share(vault)?;
        Ok(json!({ "forgotten": vault }))
    }

    /// Whether the person knows who can read what goes into a folder.
    pub(crate) fn check_told(&self, vault: &str) -> Result<(), String> {
        let share = self.shares.get(vault)?;
        if share.about().told {
            Ok(())
        } else {
            Err(TELL.into())
        }
    }

    // -- State and care ----------------------------------------------------------

    pub(crate) fn shares_status(&self) -> Value {
        let names: BTreeMap<String, Option<String>> = {
            let ring = self.ring();
            let of = ring.as_ref().into_iter().flat_map(|r| r.folders());
            of.map(|(v, e)| (v.clone(), e.name.clone())).collect()
        };
        let list = self.shares.list.lock().expect("shares").clone();
        let mut out: Vec<Value> = list
            .iter()
            .map(|(vault, share)| {
                let d = &share.daemon;
                let about = share.about();
                let s = d.last().ok();
                let person = s.as_ref().and_then(|s| s.own_person());
                let role = match (&s, &person) {
                    (Some(_), Some(p)) => p.2.word().to_string(),
                    (Some(_), None) => "owner".into(),
                    _ => about.role.clone(),
                };
                let warning = d.warning.lock().expect("warning").clone();
                let counts = d.journal().counts().unwrap_or_default();
                let counts: BTreeMap<String, u64> = counts.into_iter().collect();
                let asked = share.asked();
                json!({
                    "vault": vault,
                    "name": share.name().or_else(|| names.get(vault).cloned().flatten()),
                    "state": share.state(),
                    "mine": role == "owner",
                    "role": role,
                    "mayChange": s.as_ref().is_some_and(|s| has_caps(s, caps::CONTRIBUTE)),
                    // It invites, approves and removes people.
                    "mayManage": s.as_ref().is_some_and(|s| {
                        s.keys.owner.is_some() && has_caps(s, caps::MANAGE)
                    }),
                    "told": about.told,
                    "locked": d.is_locked(),
                    "online": s.is_some() && !d.away.load(Ordering::SeqCst),
                    "head": s.as_ref().map(|s| s.head().0),
                    "jobs": counts,
                    // The files of this computer that belong to the folder.
                    "mount": d.mount_state(),
                    "syncs": d.sync_states(false).unwrap_or_default(),
                    "fingerprint": asked.as_ref().map(|a| a.0.clone()),
                    "expiresAt": asked.map(|a| a.1),
                    "problem": share.said.lock().expect("said").clone(),
                    "securityWarning": warning,
                    // The kit is not in the own vault yet.
                    "kitMissing": role == "owner" && s.as_ref().is_some_and(|s| {
                        s.state.status != RecoveryStatus::RecoveryReady
                    }),
                })
            })
            .collect();
        for (vault, e) in self.shares.broken.lock().expect("broken").iter() {
            out.push(json!({ "vault": vault, "state": "broken", "problem": e, "locked": true }));
        }
        let key = |v: &Value| v["name"].as_str().unwrap_or("").to_lowercase();
        out.sort_by_key(key);
        json!(out)
    }

    pub(crate) fn shares_problem(&self) -> Option<String> {
        self.shares.ring_problem.lock().expect("ring").clone()
    }

    fn note_name(&self, share: &Share) {
        let (Some(name), Some(vault)) = (share.name(), share.daemon.vault_id()) else {
            return;
        };
        if let Some(ring) = self.ring().as_mut() {
            let known = ring.folders().get(&vault);
            if known.is_some_and(|e| e.name.as_ref() != Some(&name)) {
                let _ = ring.change(&self.ring_file(), |f| {
                    if let Some(e) = f.get_mut(&vault) {
                        e.name = Some(name);
                    }
                });
            }
        }
    }

    /// What the shared folders wait for, beside the scheduler.
    pub(crate) fn shares_due(self: &Arc<Self>) {
        if self.shares.list.lock().expect("shares").is_empty() {
            return;
        }
        self.beside("shares", |me| {
            for share in me.shares.all() {
                me.care(&share);
            }
        });
        self.moves_due();
    }

    fn care(&self, share: &Arc<Share>) {
        let d = &share.daemon;
        d.worker
            .store(self.worker.load(Ordering::Relaxed), Ordering::Relaxed);
        if let Some(asked) = share.asked() {
            let (ended, say) = match d.pair_status() {
                Ok(r) => match r["state"].as_str() {
                    Some("paired") => (true, None),
                    Some("pending") => (false, None),
                    other => {
                        let how = other.unwrap_or("closed");
                        (true, Some(format!("the request is {how}; ask again")))
                    }
                },
                // Nothing that this device could still finish.
                Err(e) if drive_client::system_clock() >= asked.1 => (true, Some(e)),
                Err(e) => (false, Some(e)),
            };
            share.say(say);
            let mut now = share.asked.lock().expect("asked");
            // Not when the person asked again meanwhile.
            if ended && now.as_ref() == Some(&asked) {
                *now = None;
            }
            return;
        }
        if share.state() == "removed" {
            // Its key goes too. The entry stays until the person saw it.
            let vault = share.dir.file_name().and_then(|n| n.to_str());
            if let (Some(vault), Some(ring)) = (vault, self.ring().as_mut()) {
                if ring.folders().contains_key(vault) {
                    let _ = ring.change(&self.ring_file(), |f| {
                        f.remove(vault);
                    });
                }
            }
            return;
        }
        if d.is_locked() {
            if d.paths.keystore().exists() && share.said.lock().expect("said").is_none() {
                open_share(share, self.key_of(share));
            }
            return;
        }
        self.note_name(share);
        let Ok(s) = d.last() else { return };
        let mine = s.keys.owner.is_some() && s.own_person().is_none();
        if mine && s.state.status != RecoveryStatus::RecoveryReady && self.last().is_ok() {
            let mut at = share.kit_at.lock().expect("kit");
            if at.is_none_or(|t| t.elapsed() > KIT_AGAIN) {
                *at = Some(Instant::now());
                if let Err(e) = self.keep_kit(share) {
                    eprintln!("the recovery key of a shared folder waits: {e}");
                }
            }
        }
    }
}

/// Opens one folder with its key. A lock that came since takes the key away
/// first and ends the era then, so nothing opens after it.
fn open_share(share: &Share, key: Option<String>) {
    let d = &share.daemon;
    if !d.is_locked() || !d.paths.keystore().exists() {
        return;
    }
    let era = d.era();
    // Asked again: the key that was given may be from before a lock.
    let Some(p) = d.shares.parent() else { return };
    let Some(key) = key.and(p.key_of(share)) else {
        return;
    };
    let opened = Identity::parse(&key)
        .map_err(|e| e.message)
        .and_then(|k| d.unlock_with(era, Opener::Key(k)));
    share.say(opened.err().filter(|_| p.ring_open()));
}

pub(crate) fn write_settings(d: &Daemon, s: &Settings, vault: &str) -> Result<(), String> {
    let s = Settings {
        vault: vault.into(),
        ..s.clone()
    };
    write_private(
        &d.paths.settings(),
        &serde_json::to_vec(&s).expect("settings"),
    )
}

pub(crate) fn private_dir(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))
}
