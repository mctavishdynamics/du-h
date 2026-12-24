//! The command line and the daemon at a service with several accounts; see
//! `common`. What a customer sees and does with each of the three hosted
//! profiles, and what is still there when the operator is gone.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::*;
use serde_json::{json, Value};

/// A computer of a customer who has no vault yet.
struct Computer {
    d: DaemonProc,
    dir: PathBuf,
    service: String,
    credentials: PathBuf,
}

impl Computer {
    fn new(w: &World, who: &str, s3: Option<&S3Server>) -> Self {
        let dir = w.dir.path().join(who);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("token"), w.idp.token(who)).unwrap();
        fs::write(dir.join("pass"), "a passphrase\n").unwrap();
        let bin = workspace_bin("drive-daemon", "drive");
        Self {
            d: DaemonProc::spawn_with(&bin, &dir.join("device"), "", &[], &[]),
            service: w.service.url.clone(),
            credentials: s3.map_or("/nonexistent".into(), |s| s.credentials.clone()),
            dir,
        }
    }

    fn at(&self, name: &str) -> String {
        self.dir.join(name).display().to_string()
    }

    fn cli(&self, args: &[&str]) -> (i32, Value) {
        let env = [
            ("AWS_SHARED_CREDENTIALS_FILE", self.credentials.as_path()),
            ("AWS_CONFIG_FILE", Path::new("/nonexistent")),
        ];
        self.d.cli_env(args, &env)
    }

    fn ok(&self, args: &[&str]) -> Value {
        let (code, r) = self.cli(args);
        assert_eq!(code, 0, "{args:?}: {r}");
        r
    }

    fn refused(&self, args: &[&str]) -> String {
        let (code, r) = self.cli(args);
        assert_ne!(code, 0, "{args:?}: {r}");
        r["error"].as_str().unwrap_or_default().to_string()
    }

    /// The account before there is a vault on this computer.
    fn account(&self, args: &[&str]) -> (i32, Value) {
        let token = self.at("token");
        let mut all = vec!["account"];
        all.extend(args);
        all.extend(["--service", &self.service, "--token-file", &token]);
        self.cli(&all)
    }

    fn create(&self, profile: &str) {
        let made = self.ok(&[
            "create-vault",
            "--service",
            &self.service,
            "--token-file",
            &self.at("token"),
            "--passphrase-file",
            &self.at("pass"),
            "--kit-out",
            &self.at("kit"),
            "--profile",
            profile,
            "--accept-dependence",
        ]);
        assert!(made["vault"].is_string(), "{made}");
    }

    fn upload(&self, name: &str, data: &[u8]) {
        fs::write(self.dir.join(name), data).unwrap();
        self.ok(&["upload", &self.at(name), "/", "--wait"]);
    }

    fn storage(&self, s3: &S3Server, kind: &str) -> Value {
        s3.bucket("theirs");
        let (code, r) = self.account(&[
            "storage",
            "set",
            kind,
            "s3://theirs/vault",
            "--endpoint",
            &s3.endpoint,
            "--profile",
            "drill",
        ]);
        assert_eq!(code, 0, "{r}");
        r
    }

    /// The own way to the bucket, which the service never hears of.
    fn own_way(&self, s3: &S3Server) {
        self.ok(&[
            "access",
            "add",
            "mine",
            "--source",
            "s3://theirs/vault",
            "--endpoint",
            &s3.endpoint,
            "--profile",
            "drill",
        ]);
    }

    fn restore(&self, root: &Path, to: &str) -> Result<PathBuf, String> {
        let out = self.dir.join(to);
        let r = Command::new(reader())
            .args(["restore", "--key-file", &self.at("kit"), "--source"])
            .arg(root)
            .arg("--output")
            .arg(&out)
            .output()
            .unwrap();
        match r.status.success() {
            true => Ok(out),
            false => Err(String::from_utf8_lossy(&r.stderr).into()),
        }
    }
}

fn world() -> Option<(World, S3Server, tempfile::TempDir)> {
    let tmp = tempfile::tempdir().unwrap();
    let made =
        S3Server::start(tmp.path()).and_then(|s3| Some((World::configured(HOSTED, "")?, s3, tmp)));
    if made.is_none() {
        skip("no test database or no S3 server");
    }
    made
}

fn code_for(w: &World) -> String {
    format!(
        "{}{}",
        drive_protocol::account::ACCOUNT_CODE,
        invite_account(w, None)
    )
}

#[test]
fn an_invited_account_with_the_provider_alone_takes_its_files_along() {
    let Some((mut w, _s3, _tmp)) = world() else {
        return;
    };
    let c = Computer::new(&w, "guest", None);
    let (_, r) = c.account(&[]);
    assert_eq!((&r["state"], &r["vaults"]), (&json!("none"), &json!([])));
    let (code, r) = c.account(&["accept", "drive-account-wrong"]);
    assert!(code != 0 && r["error"].as_str().unwrap().contains("no code"));
    let wrong = format!("drive-account-{}", "0".repeat(64));
    assert_ne!(c.account(&["accept", &wrong]).0, 0);
    let (code, r) = c.account(&["accept", &code_for(&w)]);
    assert_eq!((code, &r["state"]), (0, &json!("active")), "{r}");

    c.create("hostedProviderOnly");
    let p = c.ok(&["profile"]);
    assert_eq!(p["profile"], "hostedProviderOnly");
    assert_eq!(
        (&p["independent"], &p["differs"]),
        (&json!(false), &json!(false))
    );
    let fits: Vec<&Value> = (p["choices"].as_array().unwrap().iter())
        .filter(|c| c["fits"] == true)
        .map(|c| &c["id"])
        .collect();
    assert_eq!(fits, ["hostedProviderOnly"]);
    let why = c.refused(&["profile", "hostedWithMirror", "--accept-dependence"]);
    assert!(why.contains("a provider alone"), "{why}");

    c.upload("one", &sample(1_200_000, "one"));
    let to = c.dir.join("export");
    let r = c.ok(&["account", "export", &to.display().to_string()]);
    assert_eq!((&r["state"], &r["lost"]), (&json!("complete"), &json!(0)));
    let all = r["files"].as_u64().unwrap();
    assert_eq!(r["fetched"], all);

    // A damaged file is fetched again, one that is there is not.
    let mut objects = Vec::new();
    let mut stack = vec![to.join("archive/objects")];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(d).unwrap().flatten() {
            match e.file_type().unwrap().is_dir() {
                true => stack.push(e.path()),
                false => objects.push(e.path()),
            }
        }
    }
    let size = fs::metadata(&objects[0]).unwrap().len() as usize;
    fs::write(&objects[0], vec![0; size]).unwrap();
    let r = c.ok(&["account", "export", &to.display().to_string()]);
    assert_eq!(
        (&r["files"], &r["fetched"]),
        (&json!(all), &json!(1)),
        "{r}"
    );
    // Not among the files of the person.
    let why = c.refused(&["account", "export", &c.dir.display().to_string()]);
    assert!(why.contains("other files"), "{why}");
    let records: Value =
        serde_json::from_slice(&fs::read(to.join("account.json")).unwrap()).unwrap();
    assert!(records.to_string().contains("guest"), "{records}");

    // The folder is a read path like every other, until its check is old.
    c.ok(&[
        "access",
        "add",
        "export",
        "--source",
        &to.display().to_string(),
    ]);
    c.ok(&["access", "check", "export"]);
    assert_eq!(c.ok(&["profile"])["independent"], true);

    c.upload("two", b"after the export");
    w.service.stop();
    fs::remove_dir_all(&w.target).unwrap();
    let out = c.restore(&to, "restored").unwrap();
    assert_eq!(fs::read(out.join("one")).unwrap(), sample(1_200_000, "one"));
    assert!(!out.join("two").exists());
}

/// Who lost every device has the kit and the sign-in. That is enough.
#[test]
fn an_export_needs_no_device() {
    let Some((w, _s3, _tmp)) = world() else {
        return;
    };
    account(&w, "guest", None);
    let (mut s, kit, _) = vault_of(&w, "guest");
    add_file(&mut s, "kept", &sample(90_000, "kept"));
    let c = Computer::new(&w, "guest", None);
    let to = c.dir.join("export");
    let (code, r) = c.account(&["export", &to.display().to_string()]);
    assert_eq!((code, &r["state"]), (0, &json!("complete")), "{r}");
    fs::write(c.at("kit"), kit.render(None, None)).unwrap();
    let out = c.restore(&to, "restored").unwrap();
    assert_eq!(fs::read(out.join("kept")).unwrap(), sample(90_000, "kept"));

    // A file that the service lost is named, and the rest comes.
    let lost = files_below(&w.target.join("archive/objects")).remove(0);
    fs::remove_file(&lost).unwrap();
    let again = c.dir.join("again");
    let (code, r) = c.account(&["export", &again.display().to_string()]);
    assert_eq!((code, &r["state"]), (3, &json!("incomplete")), "{r}");
    let name = lost.file_name().unwrap().to_str().unwrap();
    assert!(r["lostFiles"].to_string().contains(name), "{r}");
}

fn files_below(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir).unwrap().flatten() {
        match e.file_type().unwrap().is_dir() {
            true => out.extend(files_below(&e.path())),
            false => out.push(e.path()),
        }
    }
    out
}

#[test]
fn a_mirror_and_a_bucket_are_recoverable_only_after_their_check() {
    let Some((mut w, s3, _tmp)) = world() else {
        return;
    };
    let c = Computer::new(&w, "guest", Some(&s3));
    assert_eq!(c.account(&["accept", &code_for(&w)]).0, 0);
    let r = c.storage(&s3, "mirror");
    assert_eq!(r["storage"]["kind"], "mirror");
    assert!(!r.to_string().contains(S3_SECRET) && !r.to_string().contains(S3_ACCESS));

    c.create("hostedWithMirror");
    c.upload("one", &sample(400_000, "one"));
    let head = c.ok(&["status"])["head"].as_u64().unwrap();
    let own = || {
        let all = c.ok(&["storage"]);
        let t = all["targets"].as_array().unwrap().clone();
        t.into_iter().find(|t| t["role"] == "customer").unwrap()
    };
    until("the mirror covers the head", || {
        own()["covered"] == head && own()["pendingBytes"] == 0
    });
    // The word of the service is no check.
    let p = c.ok(&["profile"]);
    assert_eq!(
        (&p["independent"], &p["differs"]),
        (&json!(false), &json!(false))
    );
    assert_eq!(own()["provisional"], true);
    c.own_way(&s3);
    c.ok(&["access", "check", "mine"]);
    assert_eq!(c.ok(&["profile"])["independent"], true);
    assert_eq!(own()["provisional"], false);

    // The same place as a bucket: the profile no longer fits what is there.
    let (code, r) = c.account(&[
        "storage",
        "set",
        "bucket",
        "s3://theirs/vault",
        "--endpoint",
        &s3.endpoint,
    ]);
    assert_eq!(code, 0, "{r}");
    until("it counts", || {
        c.ok(&["account"])["storage"]["whole"] == true
    });
    assert_eq!(c.ok(&["profile"])["differs"], true);
    c.ok(&["profile", "hostedCustomerBucket", "--accept-dependence"]);
    c.upload("two", b"in the bucket when it is saved");
    w.service.stop();
    fs::remove_dir_all(&w.target).unwrap();
    let out = c
        .restore(&s3.root.join("theirs/vault"), "restored")
        .unwrap();
    assert_eq!(fs::read(out.join("one")).unwrap(), sample(400_000, "one"));
    assert!(out.join("two").exists());
}

#[test]
fn a_suspended_and_a_closing_account_on_the_command_line() {
    let Some((w, _s3, _tmp)) = world() else {
        return;
    };
    let c = Computer::new(&w, "guest", None);
    assert_eq!(c.account(&["accept", &code_for(&w)]).0, 0);
    c.create("hostedProviderOnly");
    c.upload("one", b"one");
    w.sql("UPDATE accounts SET suspended_at = now() WHERE account LIKE '%|guest'");
    fs::write(c.at("two"), b"two").unwrap();
    let job = c.ok(&["upload", &c.at("two"), "/"])["job"].to_string();
    until("the upload says what stops it", || {
        let j = c.ok(&["jobs"]);
        let j = j["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["job"] == job.parse::<u64>().unwrap());
        j.is_some_and(|j| j["state"] == "blocked" && j.to_string().contains("accountSuspended"))
    });
    fs::create_dir(c.at("back")).unwrap();
    c.ok(&["download", "/one", &c.at("back"), "--wait"]);
    w.sql("UPDATE accounts SET suspended_at = NULL WHERE account LIKE '%|guest'");
    c.ok(&["resume", &job]);
    c.ok(&["wait", &job, "--timeout", "60"]);

    // Without a word of the person nothing closes.
    let why = c.refused(&["account", "close"]);
    assert!(why.contains("nothing was changed"), "{why}");
    assert_eq!(c.ok(&["account"])["state"], "active");
    assert!(c.ok(&["account"])["losses"]
        .to_string()
        .contains("nothing of it is left"));
    let r = c.ok(&["account", "close", "--yes"]);
    assert_eq!(r["state"], "closing");
    assert!(r["closing"]["after"].as_u64().unwrap() > clock() + 29 * 86400);
    c.ok(&["account", "export", &c.at("export")]);
    assert_eq!(c.ok(&["account", "reopen"])["state"], "active");
    c.upload("three", b"three");
}
