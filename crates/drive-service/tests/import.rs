//! Moving in: from a folder of another drive, with a dry run and a
//! comparison (Migration), and from the archive of a vault that was lost,
//! with its versions (RecoveredImport). Needs DRIVE_TEST_DATABASE_URL.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use base64::Engine;
use common::*;
use serde_json::{json, Value};

fn world() -> Option<World> {
    let w = World::new();
    if w.is_none() {
        skip("DRIVE_TEST_DATABASE_URL is not set");
    }
    w
}

fn read_only(dir: &Path, on: bool) {
    let mode = if on { 0o555 } else { 0o755 };
    let mut open = vec![dir.to_path_buf()];
    while let Some(d) = open.pop() {
        fs::set_permissions(&d, fs::Permissions::from_mode(mode)).unwrap();
        for e in fs::read_dir(&d).unwrap().flatten() {
            if e.file_type().unwrap().is_dir() {
                open.push(e.path());
            }
        }
    }
}

/// What a comparison names, each as `what path`.
fn differences(desk: &Desk, args: &[&str], code: i32) -> Vec<String> {
    let mut all = vec!["compare"];
    all.extend(args);
    let (got, r) = desk.d.cli(&all);
    assert_eq!(got, code, "{r}");
    let list = r["differences"].as_array().unwrap().iter();
    let text = |v: &Value| v.as_str().unwrap().to_string();
    list.map(|d| format!("{} {}", text(&d["what"]), text(&d["path"])))
        .collect()
}

/// From a folder that nobody may write to: a dry run, an import that is cut
/// in the middle, a change by another device, a comparison that names it,
/// and a second import that repairs it.
#[test]
fn everything_of_another_drive_arrives_or_is_named() {
    let Some(w) = world() else { return };
    let mut desk = Desk::new(&w);
    let old = PathBuf::from(desk.folder("old"));
    fs::create_dir_all(old.join("Photos/2020/empty")).unwrap();
    let mut files = std::collections::BTreeMap::new();
    for (name, size) in [
        ("letter.txt", 700),
        ("Photos/a.jpg", 1_300_000),
        ("Photos/2020/b.jpg", 40_000),
        ("Photos/2020/none", 0),
    ] {
        let data = sample(size, name);
        fs::write(old.join(name), &data).unwrap();
        files.insert(name.to_string(), data);
    }
    let (from, to) = (desk.at("old"), "/Moved/Old drive");
    read_only(&old, true);

    let r = desk.ok(&["import", &from, to, "--dry-run"]);
    assert_eq!((&r["new"], &r["folders"]), (&json!(4), &json!(3)), "{r}");
    assert_eq!(r["bytes"], 1_340_700);
    assert!(desk.ok(&["ls", "/"])["entries"]
        .as_array()
        .unwrap()
        .is_empty());
    // Nothing to compare with is no answer to the question.
    assert_eq!(desk.d.cli(&["compare", &from, to]).0, 2);

    // The daemon dies when the folders exist and no job does.
    desk.d.restart("after-folders");
    desk.unlock();
    let (code, _) = desk.d.cli(&["import", &from, to]);
    assert_ne!(code, 0);
    assert_eq!(desk.d.expect_exit(), 87);
    desk.d.restart("");
    desk.unlock();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while desk.d.cli(&["compare", &from, to, "--full"]).0 != 0 {
        assert!(std::time::Instant::now() < end, "it did not go on");
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    // The same again sends nothing.
    let r = desk.ok(&["import", &from, to]);
    assert_eq!((&r["jobs"], &r["unchanged"]), (&json!([]), &json!(4)));

    // Another device deletes one file and changes another, which keeps its
    // size and its time.
    let mut other = desk.session(&w);
    other.trash(&format!("{to}/letter.txt")).unwrap();
    let id = other.resolve(&format!("{to}/Photos/2020/b.jpg")).unwrap();
    let time = {
        let v = other.catalog.nodes[&id].current_version().unwrap();
        other.version_facts(v).unwrap()
    };
    let staged = other
        .stage_bytes(
            &sample(40_000, "changed"),
            mtime(&old.join("Photos/2020/b.jpg")),
            "b",
        )
        .unwrap();
    assert_eq!(time.2, 40_000);
    let kind = drive_archive::model::OpKind::AddVersion;
    let mut op = drive_archive::model::Operation::new(kind, id);
    op.version_id = Some(staged.version_id);
    op.manifest_digest = Some(staged.manifest_digest);
    other.commit(vec![op], &[staged]).unwrap();
    assert_eq!(differences(&desk, &[&from, to], 1), ["onlyHere letter.txt"]);
    let full = ["content Photos/2020/b.jpg", "onlyHere letter.txt"];
    assert_eq!(differences(&desk, &[&from, to, "--full"], 1), full);

    // The last changes of the old place come with the same command.
    read_only(&old, false);
    let newer = sample(40_001, "newer");
    fs::write(old.join("Photos/2020/b.jpg"), &newer).unwrap();
    files.insert("Photos/2020/b.jpg".into(), newer);
    desk.ok(&["import", &from, to, "--wait"]);
    assert!(differences(&desk, &[&from, to, "--full"], 0).is_empty());

    // What cannot come along is named, and is a difference.
    std::os::unix::fs::symlink("letter.txt", old.join("link")).unwrap();
    let r = desk.ok(&["import", &from, to, "--dry-run"]);
    assert_eq!(r["skipped"].as_array().unwrap().len(), 1);
    assert_eq!(differences(&desk, &[&from, to], 1), ["leftOut link"]);
    desk.ok(&["mkdir", &format!("{to}/More")]);
    let both = ["leftOut link", "onlyInVault More/"];
    let mut found = differences(&desk, &[&from, to], 1);
    found.sort();
    assert_eq!(found, both);

    let kit = PathBuf::from(desk.at("kit"));
    for out in [Some(restore_all(&w, &kit)), restore_all_with_go(&w, &kit)] {
        let Some(out) = out else { continue };
        let all = restored(&out.join(&to[1..]));
        for (name, data) in &files {
            assert_eq!(all.get(name), Some(data), "{name}");
        }
        assert!(out.join(&to[1..]).join("Photos/2020/empty").is_dir());
    }
}

fn mtime(path: &Path) -> i64 {
    use std::os::unix::fs::MetadataExt;
    let m = fs::metadata(path).unwrap();
    m.mtime() * 1_000_000_000 + m.mtime_nsec()
}

// -- The archive of a vault that was lost -------------------------------------

type Version = (Vec<u8>, u64, u64, bool);

/// Every version of a file, newest first: its bytes, when and in which
/// revision the vault that wrote it committed it, and whether it is current.
fn versions(desk: &Desk, path: &str, imported: bool) -> Vec<Version> {
    let r = desk.ok(&["versions", path]);
    let list = r["versions"].as_array().unwrap().iter();
    let bytes = |v: &Value| {
        let to = desk.folder(&format!("out-{}", drive_archive::Id::random().hex()));
        let id = v["revision"].to_string();
        desk.ok(&["download", path, &to, "--version", &id, "--wait"]);
        let file = fs::read_dir(&to).unwrap().next().unwrap().unwrap().path();
        fs::read(file).unwrap()
    };
    list.map(|v| {
        let of = if imported { &v["imported"] } else { v };
        (
            bytes(v),
            of["at"].as_u64().unwrap_or(0),
            of["revision"].as_u64().unwrap_or(0),
            v["current"] == true,
        )
    })
    .collect()
}

fn start(kit: &str, source: &Path, more: &[&str]) -> Vec<String> {
    let mut all = vec!["import-recovered", "start", "--kit", kit, "--source"];
    let source = source.display().to_string();
    all.push(&source);
    all.extend(more);
    all.into_iter().map(str::to_string).collect()
}

fn run(desk: &Desk, args: &[String]) -> (i32, Value) {
    desk.d.cli(&args.iter().map(|a| &a[..]).collect::<Vec<_>>())
}

/// Waits until the import is in this state.
fn until(desk: &Desk, state: &str) -> Value {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let r = desk.call(json!({"op": "import-status"})).unwrap();
        if r["state"] == state {
            return r;
        }
        assert!(std::time::Instant::now() < end, "never {state}: {r}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn add_version(s: &mut drive_client::Session, path: &str, data: &[u8]) {
    let id = s.resolve(path).unwrap();
    let staged = s.stage_bytes(data, 1, "x").unwrap();
    let mut op = drive_archive::model::Operation::new(drive_archive::model::OpKind::AddVersion, id);
    op.version_id = Some(staged.version_id);
    op.manifest_digest = Some(staged.manifest_digest);
    s.commit(vec![op], &[staged]).unwrap();
}

/// The daemon ends three times at the worst moments and another device
/// changes the new vault in between: every version is there once, with its
/// time, and both readers restore the new vault.
#[test]
fn a_lost_vault_comes_into_a_new_one_with_its_versions() {
    let (Some(w1), Some(w2)) = (world(), world()) else {
        return;
    };
    let old = Desk::new(&w1);
    let big = sample(3_500_000, "big");
    old.ok(&["mkdir", "/Docs"]);
    old.ok(&["mkdir", "/Docs/Empty"]);
    for data in [b"one".to_vec(), big.clone(), b"three".to_vec()] {
        let f = old.file("notes.txt", &data);
        old.ok(&["upload", &f, "/Docs", "--on-collision", "version", "--wait"]);
    }
    for n in 0..6 {
        let f = old.file("plan.txt", format!("plan {n}").as_bytes());
        old.ok(&["upload", &f, "/", "--on-collision", "version", "--wait"]);
    }
    // The current version is not the newest one.
    let first = old.ok(&["versions", "/plan.txt"])["versions"][4]["revision"].to_string();
    old.ok(&["restore-version", "/plan.txt", &first]);
    let many = PathBuf::from(old.folder("Many"));
    for n in 0..40 {
        fs::write(many.join(format!("{n:02}")), format!("file {n}")).unwrap();
    }
    old.ok(&["upload", &many.display().to_string(), "/", "--wait"]);
    old.ok(&["upload", &old.file("gone.txt", b"gone"), "/", "--wait"]);
    old.ok(&["trash", "/gone.txt"]);
    let paths = ["/Docs/notes.txt", "/plan.txt", "/Many/07"];
    let before = paths.map(|p| versions(&old, p, false));
    assert_eq!((before[0].len(), before[1].len()), (3, 6));
    let (kit, source) = (old.at("kit"), w1.target.clone());

    let mut desk = Desk::new(&w2);
    // The vault of this computer cannot be imported into itself.
    let (code, r) = run(&desk, &start(&desk.at("kit"), &w2.target, &[]));
    assert!(code != 0 && r["error"].as_str().unwrap().contains("this computer"));
    // A look changes nothing.
    let head = desk.ok(&["status"])["head"].clone();
    let (code, r) = run(&desk, &start(&kit, &source, &["--check"]));
    assert_eq!((code, &r["state"]), (0, &json!("checked")), "{r}");
    let h = &r["holds"];
    assert_eq!((&h["folders"], &h["files"]), (&json!(3), &json!(42)), "{r}");
    assert_eq!((&h["versions"], &h["trashLeft"]), (&json!(49), &json!(1)));
    assert_eq!(desk.ok(&["status"])["head"], head);

    // Its identifiers are in the vault and nothing else is.
    desk.d.restart("import-after-record");
    desk.unlock();
    desk.ok(&["import-recovered", "resume"]);
    assert_eq!(desk.d.expect_exit(), 87);
    // In the middle of the versions, with segments that the service has.
    desk.d.restart("after-receipts=3");
    desk.unlock();
    assert_eq!(desk.d.expect_exit(), 87);
    // Right after a commit, which nobody heard of.
    desk.d.restart("import-after-commit");
    desk.unlock();
    assert_eq!(desk.d.expect_exit(), 87);

    // Another device works in the new vault meanwhile.
    let mut other = desk.session(&w2);
    let notes = other.resolve("/Docs/notes.txt").unwrap();
    assert_eq!(other.catalog.nodes[&notes].versions.len(), 2);
    add_version(&mut other, "/Docs/notes.txt", b"by a person");
    add_file(&mut other, "07", b"in the way");
    other.move_to("/07", "/Many").unwrap();
    other.rename("/Docs", "Papers").unwrap();

    desk.d.restart("");
    desk.unlock();
    let r = until(&desk, "complete");
    assert_eq!(r["problemCount"], 0, "{r}");
    assert_eq!(
        (&r["versionsDone"], &r["bytesDone"]),
        (&json!(49), &r["bytes"])
    );

    let after = |p: &str| versions(&desk, p, true);
    assert_eq!(after("/plan.txt"), before[1]);
    // What a person did stays the current state; nothing is there twice.
    let notes = after("/Papers/notes.txt");
    let (mine, theirs): (Vec<_>, Vec<_>) = notes.into_iter().partition(|v| v.2 == 0);
    assert!(mine.len() == 1 && mine[0].0 == b"by a person" && mine[0].3);
    let facts = |v: &Version| (v.0.clone(), v.1, v.2);
    let facts = |all: &[Version]| all.iter().map(facts).collect::<Vec<_>>();
    assert_eq!(facts(&theirs), facts(&before[0]));
    // The name was taken by then.
    let names = desk.ok(&["ls", "/Many"])["entries"].clone();
    let names: Vec<&str> = names
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["name"].as_str().filter(|n| n.starts_with("07")))
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
    let ours = names.iter().find(|n| **n != "07").unwrap();
    assert_eq!(after(&format!("/Many/{ours}")), before[2]);

    // The same import again finds everything there.
    let head = desk.ok(&["status"])["head"].clone();
    let (code, r) = run(&desk, &start(&kit, &source, &["--wait"]));
    assert_eq!((code, &r["state"]), (0, &json!("complete")), "{r}");
    assert_eq!(desk.ok(&["status"])["head"], head);

    // Nothing of the old vault's keys, devices and grants came along.
    let s = desk.session(&w2);
    let theirs = old.session(&w1);
    let grants = |s: &drive_client::Session| -> Vec<drive_archive::Id> {
        let head = &s.history.nodes[*s.history.chain.last().unwrap()];
        head.state.grants.keys().copied().collect()
    };
    let own = grants(&s);
    assert!(!own.is_empty() && grants(&theirs).iter().all(|g| !own.contains(g)));
    let new_kit = PathBuf::from(desk.at("kit"));
    for out in [
        Some(restore_all(&w2, &new_kit)),
        restore_all_with_go(&w2, &new_kit),
    ] {
        let Some(out) = out else { continue };
        let all = restored(&out);
        assert_eq!(all["plan.txt"], b"plan 1");
        assert_eq!(all["Papers/notes.txt"], b"by a person");
        assert_eq!(all["Many/39"], b"file 39");
        // 43 files, and beside them the 3 and 5 versions that are not current.
        assert_eq!(all.len(), 51, "{:?}", all.keys());
        assert!(out.join("Papers/Empty").is_dir());
    }
}

/// An import that begins before the vault exists, with a protected kit and
/// an archive that lacks an object.
#[test]
fn an_import_waits_for_the_new_vault_and_names_what_is_damaged() {
    let Some(w) = world() else { return };
    let archives = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/archives");
    let kit = archives
        .join("kit-passphrase/vault.kit")
        .display()
        .to_string();
    let pass = archives
        .join("kit-passphrase/passphrase.txt")
        .display()
        .to_string();
    let source = archives.join("damage-missing-object/store");
    let dir = w.dir.path().to_path_buf();
    fs::write(dir.join("token"), w.idp.token("owner")).unwrap();
    fs::write(dir.join("pass"), "a passphrase\n").unwrap();
    let bin = workspace_bin("drive-daemon", "drive");
    let mut desk = Desk {
        d: DaemonProc::spawn(&bin, &dir.join("device"), "import-after-folders"),
        pass: dir.join("pass"),
        dir,
    };
    let (code, r) = run(&desk, &start(&kit, &source, &[]));
    assert!(code != 0 && r["error"].as_str().unwrap().contains("passphrase"));
    let (code, r) = run(
        &desk,
        &start(&kit, &source, &["--kit-passphrase-file", &pass, "--wait"]),
    );
    assert_eq!((code, &r["state"]), (0, &json!("waitingForVault")), "{r}");
    assert_eq!(desk.ok(&["status"])["import"], "waitingForVault");

    // It is still there when the daemon ended before there is a vault, and
    // nothing secret is on the disk for it.
    desk.d.restart("import-after-folders");
    until(&desk, "needsPassphrase");
    let kept = every_stored_byte(&desk.dir.join("device/state"));
    let phrase = fs::read_to_string(&pass).unwrap();
    assert!(contains(&kept, b"needsPassphrase") || contains(&kept, b"waitingForVault"));
    assert!(!contains(&kept, phrase.trim().as_bytes()));
    assert!(!contains(&kept, b"AGE-SECRET-KEY"));
    let resume = ["import-recovered", "resume", "--kit-passphrase-file"];
    desk.ok(&[&resume[..], &[&pass]].concat());
    until(&desk, "waitingForVault");

    // The keys of the old vault are gone with the lock.
    let state = |desk: &Desk| until(desk, "needsPassphrase");
    desk.ok(&[
        "create-vault",
        "--service",
        &w.service.url,
        "--token-file",
        &desk.at("token"),
        "--passphrase-file",
        &desk.at("pass"),
        "--kit-out",
        &desk.at("kit"),
    ]);
    assert_eq!(desk.d.expect_exit(), 87, "it went on by itself");
    desk.d.restart("");
    desk.unlock();
    state(&desk);
    desk.ok(&["lock"]);
    assert_eq!(desk.ok(&["status"])["import"], "locked");
    desk.unlock();
    state(&desk);
    desk.ok(&["import-recovered", "resume", "--kit-passphrase-file", &pass]);
    let r = until(&desk, "complete");
    assert_eq!(r["problemCount"], 1, "{r}");
    let p = &r["problems"][0];
    assert_eq!(
        (&p["path"], &p["current"]),
        (&json!("/Photos/large.bin"), &json!(true))
    );
    assert_eq!(
        desk.ok(&["versions", "/Documents/notes.md"])["versions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    // The browser says of the same version when it was written.
    let s = desk.session(&w);
    let id = s.resolve("/Documents/notes.md").unwrap().hex();
    let sealed = s.state.seal("words".to_string().into(), Some(10));
    let browser = |req: Value| -> Value {
        let (text, _) = drive_web::call_with(&req.to_string(), &[], clock);
        let v: Value = serde_json::from_str(&text).unwrap();
        assert!(v["error"].is_null(), "{req}: {v}");
        v["ok"].clone()
    };
    let token = w.idp.token("owner");
    browser(json!({"op": "connect", "base": w.service.url, "token": token}));
    let state_text = base64::engine::general_purpose::STANDARD.encode(sealed);
    browser(json!({"op": "openVault", "state": state_text, "passphrase": "words"}));
    let theirs = browser(json!({"op": "versions", "id": id}));
    let ours = desk.ok(&["versions", "/Documents/notes.md"]);
    for n in 0..2 {
        let at = |v: &Value| v["versions"][n]["imported"].clone();
        assert!(at(&theirs)["at"].as_u64().unwrap() > 0, "{theirs}");
        assert_eq!(at(&theirs), at(&ours));
    }

    // Another copy has the object: the same import brings what is missing.
    let whole = archives.join("history/store").display().to_string();
    let more = ["--source", &whole, "--kit-passphrase-file", &pass, "--wait"];
    let (code, r) = run(&desk, &start(&kit, &source, &more));
    assert_eq!((code, &r["problemCount"]), (0, &json!(0)), "{r}");
    assert_eq!(versions(&desk, "/Photos/large.bin", true).len(), 1);

    // A journal never holds the passphrase or a key in the clear.
    let journal = every_stored_byte(&desk.dir.join("device/state"));
    let phrase = fs::read_to_string(&pass).unwrap();
    assert!(!contains(&journal, phrase.trim().as_bytes()));
    assert!(!contains(&journal, b"AGE-SECRET-KEY"));
}

/// From a bucket, with a pause, a storage that goes away, a cancel and a
/// second start; and the vaults that an import refuses.
#[test]
fn an_import_from_a_bucket_stops_and_goes_on() {
    let Some(w) = world() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let Some(s3) = S3Server::start(tmp.path()) else {
        skip("DRIVE_TEST_S3FS is not set");
        return;
    };
    let history = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/archives/history");
    let bucket = s3.bucket("old");
    let copied = std::process::Command::new("cp")
        .arg("-r")
        .arg(history.join("store"))
        .arg(bucket.join("vault"))
        .status();
    assert!(copied.unwrap().success());
    let mut desk = Desk::new(&w);
    let kit = history.join("vault.kit").display().to_string();
    let args = [
        "import-recovered",
        "start",
        "--kit",
        &kit,
        "--source",
        "s3://old/vault",
        "--endpoint",
        &s3.endpoint,
        "--region",
        "us-east-1",
        "--profile",
        "drill",
        "--check",
    ];
    let none = Path::new("/nonexistent");
    let envs = [
        ("AWS_SHARED_CREDENTIALS_FILE", &s3.credentials as &Path),
        ("AWS_CONFIG_FILE", none),
    ];
    let start = |desk: &Desk| {
        let (code, r) = desk.d.cli_env(&args, &envs);
        assert_eq!((code, &r["state"]), (0, &json!("checked")), "{r}");
        assert_eq!(r["problemCount"], 0);
        r
    };

    // A vault with something in it is not new.
    desk.ok(&["mkdir", "/Mine"]);
    start(&desk);
    desk.ok(&["import-recovered", "resume"]);
    let r = until(&desk, "blocked");
    assert!(r["reason"].as_str().unwrap().contains("not empty"), "{r}");
    let folder = history.join("store").display().to_string();
    let again = desk.refused(&[&args[..5], &[&folder]].concat());
    assert!(again.contains("already"), "{again}");
    desk.ok(&["import-recovered", "cancel"]);
    desk.ok(&["trash", "/Mine"]);

    // Canceled after the folders and the first version.
    let r = start(&desk);
    let all = r["versions"].as_u64().unwrap();
    desk.d.restart("import-after-commit");
    desk.unlock();
    desk.ok(&["import-recovered", "resume"]);
    assert_eq!(desk.d.expect_exit(), 87);
    desk.d.restart("");
    // The storage of the old vault is away: that is no damage.
    let away = s3.root.with_extension("away");
    fs::rename(&s3.root, &away).unwrap();
    desk.unlock();
    let r = until(&desk, "waitingForNetwork");
    assert_eq!(r["problemCount"], 0, "{r}");
    desk.ok(&["import-recovered", "pause"]);
    assert_eq!(until(&desk, "paused")["active"], true);
    fs::rename(&away, &s3.root).unwrap();
    desk.ok(&["lock"]);
    desk.unlock();
    until(&desk, "paused");
    desk.ok(&["import-recovered", "cancel"]);
    assert!(desk
        .refused(&["import-recovered", "resume"])
        .contains("no import"));

    start(&desk);
    let (code, r) = desk.d.cli(&["import-recovered", "resume", "--wait"]);
    assert_eq!((code, &r["versionsDone"]), (0, &json!(all)), "{r}");
    let kit = PathBuf::from(desk.at("kit"));
    let restored = restored(&restore_all(&w, &kit));
    // What the fixture says about its own restore.
    let digest = |name: &str| drive_archive::Digest::of(&restored[name]).hex();
    for (name, want) in [
        (
            "Documents/notes.md",
            "aed44669e5d86e5a5da41fb6a34b41871ee2885595513ef806e1d09406aa1c5a",
        ),
        (
            "Photos/large.bin",
            "d7d402103b448ecb7527172828ed91ddfe34035dc02c473d2e9d6ee230b8295b",
        ),
        (
            "Documents/empty.txt",
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262",
        ),
    ] {
        assert_eq!(digest(name), want, "{name}");
    }
    let notes = desk.ok(&["versions", "/Documents/notes.md"]);
    assert_eq!(notes["versions"].as_array().unwrap().len(), 2);

    // Another old vault does not go into the same new one.
    let Some(w3) = world() else { return };
    let third = Desk::new(&w3);
    desk.ok(&[
        "import-recovered",
        "start",
        "--kit",
        &third.at("kit"),
        "--source",
        &w3.target.display().to_string(),
    ]);
    let r = until(&desk, "blocked");
    assert!(
        r["reason"].as_str().unwrap().contains("another vault"),
        "{r}"
    );
}

/// A mount of a program gives a file another inode at any time: the size and
/// the time stand for it there. Elsewhere it is another file.
#[test]
fn a_file_with_a_new_inode_goes_on_only_on_a_mount_of_a_program() {
    let Some(w) = world() else { return };
    let mut desk = Desk::new(&w);
    let mount = desk.folder("mount");
    let (bin, home) = (desk.d.bin.clone(), desk.d.home.clone());
    // The same bytes and times under a new inode, as after a new mount.
    let again = |path: &str| {
        use std::os::unix::fs::MetadataExt;
        let at = fs::metadata(path).unwrap();
        let copy = format!("{path}.new");
        fs::copy(path, &copy).unwrap();
        let f = fs::File::options().write(true).open(&copy).unwrap();
        f.set_modified(at.modified().unwrap()).unwrap();
        fs::rename(&copy, path).unwrap();
        let now = fs::metadata(path).unwrap();
        assert_ne!(now.ino(), at.ino());
        assert_eq!(now.mtime_nsec(), at.mtime_nsec());
    };
    let inside = desk.file("mount/a.bin", &sample(2_500_000, "a"));
    let outside = desk.file("b.bin", &sample(2_500_000, "b"));
    let other = desk.file("mount/c.bin", &sample(2_500_000, "c"));
    desk.ok(&["pause"]);
    let jobs = [&inside, &outside, &other].map(|f| {
        let r = desk.ok(&["upload", f, "/"]);
        r["job"].as_i64().unwrap()
    });
    let _ = desk.d.child.kill();
    let _ = desk.d.child.wait();
    again(&inside);
    again(&outside);
    fs::write(&other, sample(2_500_000, "d")).unwrap();
    let envs = [("DRIVE_TEST_PROGRAM_MOUNT", &mount[..])];
    desk.d = DaemonProc::spawn_with(&bin, &home, "", &[], &envs);
    desk.unlock();
    desk.ok(&["resume"]);
    desk.wait(jobs[0], "complete");
    for blocked in &jobs[1..] {
        let j = desk.wait(*blocked, "blocked");
        assert!(
            j["reason"].as_str().unwrap().contains("source changed"),
            "{j}"
        );
    }
}
