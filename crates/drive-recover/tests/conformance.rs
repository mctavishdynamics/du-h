//! Runs every case of `fixtures/manifest.json` against the drive-recover
//! binary. The Go reader runs the same manifest with its own runner.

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
                .into_owned();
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

fn run_case(case: &Value) -> Result<(), String> {
    let name = case["name"].as_str().unwrap();
    let work = scratch(name);
    let output = work.join("output");
    let outside = work.join("outside");
    fs::create_dir_all(&outside).unwrap();
    if let Some(setup) = case["setup"].as_array() {
        fs::create_dir_all(&output).unwrap();
        for step in setup {
            if let Some(link) = step["symlink"].as_str() {
                let target = step["target"]
                    .as_str()
                    .unwrap()
                    .replace("{outside}", &outside.to_string_lossy());
                std::os::unix::fs::symlink(target, output.join(link)).unwrap();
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
    let repeat = case["repeat"].as_u64().unwrap_or(1);
    let mut stdout = String::new();
    let mut code = None;
    for _ in 0..repeat {
        let result = Command::new(env!("CARGO_BIN_EXE_drive-recover"))
            .arg(case["command"].as_str().unwrap())
            .args(&args)
            .current_dir(fixtures())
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
    if let Some(text) = expect["stdoutContains"].as_str() {
        if !stdout.contains(text) {
            return Err(format!("output does not contain {text:?}\n{stdout}"));
        }
    }
    let written = files(&output);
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

#[test]
fn reader_conformance() {
    let manifest: Value = serde_json::from_slice(
        &fs::read(fixtures().join("manifest.json")).expect("fixtures/manifest.json"),
    )
    .unwrap();
    let mut failures = Vec::new();
    let cases = manifest["cases"].as_array().unwrap();
    for case in cases {
        match run_case(case) {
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
