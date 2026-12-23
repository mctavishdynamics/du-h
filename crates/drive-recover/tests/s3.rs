//! The reader against storage that fails: an S3 server that cuts downloads
//! and answers 503, and a local root with an object that cannot be read.

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

const KIT: &str = "archives/history/vault.kit";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("s3").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    /// Half of the body, then the connection ends.
    Cut,
    /// 503 with the wish to wait one second.
    Busy,
}

/// Serves `root` as the bucket `vault`. `faults` are the answers to the
/// first requests for each key that they name; the last one of a list that
/// ends in `None` repeats for ever.
struct Server {
    port: u16,
    seen: Arc<Mutex<HashMap<String, usize>>>,
}

type Plan = Arc<dyn Fn(&str, usize) -> Option<Fault> + Send + Sync>;

impl Server {
    fn start(root: PathBuf, plan: Plan) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(HashMap::new()));
        let shared = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (root, plan, seen) = (root.clone(), plan.clone(), shared.clone());
                std::thread::spawn(move || answer(stream, &root, &plan, &seen));
            }
        });
        Self { port, seen }
    }
}

fn answer(mut stream: TcpStream, root: &Path, plan: &Plan, seen: &Mutex<HashMap<String, usize>>) {
    let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
    let Some(Ok(first)) = lines.next() else {
        return;
    };
    for l in lines.by_ref() {
        if l.map_or(true, |l| l.is_empty()) {
            break;
        }
    }
    let target = first.split(' ').nth(1).unwrap().to_string();
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let (key, body) = if query.contains("list-type") {
        let prefix = query
            .split('&')
            .find_map(|p| p.strip_prefix("prefix="))
            .unwrap()
            .replace("%2F", "/");
        let mut keys = Vec::new();
        walk(root, root, &mut keys);
        keys.sort();
        let items: String = keys
            .iter()
            .filter(|k| k.starts_with(&prefix))
            .map(|k| format!("<Contents><Key>{k}</Key></Contents>"))
            .collect();
        let xml = format!("<R>{items}<IsTruncated>false</IsTruncated></R>");
        (format!("list {prefix}"), Some(xml.into_bytes()))
    } else {
        let key = path.strip_prefix("/vault/").unwrap().to_string();
        let body = fs::read(root.join(&key)).ok();
        (key, body)
    };
    let nth = {
        let mut seen = seen.lock().unwrap();
        let n = seen.entry(key.clone()).or_default();
        *n += 1;
        *n - 1
    };
    let head = |code: &str, extra: &str, len: usize| {
        format!("HTTP/1.1 {code}\r\n{extra}Content-Length: {len}\r\nConnection: close\r\n\r\n")
    };
    let _ = match (plan(&key, nth), body) {
        (Some(Fault::Busy), _) => {
            stream.write_all(head("503 Slow Down", "Retry-After: 1\r\n", 0).as_bytes())
        }
        (_, None) => stream.write_all(head("404 Not Found", "", 0).as_bytes()),
        (Some(Fault::Cut), Some(b)) => stream
            .write_all(head("200 OK", "", b.len()).as_bytes())
            .and_then(|_| stream.write_all(&b[..b.len() / 2])),
        (None, Some(b)) => stream
            .write_all(head("200 OK", "", b.len()).as_bytes())
            .and_then(|_| stream.write_all(&b)),
    };
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
    for e in fs::read_dir(dir).unwrap().flatten() {
        if e.file_type().unwrap().is_dir() {
            walk(root, &e.path(), out);
        } else {
            let rel = e.path().strip_prefix(root).unwrap().to_path_buf();
            out.push(rel.to_string_lossy().into_owned());
        }
    }
}

fn read(work: &Path, server: &Server, args: &[&str]) -> Output {
    let creds = work.join("credentials");
    fs::write(
        &creds,
        "[default]\naws_access_key_id = A\naws_secret_access_key = B\n",
    )
    .unwrap();
    Command::new(env!("CARGO_BIN_EXE_drive-recover"))
        .args(args)
        .args(["--key-file", KIT, "--source", "s3://vault"])
        .args(["--endpoint", &format!("http://127.0.0.1:{}", server.port)])
        .env("AWS_SHARED_CREDENTIALS_FILE", creds)
        .env("AWS_CONFIG_FILE", "/nonexistent")
        .current_dir(fixtures())
        .output()
        .unwrap()
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn a_restore_goes_on_through_cut_downloads_and_an_overloaded_storage() {
    let work = scratch("retry");
    // The first object that is read is cut twice and refused three times;
    // the listing of the records is cut once.
    let chosen: Mutex<Option<String>> = Mutex::new(None);
    let plan: Plan = Arc::new(move |key, nth| {
        if key.starts_with("list archive/records") {
            return (nth == 0).then_some(Fault::Cut);
        }
        if !key.starts_with("archive/objects") {
            return None;
        }
        let mut chosen = chosen.lock().unwrap();
        if chosen.get_or_insert_with(|| key.to_string()) != key {
            return None;
        }
        [
            Fault::Cut,
            Fault::Busy,
            Fault::Busy,
            Fault::Cut,
            Fault::Busy,
        ]
        .get(nth)
        .copied()
    });
    let server = Server::start(fixtures().join("archives/history/store"), plan);
    let out = work.join("out");
    let r = read(
        &work,
        &server,
        &["restore", "--output", out.to_str().unwrap()],
    );
    assert_eq!(r.status.code(), Some(0), "{}", text(&r));
    assert!(text(&r).contains("outcome: complete"));
    let waits = String::from_utf8_lossy(&r.stderr)
        .matches("trying again in")
        .count();
    assert_eq!(waits, 6, "{}", text(&r));
    assert_eq!(
        fs::metadata(out.join("Photos/large.bin")).unwrap().len(),
        3 * 64 * 1024 + 12_345
    );
}

#[test]
fn an_object_that_the_storage_does_not_give_is_not_called_damaged() {
    let work = scratch("busy");
    let plan: Plan = Arc::new(|key, _| key.starts_with("archive/objects").then_some(Fault::Busy));
    let server = Server::start(fixtures().join("archives/history/store"), plan);
    let out = work.join("out");
    for args in [
        vec![
            "restore",
            "--output",
            out.to_str().unwrap(),
            "--path",
            "/Documents/small.txt",
            "--retry-seconds",
            "2",
        ],
        vec![
            "verify",
            "--path",
            "/Documents/small.txt",
            "--retry-seconds",
            "2",
        ],
    ] {
        let r = read(&work, &server, &args);
        let said = text(&r);
        assert_eq!(r.status.code(), Some(11), "{said}");
        assert!(said.contains("run the same command again"), "{said}");
        assert!(
            !said.contains("authenticat") || args[0] == "verify",
            "{said}"
        );
        assert!(!said.contains("fails authentication"), "{said}");
    }
}

#[test]
fn a_refusal_and_a_missing_object_are_not_tried_again() {
    let work = scratch("missing");
    let store = fixtures().join("archives/damage-missing-object/store");
    let server = Server::start(store, Arc::new(|_, _| None));
    let out = work.join("out");
    let r = read(
        &work,
        &server,
        &["restore", "--output", out.to_str().unwrap()],
    );
    assert_eq!(r.status.code(), Some(20), "{}", text(&r));
    let seen = server.seen.lock().unwrap();
    assert!(seen
        .iter()
        .filter(|(k, _)| k.starts_with("archive/objects"))
        .all(|(_, n)| *n == 1));
}

#[cfg(unix)]
#[test]
fn an_unreadable_local_object_is_insufficient_access() {
    use std::os::unix::fs::PermissionsExt;
    let work = scratch("unreadable");
    let from = fixtures().join("archives/history/store");
    let mut keys = Vec::new();
    walk(&from, &from, &mut keys);
    for k in &keys {
        let to = work.join("store").join(k);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(from.join(k), &to).unwrap();
        if k.starts_with("archive/objects") {
            fs::set_permissions(&to, fs::Permissions::from_mode(0o000)).unwrap();
        }
    }
    let r = Command::new(env!("CARGO_BIN_EXE_drive-recover"))
        .args(["verify", "--key-file", KIT, "--source"])
        .arg(work.join("store"))
        .current_dir(fixtures())
        .output()
        .unwrap();
    let said = text(&r);
    assert_eq!(r.status.code(), Some(11), "{said}");
    assert!(!said.contains("fails authentication"), "{said}");
    assert!(said.contains("copies in"), "{said}");
}

#[test]
fn a_missing_credential_file_shows_what_to_write() {
    let work = scratch("credentials");
    let r = Command::new(env!("CARGO_BIN_EXE_drive-recover"))
        .args(["inspect", "--key-file", KIT, "--source", "s3://vault"])
        .env("AWS_SHARED_CREDENTIALS_FILE", work.join("none"))
        .current_dir(fixtures())
        .output()
        .unwrap();
    let said = text(&r);
    assert_eq!(r.status.code(), Some(11), "{said}");
    assert!(said.contains("aws_access_key_id = "), "{said}");
    assert!(said.contains(work.join("none").to_str().unwrap()), "{said}");
}
