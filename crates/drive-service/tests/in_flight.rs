//! What arrives while the service is at work on storage: a commit between
//! two deletions of a plan (GarbageCollection.execution), and a revocation
//! during the write of a segment (UploadSession.rules). The service runs
//! inside the test, on a target that the test can hold. Needs
//! DRIVE_TEST_DATABASE_URL; see `common`.

mod common;

use std::fs;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use common::*;
use drive_archive::crypto::Identity;
use drive_archive::model::{caps, segment_object_bound, OpKind, Operation};
use drive_archive::{layout, Id};
use drive_client::Session;
use drive_protocol::plan::{DeletionPlan, Locator};
use drive_service::storage::{ObjectStat, StorageAdapter, StorageResult, Written};
use drive_service::{export, gc, SharedState};

/// A target that waits in its deletions, or in its writes of objects, while
/// the test holds it.
struct Held {
    inner: Arc<dyn StorageAdapter>,
    gate: Arc<Gate>,
}

#[derive(Default)]
struct Gate {
    hold_deletes: AtomicBool,
    hold_writes: AtomicBool,
    waiting: AtomicUsize,
    deletes: AtomicUsize,
}

impl Gate {
    async fn pass(&self, hold: &AtomicBool) {
        self.waiting.fetch_add(1, Ordering::SeqCst);
        while hold.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        self.waiting.fetch_sub(1, Ordering::SeqCst);
    }

    /// Waits until an operation stands at the gate.
    fn reached(&self) {
        until("the gate", || self.waiting.load(Ordering::SeqCst) > 0);
    }
}

fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !f() {
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[async_trait]
impl StorageAdapter for Held {
    fn target_id(&self) -> &str {
        self.inner.target_id()
    }
    fn kind(&self) -> &str {
        self.inner.kind()
    }
    fn location(&self) -> String {
        self.inner.location()
    }
    async fn write_new(&self, key: &str, bytes: Bytes) -> StorageResult<Written> {
        if key.starts_with(layout::OBJECTS_PREFIX) {
            self.gate.pass(&self.gate.hold_writes).await;
        }
        self.inner.write_new(key, bytes).await
    }
    async fn stat(&self, key: &str) -> StorageResult<Option<ObjectStat>> {
        self.inner.stat(key).await
    }
    async fn range_read(
        &self,
        key: &str,
        range: Range<u64>,
        version: Option<&str>,
    ) -> StorageResult<Bytes> {
        self.inner.range_read(key, range, version).await
    }
    async fn read(&self, key: &str, limit: u64) -> StorageResult<Option<Bytes>> {
        self.inner.read(key, limit).await
    }
    async fn list_for_recovery(
        &self,
        prefix: &str,
        after: Option<&str>,
        page: usize,
    ) -> StorageResult<Vec<String>> {
        self.inner.list_for_recovery(prefix, after, page).await
    }
    async fn delete_exact_replica(&self, key: &str, version: Option<&str>) -> StorageResult<()> {
        self.gate.pass(&self.gate.hold_deletes).await;
        self.gate.deletes.fetch_add(1, Ordering::SeqCst);
        self.inner.delete_exact_replica(key, version).await
    }
}

/// Replaces the service process of a world with one in this process, whose
/// primary target the gate holds. It runs no plan by itself.
fn take_over(w: &mut World) -> (SharedState, Arc<Gate>) {
    w.service.stop();
    let gate = Arc::new(Gate::default());
    let config = drive_service::config::Config::load(&w.service.config).unwrap();
    let state = w._rt.block_on(async {
        let state = drive_service::start(&config).await.unwrap();
        let mut state = Arc::try_unwrap(state).ok().expect("the only owner");
        let held: Arc<dyn StorageAdapter> = Arc::new(Held {
            inner: state.targets[0].clone(),
            gate: gate.clone(),
        });
        state.targets[0] = held.clone();
        state.roots[0] = held;
        let state = Arc::new(state);
        let listener = tokio::net::TcpListener::bind(&config.listen).await.unwrap();
        let app = drive_service::router(state.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        tokio::spawn(export::worker(state.clone()));
        state
    });
    w.service.wait_ready();
    (state, gate)
}

fn objects(root: &Path, vault: Id) -> usize {
    let dir = root.join(layout::OBJECTS_PREFIX).join(vault.hex());
    fs::read_dir(dir).unwrap().count()
}

/// Purges `path` and submits a plan for its objects, which may run at once.
fn plan(w: &World, s: &mut Session, path: &str) -> String {
    let id = s.resolve(path).unwrap();
    s.commit(vec![Operation::new(OpKind::Purge, id)], &[])
        .unwrap();
    let vault = s.state.vault();
    let there = |key: &str| w.target.join(key).exists();
    let locators: Vec<Locator> = drive_daemon::maintenance::unreferenced(s)
        .iter()
        .map(|(object, seg)| Locator {
            target_id: "local-1".into(),
            key: layout::object_key(&vault, object),
            length: seg.ciphertext_length,
            digest: seg.ciphertext_digest,
        })
        .filter(|l| there(&l.key))
        .collect();
    assert_eq!(locators.len(), 3);
    let (number, revision_digest) = s.head();
    let plan = DeletionPlan {
        vault_id: vault,
        plan_id: Id::random(),
        number,
        revision_digest,
        signer_device: s.state.device(),
        created_at: clock(),
        reason: "purged versions".into(),
        locators,
    };
    let (bytes, sig) = plan.sign(&s.keys.device);
    let info = device_store(w, s).submit_plan(vault, &bytes, &sig).unwrap();
    assert_eq!(info.state, "pending", "{info:?}");
    w.sql("UPDATE deletion_plans SET execute_after = now() WHERE state = 'pending'");
    info.plan_id
}

#[test]
fn a_commit_between_two_deletions_is_seen_before_the_second() {
    let Some(mut w) = World::configured("", "deletion_grace_seconds = 100000\n") else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    for name in ["one.bin", "two.bin"] {
        // Three segments each.
        add_file(&mut s, name, &sample(2 * 1024 * 1024 + 500, name));
    }
    let (state, gate) = take_over(&mut w);

    // A change that has nothing to do with the plan arrives during its
    // first deletion. The commit waits for that deletion, the plan is
    // validated again, and goes on to its end.
    let info = plan(&w, &mut s, "/one.bin");
    gate.hold_deletes.store(true, Ordering::SeqCst);
    let runner = state.clone();
    let run = w._rt.spawn(async move { gc::run_plans(&runner).await });
    gate.reached();
    std::thread::scope(|scope| {
        let commit = scope.spawn(|| s.mkdir("/Meanwhile").unwrap());
        std::thread::sleep(Duration::from_secs(1));
        assert!(!commit.is_finished(), "a commit passed a deletion at work");
        gate.hold_deletes.store(false, Ordering::SeqCst);
        commit.join().unwrap();
    });
    assert_eq!(w._rt.block_on(run).unwrap(), Ok(1));
    let dev = device_store(&w, &s);
    let done = |id: &str| {
        let p = dev.plans(vault).unwrap();
        p.plans.into_iter().find(|p| p.plan_id == id).unwrap()
    };
    assert_eq!(done(&info).state, "done");
    assert_eq!(done(&info).deleted, 3);
    assert_eq!(gate.deletes.load(Ordering::SeqCst), 3);
    assert_eq!(objects(&w.target, vault), 3);

    // A revision that names the planned manifest again arrives during the
    // first deletion: the second never happens.
    let node = s.resolve("/two.bin").unwrap();
    let old = s.catalog.nodes[&node].versions[0].clone();
    let info = plan(&w, &mut s, "/two.bin");
    gate.hold_deletes.store(true, Ordering::SeqCst);
    let runner = state.clone();
    let run = w._rt.spawn(async move { gc::run_plans(&runner).await });
    gate.reached();
    let mut again = Operation::new(OpKind::AddVersion, node);
    again.version_id = Some(old.version_id);
    again.manifest_digest = Some(old.manifest_digest);
    std::thread::scope(|scope| {
        let commit = scope.spawn(|| s.commit(vec![again], &[]).unwrap());
        std::thread::sleep(Duration::from_secs(1));
        assert!(!commit.is_finished(), "a commit passed a deletion at work");
        gate.hold_deletes.store(false, Ordering::SeqCst);
        commit.join().unwrap();
    });
    assert_eq!(w._rt.block_on(run).unwrap(), Ok(0));
    let stale = done(&info);
    assert_eq!(stale.state, "stale", "{stale:?}");
    assert_eq!(stale.deleted, 1);
    assert_eq!(gate.deletes.load(Ordering::SeqCst), 4);
    assert_eq!(objects(&w.target, vault), 2);
}

#[test]
fn a_revocation_fences_uploads_and_releases_their_capacity_once_they_settled() {
    let Some(mut w) = World::configured("", "quota_bytes = 1000000\n") else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut owner, _kit, vault) = new_vault(&w);
    let (keys, member) = pair(&w, &mut owner, caps::READ | caps::CONTRIBUTE);
    let (_state, gate) = take_over(&mut w);
    let dev = device_store(&w, &owner);

    let plain = sample(300_000, "in flight");
    let bound = segment_object_bound(plain.len() as u64);
    let session = member
        .start_upload(vault, Id::random(), &[bound, bound])
        .unwrap();
    let sid = Id::parse_hex(&session.session_id).unwrap();
    let sealed = drive_client::seal_segment(&Identity::generate(), &plain);
    let room = || dev.start_upload(vault, Id::random(), &[500_000]);
    let full = room().unwrap_err();
    assert!(full.message.contains("quotaExceeded"), "{}", full.message);

    let of_session = |what: &str| -> String {
        w.ask(&format!(
            "SELECT {what} FROM upload_sessions WHERE session_id = '\\x{sid}'"
        ))
    };
    gate.hold_writes.store(true, Ordering::SeqCst);
    std::thread::scope(|scope| {
        let write = scope.spawn(|| {
            member.put_segment(
                sid,
                0,
                Id::random(),
                sealed.reference.object_id,
                &sealed.object,
            )
        });
        gate.reached();
        owner.revoke_device(keys.device_id).unwrap();
        // The session takes nothing more, and its capacity stays taken as
        // long as a write is under way.
        assert_eq!(of_session("state"), "fenced");
        let more = member.put_segment(sid, 1, Id::random(), Id::random(), &sealed.object);
        assert!(more.unwrap_err().message.contains("grantDenied"));
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(of_session("settling::text"), "true");
        assert!(room().unwrap_err().message.contains("quotaExceeded"));
        gate.hold_writes.store(false, Ordering::SeqCst);
        // The write that was under way ends as it would have.
        write.join().unwrap().unwrap();
    });
    until("the release", || of_session("settling::text") == "false");
    room().expect("the capacity is free again");
    let late = member.start_upload(vault, Id::random(), &[10]);
    assert!(late.unwrap_err().message.contains("grantDenied"));
}
