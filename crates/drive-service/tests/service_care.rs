//! What keeps a service healthy over years: work that failed gets another
//! chance, repeats and cancels leave nothing behind, memory and requests to
//! the storage stay within what they need. Needs DRIVE_TEST_DATABASE_URL, and
//! DRIVE_TEST_S3FS for the tests with S3; see `common`.

mod common;

use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use common::*;
use drive_archive::catalog::VersionEntry;
use drive_archive::crypto::Identity;
use drive_archive::model::{segment_object_bound, SidecarContent};
use drive_archive::{Digest, Id};
use drive_client::media::IMAGE_PREVIEWS;
use drive_client::Session;
use drive_remote::{media_job, Failure, RemoteStore};

fn version_of(s: &Session, path: &str) -> VersionEntry {
    s.catalog.nodes[&s.resolve(path).unwrap()].versions[0].clone()
}

fn preview(s: &Session, v: &VersionEntry, size: usize, marker: &str) -> Vec<u8> {
    let content = SidecarContent {
        content_type: "image/jpeg".into(),
        width: 1,
        height: 1,
        payload: sample(size, marker),
    };
    let key = media_job(v, IMAGE_PREVIEWS).key();
    s.seal_sidecar(v, IMAGE_PREVIEWS, "thumb-256", key, &content)
}

fn files_in(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.path().is_dir() {
            out.extend(files_in(&e.path()));
        } else {
            out.push(e.path());
        }
    }
    out
}

#[test]
fn a_failed_job_runs_again_when_it_is_asked_for_later() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    let dev = device_store(&w, &s);
    add_file(&mut s, "photo.jpg", b"a photo");
    let v = version_of(&s, "/photo.jpg");
    let job = dev.request_derivatives(&s, &v, IMAGE_PREVIEWS).unwrap();
    for _ in 0..3 {
        let lease = dev.claim_lease(&job.job_id).unwrap().unwrap();
        dev.fail_job(&job.job_id, lease.epoch, b"the disk is full")
            .unwrap();
    }
    // At once it stays failed, so that a client in a loop starts nothing.
    let again = dev.request_derivatives(&s, &v, IMAGE_PREVIEWS).unwrap();
    assert_eq!(again.state, "failed");
    assert!(dev.claim_lease(&job.job_id).unwrap().is_none());

    w.sql("UPDATE jobs SET finished_at = finished_at - interval '2 hours'");
    let again = dev.request_derivatives(&s, &v, IMAGE_PREVIEWS).unwrap();
    assert_eq!((again.state.as_str(), again.attempts), ("open", 0));
    assert_eq!(again.job_id, job.job_id);
    let lease = dev.claim_lease(&job.job_id).unwrap().unwrap();
    let made = preview(&s, &v, 1000, "p");
    let done = dev
        .submit_result(&job.job_id, lease.epoch, vec![made.clone()], &[])
        .unwrap();
    assert_eq!(done.state, "done");
    assert_eq!(dev.sidecars(vault, v.version_id, None).unwrap(), [made]);
}

#[test]
fn a_job_that_ends_its_worker_is_given_up() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    let dev = device_store(&w, &s);
    add_file(&mut s, "bad.jpg", b"a bad photo");
    add_file(&mut s, "good.jpg", b"a good photo");
    let v = version_of(&s, "/bad.jpg");
    let bad = dev.request_derivatives(&s, &v, IMAGE_PREVIEWS).unwrap();
    let good = version_of(&s, "/good.jpg");
    let good = dev.request_derivatives(&s, &good, IMAGE_PREVIEWS).unwrap();
    let offered = || {
        let list = dev.job_offers(vault, None).unwrap();
        list.into_iter().map(|j| j.job_id).collect::<Vec<_>>()
    };
    for left in [2, 1, 0] {
        assert_eq!(offered().len(), 2, "{left} attempts left");
        dev.claim_lease(&bad.job_id).unwrap().unwrap();
        // The worker is killed: nobody renews the lease or reports.
        w.sql("UPDATE jobs SET lease_until = now() - interval '1 second' WHERE state = 'leased'");
    }
    assert!(dev.claim_lease(&bad.job_id).unwrap().is_none());
    assert_eq!(offered(), [good.job_id]);
    let again = dev.request_derivatives(&s, &v, IMAGE_PREVIEWS).unwrap();
    assert_eq!((again.state.as_str(), again.attempts), ("failed", 3));
}

#[test]
fn many_previews_of_one_version_make_a_bounded_answer() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    let dev = device_store(&w, &s);
    add_file(&mut s, "photo.jpg", b"a photo");
    let v = version_of(&s, "/photo.jpg");
    let make = |role: &str, n: usize| {
        let content = SidecarContent {
            content_type: "image/jpeg".into(),
            width: 1,
            height: 1,
            payload: sample(1 << 20, &format!("{role}{n}")),
        };
        let key = media_job(&v, IMAGE_PREVIEWS).key();
        s.seal_sidecar(&v, IMAGE_PREVIEWS, role, key, &content)
    };
    // The one of a role that has few is older than all the others.
    let few = make("preview", 0);
    dev.publish_sidecars(vault, vec![few.clone()]).unwrap();
    let mut last = Vec::new();
    for n in 0..99 {
        last = make("thumbnail", n);
        dev.publish_sidecars(vault, vec![last.clone()]).unwrap();
    }
    let got = dev.sidecars(vault, v.version_id, None).unwrap();
    assert_eq!(got[..2], [last.clone(), few.clone()]);
    let text: usize = got.iter().map(|r| r.len().div_ceil(3) * 4 + 20).sum();
    assert!(got.len() > 30 && text < 64 << 20, "{} of them", got.len());
    let one = dev.sidecars(vault, v.version_id, Some("preview")).unwrap();
    assert_eq!(one, [few]);
}

#[test]
fn previews_are_stored_once_and_count_in_the_quota() {
    let Some(w) = World::configured("", "quota_bytes = 400000\n") else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    let dev = device_store(&w, &s);
    add_file(&mut s, "photo.jpg", b"a photo");
    let v = version_of(&s, "/photo.jpg");
    let before = dev.usage(vault).unwrap().used_bytes;
    let folder = w.target.join("archive/derivatives");

    // A repeat, also many at once, stores nothing more.
    let one = preview(&s, &v, 100_000, "one");
    std::thread::scope(|t| {
        for _ in 0..8 {
            t.spawn(|| dev.publish_sidecars(vault, vec![one.clone()]).unwrap());
        }
    });
    dev.publish_sidecars(vault, vec![one.clone()]).unwrap();
    assert_eq!(files_in(&folder).len(), 1);
    let used = dev.usage(vault).unwrap().used_bytes;
    assert_eq!(used - before, one.len() as u64);

    let more = |n: u32| {
        let p = preview(&s, &v, 100_000, &n.to_string());
        dev.publish_sidecars(vault, vec![p])
    };
    let full = (0..5).find_map(|n| more(n).err()).expect("a full quota");
    assert!(full.message.contains("quotaExceeded"), "{full}");
    dev.drop_derivatives(vault, &[v.version_id]).unwrap();
    assert_eq!(dev.usage(vault).unwrap().used_bytes, before);
    more(9).unwrap();
}

#[test]
fn a_cancel_waits_for_the_write_and_nothing_is_left_of_it() {
    let Some(mut w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (s, _kit, vault) = new_vault(&w);
    w.service.restart("before-object-write");
    let dev = device_store(&w, &s);
    let operation = Id::random();
    let sealed = drive_client::seal_segment(&Identity::generate(), &sample(100_000, "x"));
    let open = dev
        .start_upload(vault, operation, &[segment_object_bound(100_000)])
        .unwrap();
    let sid = Id::parse_hex(&open.session_id).unwrap();
    std::thread::scope(|t| {
        let sent = t.spawn(|| {
            dev.put_segment(
                sid,
                0,
                Id::random(),
                sealed.reference.object_id,
                &sealed.object,
            )
        });
        until("the attempt", || {
            query(&w, "SELECT count(*) FROM segment_attempts") == "1"
        });
        let other = device_store(&w, &s);
        let start = Instant::now();
        other.cancel_upload(sid, operation).unwrap();
        assert!(start.elapsed() > Duration::from_secs(1), "it did not wait");
        let refused = sent.join().unwrap().unwrap_err();
        assert!(refused.message.contains("sessionFenced"), "{refused}");
    });
    assert_eq!(query(&w, "SELECT count(*) FROM receipts"), "0");
    // One that comes after the cancel writes nothing at all.
    let late = dev.put_segment(sid, 0, Id::random(), Id::random(), &sealed.object);
    assert!(late.unwrap_err().message.contains("sessionFenced"));
}

/// A job that still waits goes with the previews of its purged version.
#[test]
fn the_waiting_jobs_of_a_purged_version_go_with_its_previews() {
    use drive_archive::model::{OpKind, Operation};

    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, _vault) = new_vault(&w);
    let dev = device_store(&w, &s);
    for name in ["gone.jpg", "kept.jpg"] {
        add_file(&mut s, name, name.as_bytes());
        let v = version_of(&s, &format!("/{name}"));
        dev.request_derivatives(&s, &v, IMAGE_PREVIEWS).unwrap();
    }
    let kept = media_job(&version_of(&s, "/kept.jpg"), IMAGE_PREVIEWS).key();
    let gone = s.resolve("/gone.jpg").unwrap();
    s.commit(vec![Operation::new(OpKind::Purge, gone)], &[])
        .unwrap();
    // The purge of a client names what it took. A version that is not purged
    // keeps its job, also when it is named.
    let named: Vec<_> = s
        .catalog
        .nodes
        .values()
        .flat_map(|n| &n.versions)
        .map(|v| v.version_id)
        .collect();
    dev.drop_purged_now(&s, &named).unwrap();
    let left = query(
        &w,
        "SELECT string_agg(encode(job_key, 'hex'), ',') FROM jobs",
    );
    assert_eq!(left, kept.hex());
    // The cleanup finds nothing more to take.
    dev.drop_purged(&s).unwrap();
}

/// Several uploads that start at once never pass the quota together.
#[test]
fn uploads_that_start_at_once_share_the_quota() {
    let Some(w) = World::configured("", "quota_bytes = 1000000\n") else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (s, _kit, vault) = new_vault(&w);
    let dev = device_store(&w, &s);
    let taken = std::thread::scope(|t| {
        let all: Vec<_> = (0..10)
            .map(|_| t.spawn(|| dev.start_upload(vault, Id::random(), &[600_000]).is_ok()))
            .collect();
        all.into_iter()
            .filter_map(|h| h.join().unwrap().then_some(()))
            .count()
    });
    assert_eq!(taken, 1);
}

#[test]
fn transfers_stay_within_their_memory() {
    let Some(mut w) = World::configured("", "transfer_budget_bytes = 67108864\n") else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    let dev = device_store(&w, &s);
    const LENGTH: usize = 16 << 20;
    let sealed = drive_client::seal_segment(&Identity::generate(), &sample(LENGTH, "m"));
    let bounds = vec![segment_object_bound(LENGTH as u64); 20];
    let open = dev.start_upload(vault, Id::random(), &bounds).unwrap();
    let sid = Id::parse_hex(&open.session_id).unwrap();
    std::thread::scope(|t| {
        for i in 0..20 {
            let (dev, object) = (device_store(&w, &s), &sealed.object);
            t.spawn(move || {
                let id = Id::random();
                // Each waits for its share; a long wait is told to come again.
                for _ in 0..20 {
                    match dev.put_segment(sid, i, Id::random(), id, object) {
                        Ok(_) => return,
                        Err(e) => assert!(e.message.contains("transferBusy"), "{e}"),
                    }
                }
                panic!("the segment never got its share");
            });
        }
    });
    let status = fs::read_to_string(format!("/proc/{}/status", w.service.child.id())).unwrap();
    let most = status.lines().find(|l| l.starts_with("VmHWM")).unwrap();
    let kib: u64 = most.split_whitespace().nth(1).unwrap().parse().unwrap();
    assert!(kib < 250 * 1024, "{most}");

    // A budget below one segment is slow, not a standstill.
    w.service.stop();
    change_config(&w, "budget_bytes = 67108864", "budget_bytes = 100000");
    w.service.restart("");
    let data = sample(3 << 20, "small budget");
    add_file(&mut s, "a.bin", &data);
    let v = version_of(&s, "/a.bin");
    assert_eq!(s.read_version(&v).unwrap(), data);
}

/// Asks for bytes of an object; the status or the bytes.
fn range(w: &World, s: &Session, v: &VersionEntry, object: Id, r: &str) -> Result<Vec<u8>, u16> {
    let dev = device_store(w, s);
    let path = RemoteStore::object_path(s.state.vault(), v.version_id, object);
    let (url, head) = dev.prepare("GET", &path, &Digest::of(b""));
    let mut request = ureq::get(&url).set("range", r);
    for (name, value) in &head {
        request = request.set(name, value);
    }
    match request.call() {
        Ok(r) => {
            let mut out = Vec::new();
            std::io::Read::read_to_end(&mut r.into_reader(), &mut out).unwrap();
            Ok(out)
        }
        Err(ureq::Error::Status(code, _)) => Err(code),
        Err(e) => panic!("{e}"),
    }
}

#[test]
fn a_read_asks_the_storage_once_and_falls_back_to_a_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(s3) = S3Server::start(tmp.path()) else {
        skip("DRIVE_TEST_S3FS is not set");
        return;
    };
    let (proxy, asked) = counting_proxy(&s3.endpoint);
    let copy = tmp.path().join("copy");
    let targets = format!(
        "{}\n[[targets]]\nkind = \"server-local\"\nid = \"copy\"\nroot = \"{}\"\nreplica = true\n",
        s3.target("bucket", "bucket", "", false)
            .replace(&s3.endpoint, &proxy),
        copy.display()
    );
    let bucket = s3.root.join("bucket");
    let Some(w) = World::custom(&targets, bucket.clone()) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    let dev = device_store(&w, &s);
    add_file(&mut s, "video.bin", &sample(500_000, "v"));
    let v = version_of(&s, "/video.bin");
    let made = preview(&s, &v, 5000, "thumb");
    dev.publish_sidecars(vault, vec![made.clone()]).unwrap();
    until("the copy", || {
        let c = dev.coverage(vault).unwrap();
        c.targets[1].lag == 0
            && c.targets.iter().all(|t| t.check.is_some())
            && files_in(&copy.join("archive/derivatives")).len() == 1
    });
    let file = files_in(&bucket.join("archive/objects")).remove(0);
    let object = Id::parse_hex(file.file_name().unwrap().to_str().unwrap()).unwrap();
    let whole = fs::read(&file).unwrap();

    // What the copy and its check still ask for is over.
    w.service.rounds("replicate", 2);
    let before = asked.load(Ordering::SeqCst);
    for i in 0..10usize {
        let r = format!("bytes={}-{}", i * 1000, i * 1000 + 99);
        let got = range(&w, &s, &v, object, &r).unwrap();
        assert_eq!(got, whole[i * 1000..i * 1000 + 100]);
    }
    let used = asked.load(Ordering::SeqCst) - before;
    // The watch of the targets may ask once in between.
    assert!((10..=11).contains(&used), "{used} requests for 10 ranges");
    let last = format!("bytes={}-", whole.len());
    assert_eq!(range(&w, &s, &v, object, &last), Err(416));

    // The health of the deployment costs the storage nothing, and a stranger
    // learns no names.
    let before = asked.load(Ordering::SeqCst);
    for _ in 0..50 {
        let url = format!("{}/healthz", w.service.url);
        let r = ureq::get(&url).set("x-forwarded-for", "192.0.2.1").call();
        let said = r.unwrap().into_string().unwrap();
        assert!(said.contains("\"storage\":\"ok\""), "{said}");
        assert!(
            !said.contains("bucket") && !said.contains("copy\""),
            "{said}"
        );
    }
    assert!(asked.load(Ordering::SeqCst) - before <= 1);

    // The main storage lost both: the copy gives them.
    let hidden = files_in(&bucket.join("archive/derivatives")).remove(0);
    let kept = fs::read(&hidden).unwrap();
    fs::remove_file(&file).unwrap();
    fs::remove_file(&hidden).unwrap();
    assert_eq!(
        range(&w, &s, &v, object, "bytes=0-99").unwrap(),
        whole[..100]
    );
    assert_eq!(dev.sidecars(vault, v.version_id, None).unwrap(), [made]);
    let digest = Digest::of(&kept);
    assert_eq!(dev.sidecar(vault, &digest).unwrap(), kept);

    // Without any storage, a preview is not "missing".
    drop(s3);
    fs::rename(&copy, tmp.path().join("away")).unwrap();
    let path = RemoteStore::sidecars_path(vault, v.version_id, None);
    match dev.send::<drive_protocol::Sidecars>("GET", &path, &[]) {
        Err(Failure::Problem(p)) => {
            assert_eq!(p.code, "targetUnavailable");
            assert!(p.retry_after.is_some());
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn what_ended_is_forgotten_and_what_a_crash_left_is_removed() {
    let Some(mut w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    add_file(&mut s, "a.txt", b"a");
    let operation = query(
        &w,
        "SELECT encode(operation_id, 'hex') FROM revisions ORDER BY number DESC LIMIT 1",
    );
    let operation = Id::parse_hex(&operation).unwrap();

    // A stop in the middle of a write.
    w.service.restart("local-before-link");
    let other = reopen(&w, &s.state, "owner").unwrap();
    let _ = std::thread::spawn(move || other.stage_bytes(b"never stored", 0, "b.txt")).join();
    w.service.expect_exit();
    let tmp = || -> Vec<_> {
        files_in(&w.target)
            .into_iter()
            .filter(|p| p.to_string_lossy().contains("/.tmp-"))
            .collect()
    };
    let left = tmp();
    assert_eq!(left.len(), 1);
    let fresh = left[0].with_file_name(".tmp-fresh");
    fs::write(&fresh, b"a write at work").unwrap();
    let old = std::time::SystemTime::now() - Duration::from_secs(2 * 86400);
    fs::File::options()
        .write(true)
        .open(&left[0])
        .unwrap()
        .set_modified(old)
        .unwrap();

    for (name, state) in [("01", "pending"), ("02", "rejected"), ("03", "approved")] {
        w.sql(&format!(
            "INSERT INTO pairings (request_id, vault_id, device_id, signing_key, unwrap_recipient, \
               platform, capabilities, state, expires_at) VALUES ('\\x{name}', '\\x{vault}', '\\x01', \
               '\\x01', '', '', 1, '{state}', now() - interval '31 days')"
        ));
    }
    w.sql("UPDATE reservations SET expires_at = now() - interval '31 days'");
    w.sql(
        "INSERT INTO web_sessions (digest, account, subject, last_seen) VALUES \
           ('\\x01', 'a', 'a', now() - interval '9 hours'), ('\\x02', 'a', 'a', now())",
    );
    w.service.restart("");
    until("the cleanup", || {
        tmp() == [fresh.clone()] && query(&w, "SELECT count(*) FROM reservations") == "0"
    });
    assert_eq!(
        query(&w, "SELECT string_agg(state, ',') FROM pairings"),
        "approved"
    );
    assert_eq!(
        query(
            &w,
            "SELECT string_agg(encode(digest, 'hex'), ',') FROM web_sessions"
        ),
        "02"
    );
    let dev = device_store(&w, &s);
    assert_eq!(
        dev.commit_status(vault, operation).unwrap().state,
        "visible"
    );
    s.reload().unwrap();
    add_file(&mut s, "c.txt", b"c");
}

fn with_copy(copy: &Path) -> String {
    format!(
        "[[targets]]\nkind = \"server-local\"\nid = \"copy\"\nroot = \"{}\"\nreplica = true\n",
        copy.display()
    )
}

/// Nothing listens there; the alerts are read from the database.
const ALERTS: &str = "\n[alerts]\nurl = \"http://127.0.0.1:9/x\"\nafter_seconds = 1\n";

fn alerts(w: &World) -> String {
    query(w, "SELECT string_agg(text, ' / ') FROM alerts")
}

fn set_mode(dir: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(dir, fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn a_lost_object_does_not_keep_later_files_from_the_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let copy = tmp.path().join("copy");
    let Some(w) = World::configured(&with_copy(&copy), ALERTS) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    let dev = device_store(&w, &s);
    let of_copy = || dev.coverage(vault).unwrap().targets.remove(1);
    add_file(&mut s, "first.bin", &sample(1000, "1"));
    until("the copy", || of_copy().lag == 0);
    let covered = of_copy().covered;
    let there = |dir: &Path| files_in(&dir.join("archive/objects")).len();
    let kept = files_in(&w.target.join("archive/objects"));

    // The object is lost at the main storage while the copy is away.
    let objects = copy.join("archive/objects").join(vault.hex());
    set_mode(&objects, 0o555);
    add_file(&mut s, "lost.bin", &sample(1000, "2"));
    let lost = files_in(&w.target.join("archive/objects"))
        .into_iter()
        .find(|p| !kept.contains(p))
        .unwrap();
    let bytes = fs::read(&lost).unwrap();
    fs::remove_file(&lost).unwrap();
    set_mode(&objects, 0o755);
    for n in ["3", "4"] {
        add_file(&mut s, n, &sample(1000, n));
    }
    until("the later files", || {
        there(&copy) == 3 && of_copy().missing == 1
    });
    assert_eq!(of_copy().covered, covered);
    until("the alert", || alerts(&w).contains("1 missing object that"));

    fs::write(&lost, bytes).unwrap();
    until("a complete copy", || {
        let c = of_copy();
        c.lag == 0 && c.missing == 0
    });
    assert_eq!(there(&copy), 4);
}

#[test]
fn a_preview_that_is_not_copied_is_told() {
    let tmp = tempfile::tempdir().unwrap();
    let copy = tmp.path().join("copy");
    let Some(w) = World::configured(&with_copy(&copy), ALERTS) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    let dev = device_store(&w, &s);
    let of_copy = || dev.coverage(vault).unwrap().targets.remove(1);
    add_file(&mut s, "photo.jpg", b"a photo");
    until("the copy", || of_copy().lag == 0);
    let folder = copy.join("archive/derivatives");
    fs::create_dir_all(&folder).unwrap();
    set_mode(&folder, 0o555);
    let made = preview(&s, &version_of(&s, "/photo.jpg"), 1000, "p");
    dev.publish_sidecars(vault, vec![made]).unwrap();
    until("the reason", || of_copy().extra_error.is_some());
    until("the alert", || {
        alerts(&w).contains("Previews or snapshots are not copied to the storage copy")
    });
    // The pause between tries grows.
    let tries = "SELECT extra_attempts FROM replica_progress WHERE target_id = 'copy'";
    w.service.rounds("replicate", 2);
    let n: u32 = query(&w, tries).parse().unwrap();
    assert!((1..=4).contains(&n), "{n} tries");
    set_mode(&folder, 0o755);
    w.sql("UPDATE replica_progress SET extra_after = NULL");
    until("the copy of the preview", || {
        of_copy().extra_error.is_none() && files_in(&folder).len() == 1
    });
}

#[test]
fn another_main_storage_needs_a_check_or_a_clear_word() {
    let tmp = tempfile::tempdir().unwrap();
    let copy = tmp.path().join("copy");
    let Some(mut w) = World::configured(&with_copy(&copy), "") else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    let dev = device_store(&w, &s);
    let lag = || dev.coverage(vault).unwrap().targets[1].lag;
    add_file(&mut s, "a.txt", b"a");
    until("the copy", || lag() == 0);
    w.service.stop();
    let old = fs::read_to_string(&w.service.config).unwrap();
    let main = format!("root = \"{}\"", w.target.display());
    let new = old
        .replace(&main, "root = \"@\"")
        .replace(&format!("root = \"{}\"", copy.display()), &main)
        .replace("root = \"@\"", &format!("root = \"{}\"", copy.display()))
        .replace("\"local-1\"", "\"@\"")
        .replace("\"copy\"", "\"local-1\"")
        .replace("\"@\"", "\"copy\"");
    w.sql("UPDATE target_checks SET finished_at = now() - interval '1 day'");
    fs::write(&w.service.config, &new).unwrap();
    let start = || {
        let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_drive-service"));
        c.arg("--config").arg(&w.service.config);
        let out = c.output().unwrap();
        assert!(!out.status.success());
        String::from_utf8_lossy(&out.stderr).to_string()
    };
    let said = start();
    assert!(said.contains("check-target copy"), "{said}");
    assert!(said.contains("accept-new-primary copy"), "{said}");

    // The way that the message names.
    fs::write(&w.service.config, &old).unwrap();
    let (done, said) = service_command(&w, &["check-target", "copy"]);
    assert!(done, "{said}");
    fs::write(&w.service.config, &new).unwrap();
    w.service.restart("");
    add_file(&mut s, "b.txt", b"b");
    let first = |dev: &RemoteStore| dev.coverage(vault).unwrap().targets.remove(0);
    assert_eq!(first(&dev).target_id, "copy");

    // The main one is destroyed; what only it had is lost, and the operator
    // says so.
    w.service.stop();
    fs::write(&w.service.config, &old).unwrap();
    w.sql("UPDATE target_checks SET finished_at = now() - interval '1 day'");
    let (done, said) = service_command(&w, &["accept-new-primary", "copy"]);
    assert!(!done && said.contains("the first target"), "{said}");
    let (done, said) = service_command(&w, &["accept-new-primary", "local-1"]);
    assert!(done, "{said}");
    w.service.restart("");
    assert_eq!(first(&dev).target_id, "local-1");

    // A new server with a restored database goes on without that word.
    w.service.stop();
    fs::write(&w.service.config, &new).unwrap();
    w.sql("UPDATE service_state SET value = '0' WHERE name = 'timeline'");
    w.service.restart("");
    assert_eq!(first(&dev).target_id, "copy");
    let log = fs::read_to_string(&w.service.log).unwrap();
    assert!(log.contains("may lack something"), "{log}");
}

#[test]
fn leftovers_at_a_storage_that_is_away_are_removed_later() {
    let tmp = tempfile::tempdir().unwrap();
    let copy = tmp.path().join("copy");
    let limits = "abandoned_staging_seconds = 1\nstaging_cleanup_seconds = 1\n";
    let Some(w) = World::configured(&with_copy(&copy), limits) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    let dev = device_store(&w, &s);
    add_file(&mut s, "a.txt", b"a");
    until("the copy", || {
        dev.coverage(vault).unwrap().targets[1].lag == 0
    });
    let operation = Id::random();
    let sealed = drive_client::seal_segment(&Identity::generate(), &sample(1000, "x"));
    let bound = segment_object_bound(1000);
    let open = dev.start_upload(vault, operation, &[bound]).unwrap();
    let sid = Id::parse_hex(&open.session_id).unwrap();
    let object = sealed.reference.object_id;
    dev.put_segment(sid, 0, Id::random(), object, &sealed.object)
        .unwrap();
    let key = drive_archive::layout::object_key(&vault, &object);
    fs::copy(w.target.join(&key), copy.join(&key)).unwrap();
    let objects = copy.join("archive/objects").join(vault.hex());
    set_mode(&objects, 0o000);
    dev.cancel_upload(sid, operation).unwrap();
    until("the cleanup of the main storage", || {
        !w.target.join(&key).exists()
    });
    w.service.rounds("staging", 2);
    set_mode(&objects, 0o755);
    assert!(copy.join(&key).exists());
    until("the cleanup of the copy", || !copy.join(&key).exists());
}

/// Clients from before the field left the protocol still send it.
#[test]
fn an_older_client_that_names_expected_versions_still_reserves() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (s, _kit, vault) = new_vault(&w);
    let (number, digest) = s.head();
    let body = serde_json::json!({
        "operationId": Id::random().hex(),
        "predecessorNumber": number,
        "predecessorDigest": digest.hex(),
        "expectedVersions": [{ "node": "x", "version": null }],
        "versions": [],
    });
    let path = RemoteStore::path(&format!("/vaults/{vault}/reservations"));
    device_store(&w, &s)
        .send::<drive_protocol::Reserved>("POST", &path, &serde_json::to_vec(&body).unwrap())
        .unwrap();
}
