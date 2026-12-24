//! What a client waits for, counted in requests instead of time: a refresh
//! and a change cost the same for a small and a large vault, the records
//! come from the database, and reading only what is new never hides that
//! the history was rolled back.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use drive_client::Session;
use drive_remote::http::{Http, Native, Request, Response};
use drive_remote::{RemoteStore, VaultStore};

/// Counts the requests of a client and notes their paths.
#[derive(Default)]
struct Counted {
    inner: Native,
    count: AtomicUsize,
    paths: Mutex<Vec<String>>,
}

impl Counted {
    fn take(&self) -> Vec<String> {
        self.count.store(0, Ordering::SeqCst);
        std::mem::take(&mut self.paths.lock().unwrap())
    }
}

impl Http for Counted {
    fn send(&self, r: &Request) -> Result<Response, String> {
        self.count.fetch_add(1, Ordering::SeqCst);
        self.paths
            .lock()
            .unwrap()
            .push(format!("{} {}", r.method, r.url));
        self.inner.send(r)
    }
    fn now(&self) -> f64 {
        self.inner.now()
    }
    fn sleep(&self, t: Duration) {
        self.inner.sleep(t)
    }
}

fn open(w: &World, like: &Session, http: Arc<Counted>) -> Session {
    let seed: [u8; 32] = hex::decode(&*like.state.device_seed)
        .unwrap()
        .try_into()
        .unwrap();
    let store = VaultStore {
        remote: RemoteStore::with_http(&w.service.url, &w.idp.token("owner"), http)
            .with_device(like.state.device(), &seed),
        vault: like.state.vault(),
    };
    Session::open(Arc::new(store), like.state.clone(), clock).expect("open")
}

#[test]
fn a_change_costs_the_same_in_a_large_vault_and_a_rollback_still_shows() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut first, _kit, _) = new_vault(&w);
    for i in 0..12 {
        add_file(&mut first, &format!("file {i}.txt"), &sample(3000, "x"));
    }

    // Opening: the revisions, and one request for every other record.
    let http = Arc::new(Counted::default());
    let mut s = open(&w, &first, http.clone());
    assert_eq!(http.take().len(), 2);
    let children = |s: &Session| s.catalog.children(s.state.root()).len();
    // The files and the folder of the vault itself.
    assert_eq!(children(&s), 13);

    // Nothing new is one request; a change is three: the permission, the
    // change, and what came after the last revision.
    s.reload().unwrap();
    assert_eq!(http.take().len(), 1);
    s.mkdir("/New").unwrap();
    let asked = http.take();
    assert!(asked.len() <= 3, "{asked:?}");
    assert!(asked
        .last()
        .unwrap()
        .contains(&format!("from={}&", s.head().0 - 1)));

    // The change of another device: its revision and its new manifest.
    first.reload().unwrap();
    add_file(&mut first, "from elsewhere.txt", b"hello");
    s.reload().unwrap();
    assert_eq!(http.take().len(), 2);
    s.rename("/New", "Newer").unwrap();
    s.trash("/file 3.txt").unwrap();
    s.move_to("/file 4.txt", "/Newer").unwrap();

    // The state read piece by piece is the state read at once.
    let whole = open(&w, &s, Arc::default());
    assert_eq!(whole.catalog.image(), s.catalog.image());
    assert_eq!(whole.head(), s.head());
    assert_eq!(whole.archive.manifests.len(), s.archive.manifests.len());

    // The records do not come from the storage target: without its files,
    // a vault still opens. Kept copies that are missing are read once.
    let records = w.target.join("vault-records-away");
    psql(&w, "UPDATE manifests SET bytes = NULL");
    open(&w, &s, Arc::default());
    assert_eq!(
        psql(&w, "SELECT count(*) FROM manifests WHERE bytes IS NULL"),
        0
    );
    let folder = find_records(&w.target);
    std::fs::rename(&folder, &records).unwrap();
    open(&w, &s, Arc::default());
    std::fs::rename(&records, &folder).unwrap();
    // A damaged copy is not used.
    psql(&w, "UPDATE manifests SET bytes = 'x'");
    open(&w, &s, Arc::default());

    // The service loses the last change: the open session says so and keeps
    // what it knew.
    let (head, before) = (s.head(), s.catalog.image());
    psql(
        &w,
        "DELETE FROM revisions WHERE number = (SELECT max(number) FROM revisions)",
    );
    let e = s.reload().unwrap_err();
    assert!(e.message.contains("security warning"), "{}", e.message);
    assert_eq!((s.head(), s.catalog.image()), (head, before));
}

/// Runs a statement on the database of the world; the first number of the
/// answer, or 0.
fn psql(w: &World, sql: &str) -> i64 {
    w._rt.block_on(async {
        use sqlx::{Connection, Row};
        let mut c = sqlx::PgConnection::connect(&w.db).await.unwrap();
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
            .fetch_all(&mut c)
            .await
            .unwrap();
        rows.first()
            .and_then(|r| r.try_get::<i64, _>(0).ok())
            .unwrap_or(0)
    })
}

/// The folder of the records of the only vault.
fn find_records(root: &std::path::Path) -> std::path::PathBuf {
    let mut todo = vec![root.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            if e.file_type().unwrap().is_dir() {
                if e.file_name().to_string_lossy().contains("records") {
                    return e.path();
                }
                todo.push(e.path());
            }
        }
    }
    panic!("no records below {}", root.display());
}

/// Prints how long a vault with DRIVE_FILES files takes, 243 if that is not
/// set, without a network.
/// `cargo test -p drive-service --test speed -- --ignored --nocapture`
#[test]
#[ignore = "a measurement"]
fn times_of_a_vault_with_many_files() {
    let files: usize = std::env::var("DRIVE_FILES").map_or(243, |n| n.parse().unwrap());
    let Some(w) = World::new() else { return };
    let (mut s, _kit, _) = new_vault(&w);
    let took = |what: &str, f: &mut dyn FnMut()| {
        let t = std::time::Instant::now();
        f();
        println!("{what}: {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
    };
    // In parts, to show whether one costs more in a larger vault.
    for from in (0..files).step_by(100) {
        let to = files.min(from + 100);
        took(&format!("uploads {from} to {to}"), &mut || {
            for i in from..to {
                add_file(&mut s, &format!("file {i}.txt"), &sample(3000, "x"));
            }
        });
    }
    took("open", &mut || drop(open(&w, &s, Arc::default())));
    took("refresh", &mut || s.reload().unwrap());
    took("new folder", &mut || {
        s.mkdir("/New").unwrap();
    });
    took("rename", &mut || s.rename("/New", "Newer").unwrap());
}

/// Prints what 200 uploads and an unlock cost a real daemon whose vault has
/// DRIVE_FILES revisions, 5000 if that is not set. DRIVE_BINS names the
/// `drive` programs to compare, separated by commas; each goes on with the
/// vault that the one before left.
/// `cargo test --release -p drive-service --test speed -- --ignored --nocapture daemon`
#[test]
#[ignore = "a measurement"]
fn times_of_a_daemon_with_many_revisions() {
    let files: usize = std::env::var("DRIVE_FILES").map_or(5000, |n| n.parse().unwrap());
    let Some(w) = World::new() else { return };
    let mut desk = Desk::new(&w);
    let bins: Vec<std::path::PathBuf> = match std::env::var("DRIVE_BINS") {
        Ok(list) => list.split(',').map(Into::into).collect(),
        Err(_) => vec![desk.d.bin.clone()],
    };
    let started = std::time::Instant::now();
    let mut s = desk.session(&w);
    for i in 0..files {
        add_file(&mut s, &format!("seed {i}.txt"), &sample(3000, "x"));
    }
    println!("{files} revisions made in {:.0?}", started.elapsed());
    drop(s);
    for (n, bin) in bins.iter().enumerate() {
        println!("-- {}", bin.display());
        desk.d.bin = bin.clone();
        desk.d.restart("");
        for turn in ["first", "second", "third"] {
            let (cpu, t) = (spent(&desk), std::time::Instant::now());
            desk.unlock();
            println!(
                "{turn} unlock: {:.2?}, {:.2} s of processor",
                t.elapsed(),
                spent(&desk) - cpu
            );
            desk.d.restart("");
        }
        desk.unlock();
        let folder = desk.folder(&format!("upload {n}"));
        for i in 0..200 {
            std::fs::write(format!("{folder}/{i}.txt"), sample(3000, "y")).unwrap();
        }
        let (cpu, t) = (spent(&desk), std::time::Instant::now());
        let r = desk
            .call(
                serde_json::json!({"op": "upload-tree", "sources": [folder], "dest": "/",
                                     "collision": "version"}),
            )
            .unwrap();
        let jobs: Vec<i64> = r["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|j| j.as_i64().unwrap())
            .collect();
        assert_eq!(jobs.len(), 200);
        for j in jobs {
            until_within(Duration::from_secs(600), "the upload", || {
                let state = desk.job(j)["state"].to_string();
                (state == "\"complete\"").then_some(()).ok_or(state)
            });
        }
        let took = t.elapsed().as_secs_f64();
        println!(
            "200 uploads: {took:.1} s, {:.1}/s, {:.3} s of processor for each",
            200. / took,
            (spent(&desk) - cpu) / 200.
        );
        let status =
            std::fs::read_to_string(format!("/proc/{}/status", desk.d.child.id())).unwrap();
        for l in status
            .lines()
            .filter(|l| l.starts_with("VmHWM") || l.starts_with("VmRSS"))
        {
            println!("{l}");
        }
    }
}

/// The processor time of the daemon so far, in seconds.
fn spent(desk: &Desk) -> f64 {
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", desk.d.child.id())).unwrap();
    let after = stat.rsplit(')').next().unwrap();
    let f: Vec<f64> = after
        .split_whitespace()
        .skip(11)
        .take(2)
        .map(|n| n.parse().unwrap())
        .collect();
    (f[0] + f[1]) / 100.
}
