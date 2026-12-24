//! Headless workers under the orders of an owner device (HeadlessClient):
//! pause, drain and limits, what a worker reports, and what a service that
//! lies about the orders can do. Needs DRIVE_TEST_DATABASE_URL, bubblewrap
//! and FFmpeg.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use common::*;
use drive_archive::model::caps;
use drive_archive::Id;
use drive_protocol as wire;
use drive_protocol::worker::{Kind, Mode, Note, Order, Report};
use drive_remote::workers::{order_for, send_order, send_report, shown};
use serde_json::{json, Value};

fn s(p: &Path) -> String {
    p.display().to_string()
}

struct Setup {
    w: World,
    bin: PathBuf,
}

impl Setup {
    fn new() -> Option<Self> {
        for tool in ["bwrap", "ffmpeg"] {
            if !Path::new("/usr/bin").join(tool).exists() {
                skip(&format!("{tool} is missing"));
                return None;
            }
        }
        let Some(w) = World::configured("", "job_lease_seconds = 10\n") else {
            skip("DRIVE_TEST_DATABASE_URL is not set");
            return None;
        };
        fs::write(w.dir.path().join("token"), w.idp.token("owner")).unwrap();
        fs::write(w.dir.path().join("pass"), "content passphrase\n").unwrap();
        let bin = workspace_bin("drive-daemon", "drive");
        Some(Self { w, bin })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.w.dir.path().join(name)
    }

    fn owner(&self, env: &[(&str, &str)]) -> DaemonProc {
        let d = DaemonProc::spawn_with(&self.bin, &self.path("owner"), "", &[], env);
        ok(
            &d,
            &[
                "create-vault",
                "--service",
                &self.w.service.url,
                "--token-file",
                &s(&self.path("token")),
                "--passphrase-file",
                &s(&self.path("pass")),
                "--kit-out",
                &s(&self.path("kit")),
                "--label",
                "desktop",
            ],
        );
        d
    }

    fn start(&self, name: &str, env: &[(&str, &str)]) -> DaemonProc {
        let env = [&[("DRIVE_TEST_ORDERS_MS", "200")], env].concat();
        DaemonProc::spawn_with(&self.bin, &self.path(name), "", &["--worker"], &env)
    }

    fn worker(
        &self,
        owner: &DaemonProc,
        name: &str,
        env: &[(&str, &str)],
        limits: &[&str],
    ) -> (DaemonProc, String) {
        let d = self.start(name, env);
        let asked = ok(
            &d,
            &[
                "pair",
                "--service",
                &self.w.service.url,
                "--token-file",
                &s(&self.path("token")),
                "--passphrase-file",
                &s(&self.path("pass")),
                "--label",
                name,
                "--capabilities",
                "read,derive",
            ],
        );
        let approve = [
            "approve",
            asked["request"].as_str().unwrap(),
            "--code",
            asked["fingerprint"].as_str().unwrap(),
            "--label",
            name,
            "--capabilities",
            "read,derive",
        ];
        ok(owner, &[&approve[..], limits].concat());
        ok(&d, &["pair-wait", "--timeout", "30"]);
        let devices = ok(owner, &["devices"]);
        let id = devices["devices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["label"] == name)
            .unwrap()["device"]
            .as_str()
            .unwrap()
            .to_string();
        (d, id)
    }
}

fn ok(d: &DaemonProc, args: &[&str]) -> Value {
    let (code, r) = d.cli(args);
    assert_eq!(code, 0, "{args:?}: {r}");
    r
}

/// Runs a statement in the database, as a service that lies would.
fn meddle(w: &World, sql: &str) {
    w._rt.block_on(async {
        let pool = sqlx::PgPool::connect(&w.db).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string()))
            .execute(&pool)
            .await
            .unwrap();
    });
}

fn wait(what: &str, d: &DaemonProc, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !f() {
        if Instant::now() > end {
            let log = fs::read_to_string(d.home.join("daemon.log")).unwrap_or_default();
            panic!("timed out: {what}\n{log}");
        }
        lasts(Duration::from_millis(100));
    }
}

fn picture(t: &Setup, name: &str) -> String {
    let p = t.path(name);
    let st = Command::new("/usr/bin/ffmpeg")
        .args(["-loglevel", "error", "-y", "-f", "lavfi", "-i"])
        .args(["testsrc=size=640x480:rate=1", "-frames:v", "1", &s(&p)])
        .status()
        .unwrap();
    assert!(st.success());
    s(&p)
}

/// The state that the worker reports, once it follows the last order.
fn reports(owner: &DaemonProc, state: &str) -> Value {
    let mut last = Value::Null;
    wait(state, owner, || {
        last = ok(owner, &["worker", "worker"])["worker"].clone();
        last["followed"] == true && last["report"]["state"] == state
    });
    last
}

#[test]
fn an_owner_limits_pauses_and_drains_a_worker() {
    let Some(t) = Setup::new() else { return };
    let owner = t.owner(&[("DRIVE_MEDIA", "off")]);
    let env = [("DRIVE_WORKER_DELAY_MS", "2500")];
    let limits = ["--kinds", "index", "--cores", "1", "--memory", "2048"];
    let (worker, _) = t.worker(&owner, "worker", &env, &limits);
    let r = reports(&owner, "idle");
    assert_eq!(r["order"]["kinds"], json!(["index"]), "{r}");
    let count = |sql: &str| query(&t.w, sql);
    let jobs = |state: &str| {
        count(&format!(
            "SELECT count(*)::text FROM jobs WHERE state = '{state}'"
        ))
    };

    // It takes only the kind of work that it may.
    ok(&owner, &["upload", &picture(&t, "one.png"), "/", "--wait"]);
    wait("the job of its kind", &worker, || jobs("done") == "1");
    let r = reports(&owner, "idle");
    assert_eq!(
        r["report"]["done"],
        json!({"previews": 0, "video": 0, "index": 1})
    );
    lasts(Duration::from_secs(1));
    assert_eq!((jobs("open"), jobs("done")), ("1".into(), "1".into()));
    assert_eq!(
        count("SELECT count(*)::text FROM sidecars WHERE role = 'thumbnail'"),
        "0"
    );

    // A pause stops the job in hand, which costs no try.
    let old = count(
        "SELECT encode(note, 'hex') || ' ' || encode(signature, 'hex') || ' ' || number \
                     FROM worker_notes WHERE kind = 'order'",
    );
    ok(&owner, &["worker", "worker", "--kinds", "all"]);
    wait("the job in hand", &worker, || jobs("leased") == "1");
    ok(&owner, &["worker", "worker", "pause"]);
    let r = reports(&owner, "paused");
    assert_eq!(r["words"][0], "Paused.", "{r}");
    assert_eq!(r["order"]["cores"], 1, "the limits stay: {r}");
    assert_eq!(jobs("open"), "1");
    assert_eq!(count("SELECT sum(attempts)::text FROM jobs"), "0");
    assert!(fs::read_dir(worker.home.join("state/scratch"))
        .unwrap()
        .next()
        .is_none());

    // A service that gives an old order back, or none, changes nothing: the
    // worker stays paused, also over a start.
    let old: Vec<&str> = old.split(' ').collect();
    meddle(
        &t.w,
        &format!(
            "UPDATE worker_notes SET note = '\\x{}', signature = '\\x{}', number = {} WHERE kind = 'order'",
            old[0], old[1], old[2]
        ),
    );
    drop(worker);
    let worker = t.start("worker", &env);
    ok(
        &worker,
        &["unlock", "--passphrase-file", &s(&t.path("pass"))],
    );
    lasts(Duration::from_secs(2));
    assert_eq!((jobs("open"), jobs("leased")), ("1".into(), "0".into()));
    let r = ok(&owner, &["worker", "worker"])["worker"].clone();
    assert_eq!(r["followed"], false, "{r}");
    meddle(&t.w, "DELETE FROM worker_notes");
    lasts(Duration::from_secs(1));
    assert_eq!(jobs("open"), "1");

    // A new order counts, although the owner could not see the last one. A
    // drain ends the job in hand and leaves the next.
    ok(&owner, &["worker", "worker", "run"]);
    wait("the job in hand", &worker, || jobs("leased") == "1");
    ok(&owner, &["upload", &picture(&t, "two.png"), "/", "--wait"]);
    ok(&owner, &["worker", "worker", "drain"]);
    let r = reports(&owner, "drained");
    assert_eq!(r["report"]["done"]["previews"], 1, "{r}");
    assert_eq!((jobs("open"), jobs("done")), ("2".into(), "2".into()));

    // Uploads, downloads and the search went on all the time, and the rest
    // is done after the next order.
    ok(&owner, &["worker", "worker", "run"]);
    wait("the rest", &worker, || jobs("done") == "4");

    // A bad limit and a device that is no worker are refused.
    assert_ne!(owner.cli(&["worker", "worker", "--memory", "3"]).0, 0);
    let (_, r) = owner.cli(&["worker", "desktop", "pause"]);
    assert!(r["error"].as_str().is_some_and(|e| !e.is_empty()), "{r}");
}

#[test]
fn a_worker_keeps_its_hours() {
    let Some(t) = Setup::new() else { return };
    let owner = t.owner(&[("DRIVE_MEDIA", "off")]);
    let noon = [("DRIVE_TEST_MINUTE", "720")];
    let (_worker, _) = t.worker(&owner, "worker", &noon, &["--hours", "22:00-06:00"]);
    ok(&owner, &["upload", &picture(&t, "one.png"), "/", "--wait"]);
    let r = reports(&owner, "off-hours");
    assert_eq!(r["report"]["done"]["previews"], 0, "{r}");
    ok(&owner, &["worker", "worker", "--hours", "11:00-13:00"]);
    wait("the work of the hour", &owner, || {
        query(&t.w, "SELECT count(*)::text FROM jobs WHERE state = 'done'") == "2"
    });
}

#[test]
fn nobody_but_an_owner_device_gives_orders() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut owner, _kit, vault) = new_vault(&w);
    let mut worker = join(&w, &mut owner, caps::READ | caps::DERIVE);
    let other = join(&w, &mut owner, caps::READ | caps::DERIVE);
    let guest = join(&w, &mut owner, caps::READ | caps::CONTRIBUTE);
    owner.refresh().unwrap();
    worker.refresh().unwrap();
    let (me, them) = (worker.state.device(), other.state.device());
    let remote = device_store(&w, &owner);
    let theirs = device_store(&w, &worker);
    let order_of = |id: Id| {
        let list = remote.workers(vault).unwrap();
        list.into_iter()
            .find(|x| x.device_id == id.hex())
            .and_then(|x| x.order)
    };
    let (n, _) = send_order(&owner, &remote, me, &json!({"mode": "pause"})).unwrap();
    let good = order_of(me).unwrap();
    let (number, order) = order_for(&worker, me, &good).unwrap();
    assert_eq!((number, order.mode), (n, Mode::Pause));
    // The service reads who and which number, and not what.
    assert!(!contains(&good.note, b"pause"));

    // Neither the worker itself nor a member may order; the service refuses,
    // and a worker does not believe a service that would not.
    for x in [&worker, &guest] {
        let store = device_store(&w, x);
        send_order(x, &store, me, &json!({"mode": "run"})).unwrap_err();
        let (note, signature) = Note::write(
            Kind::Order,
            (vault, me, x.state.device()),
            n + 1,
            &Order::default().encode(),
            &x.keys.device,
            &x.keys.scope_access.recipient(),
        )
        .unwrap();
        order_for(&worker, me, &wire::SignedNote { note, signature }).unwrap_err();
    }
    // An order for one worker is none for another, and none after a change.
    order_for(&other, them, &good).unwrap_err();
    let mut bent = good.clone();
    let last = bent.note.len() - 1;
    bent.note[last] ^= 1;
    order_for(&worker, me, &bent).unwrap_err();
    // A device that may not derive gets no orders.
    send_order(
        &owner,
        &remote,
        guest.state.device(),
        &json!({"mode": "pause"}),
    )
    .unwrap_err();

    // A report comes from the worker itself only.
    let report = Report {
        order: n,
        state: "paused".into(),
        ..Report::default()
    };
    send_report(&worker, &theirs, &report).unwrap();
    let list = remote.workers(vault).unwrap();
    let v = shown(&owner, &list);
    assert_eq!(v[me.hex()]["followed"], true, "{v}");
    let mut swapped = list.clone();
    swapped[0].device_id = them.hex();
    let v = shown(&owner, &swapped);
    assert!(
        v[them.hex()]["report"].is_null() && v[them.hex()]["order"].is_null(),
        "{v}"
    );
    // An owner device is no worker, and a member sees no way to report for one.
    send_report(&guest, &device_store(&w, &guest), &report).unwrap_err();

    // After its revocation the worker gets and gives nothing.
    owner.revoke_device(me).unwrap();
    assert!(order_of(me).is_none());
    send_report(&worker, &theirs, &report).unwrap_err();
    send_order(&owner, &remote, me, &json!({"mode": "run"})).unwrap_err();
}

/// The compose project of the container test, removed with all it made.
struct Container {
    files: [String; 2],
    project: String,
}

impl Container {
    fn compose(&self, args: &[&str]) -> std::process::Output {
        Command::new("docker")
            .args(["compose", "-p", &self.project])
            .args(["-f", &self.files[0], "-f", &self.files[1]])
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    }

    fn done(&self, args: &[&str]) -> String {
        let out = self.compose(args);
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {text}{err}");
        text
    }

    fn drive(&self, args: &[&str]) -> Value {
        let text = self.done(&[&["exec", "-T", "worker", "drive", "--json"], args].concat());
        serde_json::from_str(text.lines().last().unwrap_or("null")).unwrap_or(Value::Null)
    }

    fn shell(&self, script: &str) -> String {
        self.done(&["exec", "-T", "worker", "sh", "-c", script])
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        self.compose(&["down", "--volumes", "--timeout", "5"]);
    }
}

/// The container profile of deploy/worker with an image that was built from
/// it: `DRIVE_TEST_WORKER_IMAGE` names the image, since a build takes long.
#[test]
fn a_worker_runs_in_its_container() {
    let Ok(image) = std::env::var("DRIVE_TEST_WORKER_IMAGE") else {
        eprintln!("skipped: DRIVE_TEST_WORKER_IMAGE names no image");
        return;
    };
    let Some(t) = Setup::new() else { return };
    let owner = t.owner(&[("DRIVE_MEDIA", "off")]);
    let over = t.path("over.yaml");
    // The service of this test listens only on this computer.
    fs::write(
        &over,
        format!(
            "services:\n  worker:\n    image: {image}\n    pull_policy: never\n    \
             build: !reset null\n    networks: !reset null\n    network_mode: host\n    \
             restart: !override \"no\"\n"
        ),
    )
    .unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let c = Container {
        files: [s(&root.join("deploy/worker/compose.yaml")), s(&over)],
        project: format!("drive-worker-test-{}", std::process::id()),
    };
    c.done(&["up", "-d"]);
    let up = || {
        until_ok("the daemon in the container", || {
            let out = c.compose(&["exec", "-T", "worker", "drive", "status"]);
            out.status
                .success()
                .then_some(())
                .ok_or_else(|| String::from_utf8_lossy(&out.stderr).to_string())
        })
    };
    up();
    // Its own user, no privilege, and a root that it cannot write.
    let status = c.shell("id -u; grep -E 'CapEff|CapBnd|NoNewPrivs' /proc/self/status");
    assert!(status.starts_with("10002\n"), "{status}");
    assert_eq!(status.matches("0000000000000000").count(), 2, "{status}");
    assert!(status.contains("NoNewPrivs:\t1"), "{status}");
    assert!(!c
        .compose(&["exec", "-T", "worker", "touch", "/usr/x"])
        .status
        .success());

    let token = fs::read_to_string(t.path("token")).unwrap();
    c.shell(&format!(
        "umask 077; echo '{token}' >token; echo 'content passphrase' >pass"
    ));
    let asked = c.drive(&[
        "pair",
        "--service",
        &t.w.service.url,
        "--token-file",
        "token",
        "--passphrase-file",
        "pass",
        "--label",
        "box",
        "--capabilities",
        "read,derive",
    ]);
    ok(
        &owner,
        &[
            "approve",
            asked["request"].as_str().unwrap(),
            "--code",
            asked["fingerprint"].as_str().unwrap(),
            "--label",
            "box",
            "--capabilities",
            "read,derive",
        ],
    );
    c.drive(&["pair-wait", "--timeout", "30"]);

    // A picture, a video and the text of a document, each through a
    // sandboxed decoder inside the container.
    let work = |n: usize| {
        let text = t.path(&format!("n{n}.txt"));
        fs::write(&text, format!("a kingfisher {n}")).unwrap();
        let video = t.path(&format!("v{n}.mkv"));
        let st = Command::new("/usr/bin/ffmpeg")
            .args(["-loglevel", "error", "-y", "-f", "lavfi", "-i"])
            .args(["testsrc=size=320x180:rate=10:duration=3", &s(&video)])
            .status()
            .unwrap();
        assert!(st.success());
        let from = [picture(&t, &format!("p{n}.png")), s(&text), s(&video)];
        for f in &from {
            ok(&owner, &["upload", f, "/", "--wait"]);
        }
        let end = Instant::now() + Duration::from_secs(90);
        let count = || {
            query(
                &t.w,
                "SELECT count(*)::text FROM sidecars WHERE role IN ('thumbnail', 'index', 'proxy')",
            )
            .parse::<usize>()
            .unwrap()
        };
        while count() < 6 * n {
            assert!(
                Instant::now() < end,
                "{} of {}\n{}\n{}",
                count(),
                6 * n,
                query(
                    &t.w,
                    "SELECT coalesce(string_agg(state, ' '), '') FROM jobs"
                ),
                c.done(&["logs"])
            );
            lasts(Duration::from_millis(300));
        }
    };
    work(1);
    // A restart locks it; its state stays in the volume.
    c.done(&["restart", "--timeout", "10"]);
    up();
    c.drive(&["unlock", "--passphrase-file", "pass"]);
    work(2);
    let log = c.done(&["logs"]);
    assert!(!log.contains("no sandbox"), "{log}");
    assert!(
        !log.contains("kingfisher") && !log.contains("p1.png"),
        "{log}"
    );
}
