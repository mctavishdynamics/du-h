//! Runs every case of `fixtures/manifest.json` against the drive-recover
//! binary. The Go reader runs the same manifest with its own runner.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("conformance")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Every regular file below `root`, without following links, except the
/// restore journal.
fn files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let path = e.path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            if rel == ".drive-restore" {
                continue;
            }
            if meta.is_dir() {
                walk(root, &path, out);
            } else if meta.is_file() {
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    walk(root, root, &mut out);
    out
}

fn run_case(case: &Value, s3: Option<&S3Server>) -> Result<(), String> {
    let name = case["name"].as_str().unwrap();
    let work = scratch(&format!("{}{name}", if s3.is_some() { "s3-" } else { "" }));
    let output = work.join("output");
    let outside = work.join("outside");
    fs::create_dir_all(&outside).unwrap();
    if case["command"] == "export-catalog" {
        fs::create_dir_all(&output).unwrap();
    }
    if let Some(setup) = case["setup"].as_array() {
        fs::create_dir_all(&output).unwrap();
        for step in setup {
            if let Some(link) = step["symlink"].as_str() {
                let target = step["target"]
                    .as_str()
                    .unwrap()
                    .replace("{outside}", &outside.to_string_lossy());
                #[cfg(unix)]
                std::os::unix::fs::symlink(target, output.join(link)).unwrap();
                #[cfg(windows)]
                std::os::windows::fs::symlink_dir(target, output.join(link)).unwrap();
            }
        }
    }
    let args: Vec<String> = case["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| {
            a.as_str()
                .unwrap()
                .replace("{output}", &output.to_string_lossy())
        })
        .collect();
    let args = match s3 {
        Some(server) => server.rewrite(&args),
        None => args,
    };
    let repeat = case["repeat"].as_u64().unwrap_or(1);
    let mut stdout = String::new();
    let mut code = None;
    for _ in 0..repeat {
        let result = Command::new(env!("CARGO_BIN_EXE_drive-recover"))
            .arg(case["command"].as_str().unwrap())
            .args(&args)
            .current_dir(fixtures())
            .envs(s3.map(|s| s.env()).unwrap_or_default())
            .output()
            .map_err(|e| format!("cannot run the reader: {e}"))?;
        stdout = String::from_utf8_lossy(&result.stdout).into_owned()
            + &String::from_utf8_lossy(&result.stderr);
        code = result.status.code();
    }
    let expect = &case["expect"];
    let want = expect["exit"].as_i64().unwrap() as i32;
    if code != Some(want) {
        return Err(format!("exit {code:?}, expected {want}\n{stdout}"));
    }
    if stdout.chars().any(|c| c.is_control() && c != '\n') {
        return Err(format!("control characters in the output\n{stdout:?}"));
    }
    if let Some(text) = expect["stdoutContains"].as_str() {
        if !stdout.contains(text) {
            return Err(format!("output does not contain {text:?}\n{stdout}"));
        }
    }
    if let Some(text) = expect["stdoutExcludes"].as_str() {
        if stdout.contains(text) {
            return Err(format!("output contains {text:?}\n{stdout}"));
        }
    }
    let written = files(&output);
    // A JSON document, without its freshness field, which is text for people.
    for (path, want) in expect["json"].as_object().into_iter().flatten() {
        let bytes = written.get(path).ok_or(format!("no {path}\n{stdout}"))?;
        let mut got: Value = serde_json::from_slice(bytes).map_err(|e| format!("{path}: {e}"))?;
        if let Some(fields) = got.as_object_mut() {
            fields.remove("freshness");
        }
        if got != *want {
            return Err(format!("{path} is {got:#}, expected {want:#}"));
        }
    }
    if let Some(expected) = expect["files"].as_object() {
        let got: Vec<&String> = written.keys().collect();
        let want: Vec<&String> = expected.keys().collect();
        if got != want {
            return Err(format!("files {got:?}, expected {want:?}\n{stdout}"));
        }
        for (path, digest) in expected {
            if let Some(d) = digest.as_str() {
                let actual = blake3::hash(&written[path]).to_hex().to_string();
                if actual != d {
                    return Err(format!("{path} has digest {actual}, expected {d}"));
                }
            }
        }
    }
    if let Some(absent) = expect["absent"].as_array() {
        for p in absent {
            if written.contains_key(p.as_str().unwrap()) {
                return Err(format!("{p} must not be written"));
            }
        }
    }
    if let Some(entries) = expect["nameMap"].as_array() {
        let map: Value =
            serde_json::from_slice(&written["restore-name-map.json"]).map_err(|e| e.to_string())?;
        let list = map["entries"].as_array().ok_or("name map has no entries")?;
        for e in entries {
            let found = list.iter().any(|m| {
                m["writtenPath"] == e["writtenPath"] && m["originalName"] == e["originalName"]
            });
            if !found {
                return Err(format!("name map lacks {e}"));
            }
        }
        if list.len() != entries.len() {
            return Err(format!(
                "name map has {} entries, expected {}",
                list.len(),
                entries.len()
            ));
        }
    }
    if expect["outsideEmpty"].as_bool() == Some(true)
        && fs::read_dir(&outside).unwrap().next().is_some()
    {
        return Err("the reader wrote outside the output".into());
    }
    Ok(())
}

/// A signature-checking S3 server (s3s-fs) that holds a copy of every
/// fixture source in one bucket, so that the same cases run over S3.
struct S3Server {
    child: std::process::Child,
    port: u16,
    creds: PathBuf,
}

impl S3Server {
    fn start(bin: &str) -> Self {
        let work = scratch("s3-server");
        let bucket = work.join("data/fixtures");
        copy_tree(&fixtures().join("archives"), &bucket.join("archives"));
        let creds = work.join("credentials");
        fs::write(
            &creds,
            "[fixtures]\naws_access_key_id = AKFIXTURES\naws_secret_access_key = fixture/secret+key\n",
        )
        .unwrap();
        // Below the range of outgoing connections and beside the blocks of
        // the service tests, so that nothing takes it before the server.
        let port = (19_000..20_000)
            .cycle()
            .skip(std::process::id() as usize % 1000)
            .take(1000)
            .find(|p| std::net::TcpListener::bind(("127.0.0.1", *p)).is_ok())
            .expect("a free port");
        let child = Command::new(bin)
            .args(["--host", "127.0.0.1", "--port", &port.to_string()])
            .args([
                "--access-key",
                "AKFIXTURES",
                "--secret-key",
                "fixture/secret+key",
            ])
            .arg(work.join("data"))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("start s3s-fs");
        common::until("the S3 server answers", || {
            std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
        });
        Self { child, port, creds }
    }

    fn rewrite(&self, args: &[String]) -> Vec<String> {
        let mut out = Vec::new();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            out.push(a.clone());
            if a == "--source" {
                let dir = it.next().unwrap();
                out.pop();
                out.push("--source".into());
                out.push(format!("s3://fixtures/{dir}"));
            }
        }
        out.extend(
            [
                "--endpoint",
                &format!("http://127.0.0.1:{}", self.port),
                "--profile",
                "fixtures",
            ]
            .map(String::from),
        );
        out
    }

    fn env(&self) -> Vec<(String, String)> {
        vec![
            (
                "AWS_SHARED_CREDENTIALS_FILE".into(),
                self.creds.to_string_lossy().into_owned(),
            ),
            ("AWS_CONFIG_FILE".into(), "/nonexistent".into()),
        ]
    }
}

impl Drop for S3Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Copies regular files only: S3 holds no links.
fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap().flatten() {
        let meta = fs::symlink_metadata(e.path()).unwrap();
        if meta.is_dir() {
            copy_tree(&e.path(), &to.join(e.file_name()));
        } else if meta.is_file() {
            fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
    }
}

fn run_all(s3: Option<&S3Server>) {
    let manifest: Value = serde_json::from_slice(
        &fs::read(fixtures().join("manifest.json")).expect("fixtures/manifest.json"),
    )
    .unwrap();
    let mut failures = Vec::new();
    let cases = manifest["cases"].as_array().unwrap();
    for case in cases {
        // Windows has no name with a control character, so this one cannot
        // be restored exactly there; the other name cases cover the rest.
        if cfg!(windows) && case["name"] == "names-control-restore" {
            println!("skip names-control-restore: no such name on Windows");
            continue;
        }
        match run_case(case, s3) {
            Ok(()) => println!("ok   {}", case["name"].as_str().unwrap()),
            Err(e) => {
                println!("FAIL {}: {e}", case["name"].as_str().unwrap());
                failures.push(case["name"].as_str().unwrap().to_string());
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} cases failed: {failures:?}",
        failures.len(),
        cases.len()
    );
}

#[test]
fn reader_conformance() {
    run_all(None);
}

/// The same cases with every source read over S3, from the s3s-fs binary
/// that DRIVE_TEST_S3FS names. Without it the test fails, unless
/// DRIVE_TEST_ALLOW_SKIP=1.
#[test]
fn reader_conformance_over_s3() {
    let Ok(bin) = std::env::var("DRIVE_TEST_S3FS") else {
        assert!(
            std::env::var("DRIVE_TEST_ALLOW_SKIP").is_ok_and(|v| v == "1"),
            "this test cannot run: DRIVE_TEST_S3FS is not set. See `cargo xtask test-setup`"
        );
        eprintln!("skipped: DRIVE_TEST_S3FS is not set");
        return;
    };
    let server = S3Server::start(&bin);
    run_all(Some(&server));
}

/// Version 1 is frozen for reading: the files of every fixture and the
/// outcome of every case stay as `frozen.txt` records them. A new case is
/// added with `drive-fixtures --add fixtures`, which records it.
#[test]
fn the_frozen_fixtures_are_unchanged() {
    let root = fixtures();
    let text = fs::read_to_string(root.join("frozen.txt")).unwrap();
    let manifest: Value =
        serde_json::from_slice(&fs::read(root.join("manifest.json")).unwrap()).unwrap();
    let mut now = BTreeMap::new();
    for dir in ["archives", "kat"] {
        for (rel, bytes) in files(&root.join(dir)) {
            let digest = blake3::hash(&bytes).to_hex().to_string();
            now.insert(format!("file {dir}/{rel}"), digest);
        }
    }
    for c in manifest["cases"].as_array().unwrap() {
        let key = format!("case {}", c["name"].as_str().unwrap());
        now.insert(key, format!("exit {}", c["expect"]["exit"]));
    }
    let mut frozen = 0;
    for line in text.lines() {
        let (key, value) = line.split_once(" = ").unwrap();
        assert_eq!(now.remove(key).as_deref(), Some(value), "{key} changed");
        frozen += 1;
    }
    assert!(frozen > 1000, "only {frozen} entries are frozen");
    assert!(now.is_empty(), "not recorded: {now:?}");
}
